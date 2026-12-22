//! JSON-RPC client for `codex app-server` (NDJSON over stdio).
//!
//! Keeps **one runtime per (api_key, base_url) fingerprint** so multiple
//! concurrent panes / users with different credentials never invalidate each
//! other's in-flight requests. Each runtime spawns lazily on first use and is
//! replaced only if its child dies. Each thread can have multiple subscribers
//! — notifications fan out to all of them and disconnected receivers are
//! pruned automatically.
//!
//! Higher layers (`commands::chat`, `chat_ws`) call:
//!   1. `subscribe(thread_id)` → CodexSubscription
//!   2. `start_thread()` / `resume_thread()` → thread metadata (incl. id + history)
//!   3. `start_turn()` to send a user prompt; events stream on the subscription
//!   4. `interrupt_turn()` to cancel
//!
//! Notifications are passed through verbatim as serde_json::Value — the
//! frontend parses them.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use lru::LruCache;

use parking_lot::Mutex as PlMutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::OnceLock;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex};

use crate::cli;
use crate::cli_config::ResolvedCliCredentials;

const SUBSCRIBER_BUFFER: usize = 512;
const STDIN_BUFFER: usize = 64;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// Cap the number of concurrent codex app-server runtimes per process. Each
/// runtime is a separate codex CLI child; without a cap, rotating
/// credentials (or many users with distinct keys on the web server) would
/// spawn unbounded child processes. Hitting the cap evicts the
/// least-recently-used runtime; closing its stdin makes the codex CLI exit
/// gracefully, which then drains all the helper tasks.
const MAX_RUNTIMES: usize = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexNotification {
    pub method: String,
    pub params: Value,
}

impl CodexNotification {
    /// Turn id carried by a `turn/started` notification (needed for cancel).
    pub fn started_turn_id(&self) -> Option<&str> {
        if self.method != "turn/started" {
            return None;
        }
        self.params.get("turn")?.get("id")?.as_str()
    }

    /// `turn/completed` also reports interrupted and failed turns through
    /// `turn.status`; releases without the field only sent it on success.
    fn turn_status(&self) -> &str {
        self.params
            .get("turn")
            .and_then(|turn| turn.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("completed")
    }

    /// `Some(success)` when this notification ends the turn. An `error` that
    /// Codex is about to retry (`willRetry`) does not.
    pub fn turn_outcome(&self) -> Option<bool> {
        match self.method.as_str() {
            "turn/completed" => Some(self.turn_status() == "completed"),
            "turn/failed" => Some(false),
            "error" => {
                let will_retry = self.params.get("willRetry").and_then(Value::as_bool);
                (will_retry != Some(true)).then_some(false)
            }
            _ => None,
        }
    }

    /// Why the turn failed, when this notification ends it with a failure.
    /// An interrupted turn is not one.
    pub fn failure_message(&self) -> Option<String> {
        if self.turn_outcome() != Some(false)
            || (self.method == "turn/completed" && self.turn_status() == "interrupted")
        {
            return None;
        }
        let message = |value: Option<&Value>| {
            value?
                .get("message")?
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        message(self.params.get("turn").and_then(|turn| turn.get("error")))
            .or_else(|| message(self.params.get("error")))
            .or_else(|| message(Some(&self.params)))
            .or_else(|| Some("Codex 未能完成这一轮对话".to_string()))
    }
}

/// Notification this client adds to the stream when it had to turn down a
/// request from Codex; `params` = `{ threadId, turnId, request, message }`.
pub const REQUEST_DECLINED: &str = "viewer/requestDeclined";

/// Threads opened here run unattended: nobody can answer an approval prompt,
/// so new and resumed threads get the same non-interactive policy.
fn apply_thread_policy(params: &mut Value) {
    params["sandbox"] = json!("workspace-write");
    params["approvalPolicy"] = json!("never");
}

/// Result of opening a thread for one chat turn.
pub struct OpenedThread {
    pub thread_id: String,
    /// Prior turns returned by `thread/resume`; `Value::Null` for a new thread.
    pub history_turns: Value,
}

type RpcResultSender = oneshot::Sender<Result<Value, String>>;
type PendingMap = Arc<PlMutex<HashMap<u64, RpcResultSender>>>;
/// Each thread can have multiple subscribers (e.g. two panes resuming the
/// same thread). Disconnected senders are pruned during dispatch.
type SubscriberMap = Arc<PlMutex<HashMap<String, Vec<Subscriber>>>>;

struct Subscriber {
    sender: mpsc::Sender<CodexNotification>,
    failure: Arc<PlMutex<Option<String>>>,
}

impl Subscriber {
    fn fail(&self, reason: &str) {
        let mut failure = self.failure.lock();
        if failure.is_none() {
            *failure = Some(reason.to_string());
        }
    }
}

/// A bounded notification stream whose failure cannot be lost to a full queue.
pub struct CodexSubscription {
    receiver: mpsc::Receiver<CodexNotification>,
    failure: Arc<PlMutex<Option<String>>>,
    registration: Option<(SubscriberMap, String)>,
}

impl Drop for CodexSubscription {
    fn drop(&mut self) {
        if let Some((subscribers, thread_id)) = &self.registration {
            let mut subscribers = subscribers.lock();
            if let Some(list) = subscribers.get_mut(thread_id) {
                list.retain(|subscriber| !Arc::ptr_eq(&subscriber.failure, &self.failure));
                if list.is_empty() {
                    subscribers.remove(thread_id);
                }
            }
        }
    }
}

struct ThreadLease {
    thread_id: String,
    active: Arc<PlMutex<HashSet<String>>>,
}

impl ThreadLease {
    fn acquire(active: &Arc<PlMutex<HashSet<String>>>, thread_id: &str) -> Result<Self, String> {
        if !active.lock().insert(thread_id.to_string()) {
            return Err(
                "Codex thread already has an active turn in another pane or connection".into(),
            );
        }
        Ok(Self {
            thread_id: thread_id.to_string(),
            active: active.clone(),
        })
    }
}

impl Drop for ThreadLease {
    fn drop(&mut self) {
        self.active.lock().remove(&self.thread_id);
    }
}

/// Owns one turn in the exact runtime that accepted it. Cancellation never
/// re-resolves credentials or targets a turn inferred from another pane's events.
pub struct CodexTurn {
    runtime: Arc<Runtime>,
    lease: ThreadLease,
    turn_id: String,
    subscription: CodexSubscription,
    finished: bool,
}

impl CodexTurn {
    pub async fn recv(&mut self) -> Result<CodexNotification, String> {
        loop {
            let notification = self.subscription.recv().await?;
            let turn_id = notification
                .params
                .get("turnId")
                .and_then(Value::as_str)
                .or_else(|| notification.params.get("turn")?.get("id")?.as_str());
            if turn_id.is_some_and(|id| id != self.turn_id) {
                continue;
            }
            self.finished = notification.turn_outcome().is_some();
            return Ok(notification);
        }
    }

    pub async fn interrupt(&mut self) -> Result<(), String> {
        if self.finished {
            return Ok(());
        }
        let params = json!({ "threadId": self.lease.thread_id, "turnId": self.turn_id });
        tokio::time::timeout(
            Duration::from_secs(10),
            send_request(&self.runtime, "turn/interrupt", params),
        )
        .await
        .map_err(|_| "Codex turn cancellation timed out".to_string())??;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !self.finished {
                self.recv().await?;
            }
            Ok(())
        })
        .await
        .map_err(|_| "Codex did not confirm that the turn stopped".to_string())?
    }
}

impl CodexSubscription {
    pub async fn recv(&mut self) -> Result<CodexNotification, String> {
        if let Some(reason) = self.failure.lock().clone() {
            return Err(reason);
        }
        let notification = self.receiver.recv().await;
        // Failure takes priority over buffered output, including when the
        // producer failed while this consumer was waiting.
        if let Some(reason) = self.failure.lock().clone() {
            return Err(reason);
        }
        notification.ok_or_else(|| "codex notification stream closed unexpectedly".to_string())
    }
}

fn subscription_channel(capacity: usize) -> (Subscriber, CodexSubscription) {
    let (sender, receiver) = mpsc::channel(capacity);
    let failure = Arc::new(PlMutex::new(None));
    (
        Subscriber {
            sender,
            failure: failure.clone(),
        },
        CodexSubscription {
            receiver,
            failure,
            registration: None,
        },
    )
}

fn fail_runtime(
    alive: &AtomicBool,
    pending: &PendingMap,
    subscribers: &SubscriberMap,
    reason: &str,
) {
    alive.store(false, Ordering::Relaxed);
    for (_, sender) in pending.lock().drain() {
        let _ = sender.send(Err(reason.to_string()));
    }
    for (_, list) in subscribers.lock().drain() {
        for subscriber in list {
            subscriber.fail(reason);
            // Dropping the sender wakes consumers even if no output arrives.
        }
    }
}

/// One spawned app-server process plus its plumbing.
struct Runtime {
    next_id: AtomicU64,
    pending: PendingMap,
    /// thread_id -> subscribers. Notifications without a thread_id (e.g.
    /// server-wide errors) fan out to *all* current subscribers.
    subscribers: SubscriberMap,
    active_threads: Arc<PlMutex<HashSet<String>>>,
    stdin_tx: mpsc::Sender<String>,
    #[allow(dead_code)]
    creds_fingerprint: String,
    alive: Arc<AtomicBool>,
}

impl Runtime {
    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn fail(&self, reason: &str) {
        fail_runtime(&self.alive, &self.pending, &self.subscribers, reason);
    }
}

/// Public manager. One instance per process; share via `Arc`.
pub struct CodexAppServer {
    /// fingerprint -> runtime, capped at MAX_RUNTIMES with LRU eviction.
    /// A separate runtime is kept for every distinct (api_key, base_url)
    /// pair so cancels / new turns from one credential set never tear down
    /// another's process. When the cap is reached, the least-recently-used
    /// runtime is evicted (its stdin closes, codex CLI exits gracefully).
    inner: AsyncMutex<LruCache<String, Arc<Runtime>>>,
}

impl Default for CodexAppServer {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexAppServer {
    /// `thread/resume` when `resume_thread_id` is given, else `thread/start`.
    pub async fn open_thread(
        &self,
        creds: &ResolvedCliCredentials,
        cwd: &str,
        model: Option<&str>,
        resume_thread_id: Option<&str>,
    ) -> Result<OpenedThread, String> {
        let thread_id_of = |resp: &Value| {
            resp.get("thread")
                .and_then(|t| t.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        if let Some(thread_id) = resume_thread_id {
            let resp = self
                .resume_thread(creds, thread_id, cwd, model)
                .await
                .map_err(|e| format!("codex thread/resume failed: {e}"))?;
            Ok(OpenedThread {
                thread_id: thread_id_of(&resp).unwrap_or_else(|| thread_id.to_string()),
                history_turns: resp
                    .get("thread")
                    .and_then(|t| t.get("turns"))
                    .cloned()
                    .unwrap_or(Value::Null),
            })
        } else {
            let resp = self
                .start_thread(creds, cwd, model)
                .await
                .map_err(|e| format!("codex thread/start failed: {e}"))?;
            Ok(OpenedThread {
                thread_id: thread_id_of(&resp)
                    .ok_or_else(|| "codex thread/start: missing thread.id".to_string())?,
                history_turns: Value::Null,
            })
        }
    }

    pub fn new() -> Self {
        Self {
            inner: AsyncMutex::new(LruCache::new(
                NonZeroUsize::new(MAX_RUNTIMES).expect("MAX_RUNTIMES must be > 0"),
            )),
        }
    }

    /// Process-wide singleton. Both `commands::chat` (Tauri) and `chat_ws`
    /// (web) use the same instance so one app-server serves everything.
    pub fn global() -> Arc<CodexAppServer> {
        static INSTANCE: OnceLock<Arc<CodexAppServer>> = OnceLock::new();
        INSTANCE
            .get_or_init(|| Arc::new(CodexAppServer::new()))
            .clone()
    }

    /// Look up (or spawn) the runtime for these credentials. Other
    /// fingerprints' runtimes are untouched, except for whichever entry the
    /// LRU evicts when adding a new one beyond MAX_RUNTIMES.
    async fn ensure(&self, creds: &ResolvedCliCredentials) -> Result<Arc<Runtime>, String> {
        let fingerprint = format!("{}|{}", creds.api_key, creds.base_url);
        let mut guard = self.inner.lock().await;

        if let Some(rt) = guard.get(&fingerprint).cloned() {
            if rt.alive.load(Ordering::Relaxed) {
                return Ok(rt);
            }
            // Dead child — drop the stale entry and respawn below.
            rt.fail("codex app-server exited");
            guard.pop(&fingerprint);
        }

        let cli_path = cli::find_cli("codex")?;
        let rt = spawn_runtime(&cli_path, creds, fingerprint.clone()).await?;
        // `LruCache::push` returns the entry that was bumped out (if any) so
        // we can fail its in-flight requests; otherwise their callers would
        // hang on dropped oneshots until the request timeout.
        if let Some((_evicted_key, evicted_rt)) = guard.push(fingerprint, rt.clone()) {
            evicted_rt.fail("codex app-server evicted by LRU");
            // Dropping the Arc here closes stdin (via the stdin_tx mpsc
            // sender being dropped from the Runtime), which makes the codex
            // CLI exit; the watchdog task then flips `alive=false` and drains
            // any straggler pending requests.
        }
        Ok(rt)
    }

    /// Subscribe to notifications for a thread. Multiple subscribers per
    /// thread are supported; each receives every notification independently.
    /// Dropping the returned subscription immediately removes its sender and
    /// an empty thread bucket, including failed or cancelled startup paths.
    pub async fn subscribe(
        &self,
        creds: &ResolvedCliCredentials,
        thread_id: &str,
    ) -> Result<CodexSubscription, String> {
        let rt = self.ensure(creds).await?;
        register_subscription(&rt, thread_id)
    }

    /// Send a request and await its result. Returns the raw `result` value.
    async fn request(
        &self,
        creds: &ResolvedCliCredentials,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let rt = self.ensure(creds).await?;
        send_request(&rt, method, params).await
    }

    pub async fn read_thread(
        &self,
        creds: &ResolvedCliCredentials,
        thread_id: &str,
    ) -> Result<Value, String> {
        self.request(
            creds,
            "thread/read",
            json!({ "threadId": thread_id, "includeTurns": true }),
        )
        .await
    }

    pub async fn fork_thread(
        &self,
        creds: &ResolvedCliCredentials,
        thread_id: &str,
        last_turn_id: &str,
    ) -> Result<Value, String> {
        self.request(
            creds,
            "thread/fork",
            json!({
                "threadId": thread_id,
                "lastTurnId": last_turn_id,
                "persistExtendedHistory": true,
            }),
        )
        .await
    }

    pub async fn rollback_thread(
        &self,
        creds: &ResolvedCliCredentials,
        thread_id: &str,
        num_turns: usize,
    ) -> Result<Value, String> {
        self.request(
            creds,
            "thread/rollback",
            json!({ "threadId": thread_id, "numTurns": num_turns }),
        )
        .await
    }

    pub async fn start_thread(
        &self,
        creds: &ResolvedCliCredentials,
        cwd: &str,
        model: Option<&str>,
    ) -> Result<Value, String> {
        let mut params = json!({
            "cwd": cwd,
            "experimentalRawEvents": false,
            "persistExtendedHistory": false,
        });
        apply_thread_policy(&mut params);
        if let Some(m) = model.filter(|s| !s.is_empty()) {
            params["model"] = json!(m);
        }
        self.request(creds, "thread/start", params).await
    }

    pub async fn resume_thread(
        &self,
        creds: &ResolvedCliCredentials,
        thread_id: &str,
        cwd: &str,
        model: Option<&str>,
    ) -> Result<Value, String> {
        let mut params = json!({
            "threadId": thread_id,
            "cwd": cwd,
            "persistExtendedHistory": false,
        });
        apply_thread_policy(&mut params);
        if let Some(m) = model.filter(|s| !s.is_empty()) {
            params["model"] = json!(m);
        }
        self.request(creds, "thread/resume", params).await
    }

    pub async fn start_turn(
        &self,
        creds: &ResolvedCliCredentials,
        thread_id: &str,
        prompt: &str,
        model: Option<&str>,
        cwd: Option<&str>,
        cancellation: &watch::Receiver<bool>,
    ) -> Result<Option<CodexTurn>, String> {
        let runtime = self.ensure(creds).await?;
        if *cancellation.borrow() {
            return Ok(None);
        }
        let lease = ThreadLease::acquire(&runtime.active_threads, thread_id)?;
        let subscription = register_subscription(&runtime, thread_id)?;
        let mut params = json!({
            "threadId": thread_id,
            "input": [{
                "type": "text",
                "text": prompt,
                "text_elements": [],
            }],
        });
        if let Some(m) = model.filter(|s| !s.is_empty()) {
            params["model"] = json!(m);
        }
        if let Some(c) = cwd.filter(|s| !s.is_empty()) {
            params["cwd"] = json!(c);
        }
        if *cancellation.borrow() {
            return Ok(None);
        }
        let response = send_request(&runtime, "turn/start", params).await?;
        let turn_id = response
            .get("turn")
            .and_then(|turn| turn.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| "codex turn/start: missing turn.id".to_string())?
            .to_string();
        Ok(Some(CodexTurn {
            runtime,
            lease,
            turn_id,
            subscription,
            finished: false,
        }))
    }

    pub async fn interrupt_turn(
        &self,
        creds: &ResolvedCliCredentials,
        thread_id: &str,
        turn_id: &str,
    ) -> Result<Value, String> {
        let params = json!({ "threadId": thread_id, "turnId": turn_id });
        self.request(creds, "turn/interrupt", params).await
    }
}

// ───────────────────────── helpers ─────────────────────────

fn register_subscription(runtime: &Runtime, thread_id: &str) -> Result<CodexSubscription, String> {
    let (subscriber, mut subscription) = subscription_channel(SUBSCRIBER_BUFFER);
    let mut subscribers = runtime.subscribers.lock();
    if !runtime.alive.load(Ordering::Relaxed) {
        return Err("codex app-server exited before subscribing".into());
    }
    subscribers
        .entry(thread_id.to_string())
        .or_default()
        .push(subscriber);
    subscription.registration = Some((runtime.subscribers.clone(), thread_id.to_string()));
    Ok(subscription)
}

struct PendingRequest<'a> {
    runtime: &'a Runtime,
    id: u64,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.runtime.pending.lock().remove(&self.id);
    }
}

async fn send_request(rt: &Runtime, method: &str, params: Value) -> Result<Value, String> {
    send_request_with_timeout(rt, method, params, REQUEST_TIMEOUT).await
}

async fn send_request_with_timeout(
    rt: &Runtime,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let id = rt.next_id();
    let (tx, rx) = oneshot::channel();
    {
        let mut pending = rt.pending.lock();
        if !rt.alive.load(Ordering::Relaxed) {
            return Err("codex app-server is no longer running".to_string());
        }
        pending.insert(id, tx);
    }
    let _pending_request = PendingRequest { runtime: rt, id };

    let frame = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
    .to_string();

    tokio::time::timeout(timeout, async {
        rt.stdin_tx
            .send(frame)
            .await
            .map_err(|_| "codex app-server stdin closed".to_string())?;
        rx.await
            .map_err(|_| "codex app-server response dropped".to_string())?
    })
    .await
    .map_err(|_| format!("codex app-server request '{}' timed out", method))?
}

async fn spawn_runtime(
    cli_path: &str,
    creds: &ResolvedCliCredentials,
    fingerprint: String,
) -> Result<Arc<Runtime>, String> {
    let mut cmd = Command::new(cli_path);
    cmd.arg("app-server");
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.kill_on_drop(true);

    crate::chat_cli::apply_cli_env(&mut cmd, "codex", cli_path, creds)?;

    #[cfg(windows)]
    {
        // Don't open a console window
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn codex app-server: {}", e))?;

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "codex app-server stdin not captured".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "codex app-server stdout not captured".to_string())?;
    let stderr = child.stderr.take();

    let pending: PendingMap = Arc::new(PlMutex::new(HashMap::new()));
    let subscribers: SubscriberMap = Arc::new(PlMutex::new(HashMap::new()));
    let alive = Arc::new(AtomicBool::new(true));

    let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(STDIN_BUFFER);

    // Writer task — drains stdin_rx into the child's stdin.
    {
        let alive = alive.clone();
        let pending = pending.clone();
        let subscribers = subscribers.clone();
        tokio::spawn(async move {
            let mut writer: ChildStdin = stdin;
            while let Some(line) = stdin_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if writer.write_all(b"\n").await.is_err() {
                    break;
                }
                if writer.flush().await.is_err() {
                    break;
                }
            }
            fail_runtime(
                &alive,
                &pending,
                &subscribers,
                "codex app-server stdin closed",
            );
        });
    }

    // Reader task — parses NDJSON and dispatches.
    {
        let pending = pending.clone();
        let subscribers = subscribers.clone();
        let alive = alive.clone();
        // Weak: dropping the Runtime must still close the child's stdin.
        let replies = stdin_tx.downgrade();
        tokio::spawn(async move {
            let reader = BufReader::new(stdout);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Some(reply) = handle_inbound_line(&line, &pending, &subscribers) else {
                    continue;
                };
                if let Some(stdin) = replies.upgrade() {
                    // Never stop reading while stdin is backed up.
                    tokio::spawn(async move {
                        let _ = stdin.send(reply).await;
                    });
                }
            }
            fail_runtime(
                &alive,
                &pending,
                &subscribers,
                "codex app-server output closed",
            );
        });
    }

    // Stderr task — log only; useful when something goes wrong server-side.
    if let Some(stderr) = stderr {
        tokio::spawn(async move {
            let reader = BufReader::new(stderr);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                eprintln!("[codex app-server] {}", line);
            }
        });
    }

    // Install the watchdog before initialization so failed handshakes also
    // reap the child and fail any requests/subscriptions already registered.
    {
        let alive = alive.clone();
        let pending = pending.clone();
        let subscribers = subscribers.clone();
        tokio::spawn(async move {
            let _ = child.wait().await;
            fail_runtime(&alive, &pending, &subscribers, "codex app-server exited");
        });
    }

    // Handshake: initialize + initialized.
    let init_payload = json!({
        "clientInfo": {
            "name": "ai-session-viewer",
            "title": "AI Session Viewer",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "capabilities": {
            "experimentalApi": true,
        },
    });

    // Build runtime first so send_request can use it
    let next_id = AtomicU64::new(1);
    let rt = Arc::new(Runtime {
        next_id,
        pending,
        subscribers,
        active_threads: Arc::new(PlMutex::new(HashSet::new())),
        stdin_tx,
        creds_fingerprint: fingerprint,
        alive,
    });

    // initialize request
    send_request(&rt, "initialize", init_payload)
        .await
        .map_err(|e| format!("codex app-server initialize failed: {}", e))?;

    // initialized notification (no id, no response)
    let init_notif = json!({
        "jsonrpc": "2.0",
        "method": "initialized",
    })
    .to_string();
    if rt.stdin_tx.send(init_notif).await.is_err() {
        return Err("codex app-server stdin closed during handshake".to_string());
    }

    Ok(rt)
}

/// Handle one line from the server. Returns the reply frame when the line is a
/// request that Codex is waiting on.
///
/// A message with `method` *and* `id` is a server request, `method` alone a
/// notification, `id` alone the response to one of our requests. The ids of
/// the two directions are independent and may be equal, so `method` decides.
fn handle_inbound_line(
    line: &str,
    pending: &PendingMap,
    subscribers: &SubscriberMap,
) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("[codex app-server] non-JSON line: {}", trimmed);
            return None;
        }
    };
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    let id = value.get("id").filter(|id| !id.is_null());
    let Some(method) = value.get("method").and_then(Value::as_str) else {
        if let Some(id) = id.and_then(Value::as_u64) {
            complete_request(id, &value, pending);
        }
        return None;
    };
    let Some(id) = id else {
        dispatch_notification(
            CodexNotification {
                method: method.to_string(),
                params,
            },
            subscribers,
        );
        return None;
    };

    let (reply, message) = answer_server_request(id, method);
    // Legacy approval requests name the thread `conversationId`.
    let thread_id = params
        .get("threadId")
        .or_else(|| params.get("conversationId"))
        .and_then(Value::as_str);
    match thread_id {
        Some(thread_id) => dispatch_notification(
            CodexNotification {
                method: REQUEST_DECLINED.to_string(),
                params: json!({
                    "threadId": thread_id,
                    "turnId": params.get("turnId"),
                    "request": method,
                    "message": message,
                }),
            },
            subscribers,
        ),
        None => eprintln!("[codex app-server] declined server request {method}"),
    }
    Some(reply)
}

fn complete_request(id: u64, response: &Value, pending: &PendingMap) {
    let Some(sender) = pending.lock().remove(&id) else {
        return;
    };
    let result = match response.get("error") {
        Some(error) => Err(error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("codex app-server error")
            .to_string()),
        None => Ok(response.get("result").cloned().unwrap_or(Value::Null)),
    };
    let _ = sender.send(result);
}

/// Reply frame and user-facing explanation for a request Codex sends to its
/// client. This client cannot ask the user, so approvals are declined (the
/// turn goes on without the action) and anything else gets a JSON-RPC error:
/// leaving a request unanswered would block the turn forever.
fn answer_server_request(id: &Value, method: &str) -> (String, String) {
    let (result, message) = match method {
        "item/commandExecution/requestApproval" => (
            json!({ "decision": "decline" }),
            "Codex 请求批准执行一条命令，应用内对话无法审批，已自动拒绝。",
        ),
        "item/fileChange/requestApproval" => (
            json!({ "decision": "decline" }),
            "Codex 请求批准修改文件，应用内对话无法审批，已自动拒绝。",
        ),
        // An empty profile grants nothing.
        "item/permissions/requestApproval" => (
            json!({ "permissions": {}, "scope": "turn" }),
            "Codex 请求额外权限，应用内对话无法审批，已自动拒绝。",
        ),
        "execCommandApproval" | "applyPatchApproval" => (
            json!({ "decision": { "denied": { "rejection": "This client cannot approve requests." } } }),
            "Codex 请求批准一项操作，应用内对话无法审批，已自动拒绝。",
        ),
        "mcpServer/elicitation/request" => (
            json!({ "action": "decline", "content": null }),
            "MCP 服务器请求输入信息，应用内对话不支持，已自动拒绝。",
        ),
        "item/tool/requestUserInput" => (
            json!({ "answers": {} }),
            "Codex 向你提问，应用内对话无法作答，已按未回答处理。",
        ),
        _ => {
            let frame = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!("{method} is not supported by this client"),
                },
            });
            return (
                frame.to_string(),
                format!("Codex 发来应用内对话不支持的请求（{method}），已回复不支持。"),
            );
        }
    };
    let frame = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    (
        frame.to_string(),
        format!("{message}如需执行，请在终端中继续此会话。"),
    )
}

fn dispatch_notification(notification: CodexNotification, subscribers: &SubscriberMap) {
    let params = &notification.params;
    // Route by threadId in params if present, else broadcast to all.
    let target = params
        .get("threadId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| {
            params
                .get("thread")
                .and_then(|t| t.get("id"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });

    let mut subs = subscribers.lock();
    if let Some(thread_id) = target {
        if let Some(list) = subs.get_mut(&thread_id) {
            dispatch_and_prune(list, &notification);
            // Drop the bucket entirely if its last subscriber went away.
            if list.is_empty() {
                subs.remove(&thread_id);
            }
        }
        // A late event for an unopened or already closed thread must never
        // be delivered to unrelated conversations.
        return;
    }
    // Only notifications without a thread id are server-wide broadcasts.
    let keys: Vec<String> = subs.keys().cloned().collect();
    for key in keys {
        if let Some(list) = subs.get_mut(&key) {
            dispatch_and_prune(list, &notification);
            if list.is_empty() {
                subs.remove(&key);
            }
        }
    }
}

/// A slow subscriber fails explicitly instead of silently dropping an event
/// (which may be turn/completed). Other subscribers keep receiving normally.
fn dispatch_and_prune(list: &mut Vec<Subscriber>, notification: &CodexNotification) {
    list.retain(
        |subscriber| match subscriber.sender.try_send(notification.clone()) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                subscriber
                    .fail("codex notification buffer overflow; reload the session to recover");
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_runtime() -> (Arc<Runtime>, mpsc::Receiver<String>) {
        let (stdin_tx, stdin_rx) = mpsc::channel(8);
        (
            Arc::new(Runtime {
                next_id: AtomicU64::new(1),
                pending: PendingMap::default(),
                subscribers: SubscriberMap::default(),
                active_threads: Arc::default(),
                stdin_tx,
                creds_fingerprint: "|".into(),
                alive: Arc::new(AtomicBool::new(true)),
            }),
            stdin_rx,
        )
    }

    #[tokio::test]
    async fn request_timeout_includes_a_full_stdin_queue_and_removes_pending_entry() {
        let (runtime, _requests) = mock_runtime();
        while runtime.stdin_tx.try_send("blocked".into()).is_ok() {}
        let error = send_request_with_timeout(
            &runtime,
            "turn/start",
            Value::Null,
            Duration::from_millis(10),
        )
        .await
        .unwrap_err();
        assert!(error.contains("timed out"));
        assert!(runtime.pending.lock().is_empty());
    }

    #[tokio::test]
    async fn failed_or_dropped_start_does_not_leave_a_subscription_bucket() {
        let (runtime, mut requests) = mock_runtime();
        let server = CodexAppServer::new();
        server.inner.lock().await.put("|".into(), runtime.clone());
        let credentials = ResolvedCliCredentials::default();
        let (_sender, cancellation) = watch::channel(false);
        let start = server.start_turn(&credentials, "thread", "prompt", None, None, &cancellation);
        let malformed_reply = async {
            let request: Value = serde_json::from_str(&requests.recv().await.unwrap()).unwrap();
            handle_inbound_line(
                &json!({ "id": request["id"], "result": {} }).to_string(),
                &runtime.pending,
                &runtime.subscribers,
            );
        };
        let (result, ()) = tokio::join!(start, malformed_reply);
        assert!(result.is_err());
        assert!(runtime.subscribers.lock().is_empty());
        assert!(runtime.active_threads.lock().is_empty());

        let timed_out = tokio::time::timeout(
            Duration::from_millis(10),
            server.start_turn(&credentials, "thread", "prompt", None, None, &cancellation),
        )
        .await;
        assert!(timed_out.is_err());
        assert!(runtime.pending.lock().is_empty());
        assert!(runtime.subscribers.lock().is_empty());
        assert!(runtime.active_threads.lock().is_empty());
    }

    #[test]
    fn thread_leases_isolate_concurrent_panes_and_release_after_completion() {
        let active = Arc::default();
        let first = ThreadLease::acquire(&active, "same-thread").unwrap();
        assert!(ThreadLease::acquire(&active, "same-thread").is_err());
        let unrelated = ThreadLease::acquire(&active, "other-thread").unwrap();
        drop(first);
        assert!(ThreadLease::acquire(&active, "same-thread").is_ok());
        assert!(active.lock().contains("other-thread"));
        drop(unrelated);
    }

    #[tokio::test]
    async fn cancelled_start_never_sends_a_turn_request() {
        let (runtime, mut requests) = mock_runtime();
        let server = CodexAppServer::new();
        server.inner.lock().await.put("|".into(), runtime);
        let (_cancel, cancellation) = watch::channel(true);
        assert!(server
            .start_turn(
                &ResolvedCliCredentials::default(),
                "thread",
                "prompt",
                None,
                None,
                &cancellation
            )
            .await
            .unwrap()
            .is_none());
        assert!(matches!(
            requests.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn cancellation_during_start_interrupts_only_the_returned_turn_and_waits_for_terminal() {
        let (runtime, mut requests) = mock_runtime();
        let server = CodexAppServer::new();
        server.inner.lock().await.put("|".into(), runtime.clone());
        let credentials = ResolvedCliCredentials::default();
        let (cancel, cancellation) = watch::channel(false);
        let start = server.start_turn(
            &credentials,
            "owned-thread",
            "prompt",
            None,
            None,
            &cancellation,
        );
        let accept = async {
            let request: Value = serde_json::from_str(&requests.recv().await.unwrap()).unwrap();
            assert_eq!(request["method"], "turn/start");
            cancel.send_replace(true);
            handle_inbound_line(
                &json!({ "id": request["id"], "result": { "turn": { "id": "owned-turn" } } })
                    .to_string(),
                &runtime.pending,
                &runtime.subscribers,
            );
        };
        let (turn, ()) = tokio::join!(start, accept);
        let mut turn = turn.unwrap().unwrap();
        assert!(*cancellation.borrow());
        let stop = turn.interrupt();
        let confirm = async {
            let request: Value = serde_json::from_str(&requests.recv().await.unwrap()).unwrap();
            assert_eq!(request["method"], "turn/interrupt");
            assert_eq!(
                request["params"],
                json!({ "threadId": "owned-thread", "turnId": "owned-turn" })
            );
            handle_inbound_line(
                &json!({ "id": request["id"], "result": {} }).to_string(),
                &runtime.pending,
                &runtime.subscribers,
            );
            for turn_id in ["another-turn", "owned-turn"] {
                handle_inbound_line(
                    &json!({ "method": "turn/completed", "params": {
                    "threadId": "owned-thread", "turn": { "id": turn_id },
                } })
                    .to_string(),
                    &runtime.pending,
                    &runtime.subscribers,
                );
            }
        };
        let (stopped, ()) = tokio::join!(stop, confirm);
        assert!(stopped.is_ok());
        assert!(turn.finished);
        assert!(runtime.pending.lock().is_empty());
        drop(turn);
        assert!(runtime.active_threads.lock().is_empty());
    }

    #[tokio::test]
    async fn overflowing_subscriber_fails_without_losing_another_subscribers_terminal_event() {
        let (slow_sender, mut slow) = subscription_channel(1);
        let (fast_sender, mut fast) = subscription_channel(8);
        let mut subscribers = vec![slow_sender, fast_sender];
        dispatch_and_prune(&mut subscribers, &notif("item/started", Value::Null));
        dispatch_and_prune(&mut subscribers, &notif("turn/completed", Value::Null));

        assert_eq!(subscribers.len(), 1);
        assert!(slow.recv().await.unwrap_err().contains("buffer overflow"));
        assert_eq!(fast.recv().await.unwrap().method, "item/started");
        assert_eq!(fast.recv().await.unwrap().turn_outcome(), Some(true));
    }

    #[tokio::test]
    async fn runtime_failure_wakes_pending_requests_and_all_notification_streams() {
        for reason in [
            "codex app-server output closed",
            "codex app-server stdin closed",
            "codex app-server exited",
            "codex app-server evicted by LRU",
        ] {
            let alive = AtomicBool::new(true);
            let pending = PendingMap::default();
            let subscribers = SubscriberMap::default();
            let (response_tx, response_rx) = oneshot::channel();
            pending.lock().insert(1, response_tx);
            let (first_sender, mut first) = subscription_channel(1);
            let (second_sender, mut second) = subscription_channel(1);
            // A full queue cannot hide runtime failure behind buffered output.
            first_sender
                .sender
                .try_send(notif("item/started", Value::Null))
                .unwrap();
            subscribers
                .lock()
                .insert("first".into(), vec![first_sender]);
            subscribers
                .lock()
                .insert("second".into(), vec![second_sender]);

            fail_runtime(&alive, &pending, &subscribers, reason);
            assert!(!alive.load(Ordering::Relaxed));
            assert!(pending.lock().is_empty());
            assert!(subscribers.lock().is_empty());
            assert_eq!(response_rx.await.unwrap().unwrap_err(), reason);
            assert_eq!(first.recv().await.unwrap_err(), reason);
            assert_eq!(second.recv().await.unwrap_err(), reason);
            // EOF and the process watchdog can both observe the same exit.
            fail_runtime(&alive, &pending, &subscribers, "a later failure");
            assert_eq!(first.recv().await.unwrap_err(), reason);
        }
    }

    #[tokio::test]
    async fn dropping_the_last_sender_is_an_error_not_successful_completion() {
        let (sender, mut subscription) = subscription_channel(1);
        drop(sender);
        assert!(subscription
            .recv()
            .await
            .unwrap_err()
            .contains("closed unexpectedly"));
    }

    fn test_subscription(subscribers: &SubscriberMap, thread_id: &str) -> CodexSubscription {
        let (subscriber, subscription) = subscription_channel(8);
        subscribers
            .lock()
            .entry(thread_id.to_string())
            .or_default()
            .push(subscriber);
        subscription
    }

    #[test]
    fn targeted_notifications_stay_within_their_thread() {
        let pending = PendingMap::default();
        let subscribers = SubscriberMap::default();
        let mut first = test_subscription(&subscribers, "thread-a");
        let mut second = test_subscription(&subscribers, "thread-a");
        let mut unrelated = test_subscription(&subscribers, "thread-b");

        for params in [
            json!({ "threadId": "thread-a", "delta": "private text" }),
            json!({ "thread": { "id": "thread-a" }, "delta": "private text" }),
        ] {
            handle_inbound_line(
                &json!({ "method": "item/agentMessage/delta", "params": params }).to_string(),
                &pending,
                &subscribers,
            );
            assert_eq!(first.receiver.try_recv().unwrap().params, params);
            assert_eq!(second.receiver.try_recv().unwrap().params, params);
            assert!(matches!(
                unrelated.receiver.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
        }
    }

    #[test]
    fn late_completion_for_a_closed_thread_does_not_end_another_thread() {
        let pending = PendingMap::default();
        let subscribers = SubscriberMap::default();
        drop(test_subscription(&subscribers, "closed-thread"));
        let mut active = test_subscription(&subscribers, "active-thread");
        let completed = json!({
            "method": "turn/completed",
            "params": { "threadId": "closed-thread", "turn": { "id": "old-turn" } },
        })
        .to_string();

        // The first event prunes the disconnected bucket. A further event
        // must still remain thread-specific when that bucket no longer exists.
        handle_inbound_line(&completed, &pending, &subscribers);
        assert!(!subscribers.lock().contains_key("closed-thread"));
        handle_inbound_line(&completed, &pending, &subscribers);
        assert!(matches!(
            active.receiver.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn notifications_without_a_thread_id_still_reach_every_thread() {
        let pending = PendingMap::default();
        let subscribers = SubscriberMap::default();
        let mut first = test_subscription(&subscribers, "thread-a");
        let mut second = test_subscription(&subscribers, "thread-b");
        handle_inbound_line(
            &json!({ "method": "error", "params": { "message": "runtime failed" } }).to_string(),
            &pending,
            &subscribers,
        );
        assert_eq!(
            first.receiver.try_recv().unwrap().turn_outcome(),
            Some(false)
        );
        assert_eq!(
            second.receiver.try_recv().unwrap().turn_outcome(),
            Some(false)
        );
    }

    fn notif(method: &str, params: Value) -> CodexNotification {
        CodexNotification {
            method: method.to_string(),
            params,
        }
    }

    #[test]
    fn notification_helpers_read_turn_lifecycle() {
        let started = notif("turn/started", json!({ "turn": { "id": "t1" } }));
        assert_eq!(started.started_turn_id(), Some("t1"));
        assert_eq!(started.turn_outcome(), None);
        assert_eq!(
            notif("item/started", json!({ "turn": { "id": "t1" } })).started_turn_id(),
            None
        );
        assert_eq!(
            notif("turn/completed", Value::Null).turn_outcome(),
            Some(true)
        );
        assert_eq!(
            notif("turn/failed", Value::Null).turn_outcome(),
            Some(false)
        );
        assert_eq!(notif("error", Value::Null).turn_outcome(), Some(false));
    }

    #[test]
    fn turn_status_and_retries_decide_the_outcome() {
        let completed = |status: &str| {
            notif(
                "turn/completed",
                json!({ "turn": { "id": "t1", "status": status, "error": { "message": "boom" } } }),
            )
        };
        assert_eq!(completed("completed").turn_outcome(), Some(true));
        assert_eq!(completed("completed").failure_message(), None);
        assert_eq!(completed("failed").turn_outcome(), Some(false));
        assert_eq!(completed("failed").failure_message().as_deref(), Some("boom"));
        assert_eq!(completed("interrupted").turn_outcome(), Some(false));
        assert_eq!(completed("interrupted").failure_message(), None);

        let error = |will_retry: bool| {
            notif(
                "error",
                json!({ "threadId": "a", "turnId": "t1", "willRetry": will_retry, "error": { "message": "offline" } }),
            )
        };
        assert_eq!(error(true).turn_outcome(), None);
        assert_eq!(error(true).failure_message(), None);
        assert_eq!(error(false).turn_outcome(), Some(false));
        assert_eq!(error(false).failure_message().as_deref(), Some("offline"));
    }

    #[test]
    fn approval_requests_are_declined_and_reported_to_their_thread() {
        let pending = PendingMap::default();
        let subscribers = SubscriberMap::default();
        // Our own request happens to use the same id as the server's.
        let (sender, mut response) = oneshot::channel();
        pending.lock().insert(7, sender);
        let mut owner = test_subscription(&subscribers, "thread-a");
        let mut other = test_subscription(&subscribers, "thread-b");

        for (id, method, expected) in [
            (json!(7), "item/commandExecution/requestApproval", json!({ "decision": "decline" })),
            (json!("r-1"), "item/fileChange/requestApproval", json!({ "decision": "decline" })),
            (
                json!(8),
                "item/permissions/requestApproval",
                json!({ "permissions": {}, "scope": "turn" }),
            ),
        ] {
            let reply = handle_inbound_line(
                &json!({ "id": id, "method": method, "params": { "threadId": "thread-a", "turnId": "t1", "itemId": "i" } })
                    .to_string(),
                &pending,
                &subscribers,
            )
            .expect("a server request always gets a reply");
            let reply: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(reply["id"], id);
            assert_eq!(reply["result"], expected);

            let shown = owner.receiver.try_recv().unwrap();
            assert_eq!(shown.method, REQUEST_DECLINED);
            assert_eq!(shown.params["request"], method);
            assert_eq!(shown.params["turnId"], "t1");
            assert_eq!(shown.turn_outcome(), None);
            assert!(other.receiver.try_recv().is_err());
        }

        assert!(pending.lock().contains_key(&7));
        let reply = handle_inbound_line(
            &json!({ "id": 7, "result": "ours" }).to_string(),
            &pending,
            &subscribers,
        );
        assert!(reply.is_none());
        assert_eq!(response.try_recv().unwrap().unwrap(), "ours");
    }

    #[test]
    fn unknown_server_requests_get_a_json_rpc_error() {
        let reply = handle_inbound_line(
            &json!({ "id": 1, "method": "attestation/generate", "params": {} }).to_string(),
            &PendingMap::default(),
            &SubscriberMap::default(),
        )
        .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["error"]["code"], -32601);
        assert!(reply.get("result").is_none());
    }

    #[tokio::test]
    async fn new_and_resumed_threads_use_the_same_policy() {
        let (runtime, mut requests) = mock_runtime();
        let server = CodexAppServer::new();
        server.inner.lock().await.put("|".into(), runtime.clone());
        let credentials = ResolvedCliCredentials::default();
        for resume in [None, Some("thread")] {
            let open = server.open_thread(&credentials, "/project", None, resume);
            let answer = async {
                let request: Value = serde_json::from_str(&requests.recv().await.unwrap()).unwrap();
                assert_eq!(request["params"]["approvalPolicy"], "never");
                assert_eq!(request["params"]["sandbox"], "workspace-write");
                handle_inbound_line(
                    &json!({ "id": request["id"], "result": { "thread": { "id": "thread" } } })
                        .to_string(),
                    &runtime.pending,
                    &runtime.subscribers,
                );
            };
            let (opened, ()) = tokio::join!(open, answer);
            assert_eq!(opened.unwrap().thread_id, "thread");
        }
    }
}
