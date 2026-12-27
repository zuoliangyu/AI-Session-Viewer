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
//!
//! Requests Codex sends to its client (approvals, questions) go to the
//! interactive turn of their thread as a [`ServerRequest`]; without one they
//! are declined at once. Either way each gets exactly one reply.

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

use crate::chat_prompt::PermissionMode;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sandbox {
    ReadOnly,
    WorkspaceWrite,
    FullAccess,
}

impl Sandbox {
    /// `sandbox` of `thread/start` and `thread/resume`.
    fn thread_mode(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::FullAccess => "danger-full-access",
        }
    }

    /// `sandboxPolicy.type` of `turn/start`.
    fn policy_type(self) -> &'static str {
        match self {
            Self::ReadOnly => "readOnly",
            Self::WorkspaceWrite => "workspaceWrite",
            Self::FullAccess => "dangerFullAccess",
        }
    }
}

/// What a chat turn may do, and whether somebody can answer its requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadPolicy {
    sandbox: Sandbox,
    /// Codex asks before it leaves the sandbox; otherwise it never asks.
    asks: bool,
    interactive: bool,
}

impl ThreadPolicy {
    /// Without an interactive client nobody can approve anything, so such
    /// turns work inside the project instead of stalling on every edit.
    pub fn new(mode: PermissionMode, interactive: bool) -> Self {
        let (sandbox, asks) = match mode {
            PermissionMode::Full => (Sandbox::FullAccess, false),
            PermissionMode::Ask if interactive => (Sandbox::ReadOnly, true),
            PermissionMode::AcceptEdits if interactive => (Sandbox::WorkspaceWrite, true),
            PermissionMode::Ask | PermissionMode::AcceptEdits => (Sandbox::WorkspaceWrite, false),
        };
        Self {
            sandbox,
            asks,
            interactive,
        }
    }

    fn apply_to_thread(self, params: &mut Value) {
        params["sandbox"] = json!(self.sandbox.thread_mode());
        self.apply_approvals(params);
    }

    /// `thread/resume` ignores the policy of a thread that is already loaded,
    /// so every turn sets it again.
    fn apply_to_turn(self, sandbox_policy: &Value, params: &mut Value) {
        params["sandboxPolicy"] = sandbox_policy.clone();
        self.apply_approvals(params);
    }

    fn apply_approvals(self, params: &mut Value) {
        if self.asks {
            params["approvalPolicy"] = json!("on-request");
            // Some accounts default to an automatic reviewer.
            params["approvalsReviewer"] = json!("user");
        } else {
            params["approvalPolicy"] = json!("never");
        }
    }
}

/// The user's `[sandbox_workspace_write]` settings (from `config/read`) as a
/// `sandboxPolicy`. A policy without them would switch them off.
fn workspace_write_policy(config: &Value) -> Value {
    let settings = config.pointer("/config/sandbox_workspace_write");
    let flag = |key: &str| {
        settings
            .and_then(|settings| settings.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let roots: Vec<&str> = settings
        .and_then(|settings| settings.get("writable_roots"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        // Codex refuses the whole turn over a relative one.
        .filter(|root| std::path::Path::new(root).is_absolute())
        .collect();
    json!({
        "type": Sandbox::WorkspaceWrite.policy_type(),
        "writableRoots": roots,
        "networkAccess": flag("network_access"),
        "excludeTmpdirEnvVar": flag("exclude_tmpdir_env_var"),
        "excludeSlashTmp": flag("exclude_slash_tmp"),
    })
}

/// Result of opening a thread for one chat turn.
pub struct OpenedThread {
    pub thread_id: String,
    /// Prior turns returned by `thread/resume`; `Value::Null` for a new thread.
    pub history_turns: Value,
    policy: ThreadPolicy,
    /// `sandboxPolicy` for the turns of this thread.
    sandbox_policy: Value,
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

pub(crate) fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// The thread a server request belongs to. Legacy approval requests name it
/// `conversationId`.
fn request_thread(params: &Value) -> Option<&str> {
    str_field(params, "threadId").or_else(|| str_field(params, "conversationId"))
}

/// Requests Codex still waits for, by their JSON id. Whoever removes an entry
/// decides its fate, so a request is answered or withdrawn, never both.
type OpenRequests = Arc<PlMutex<HashMap<String, OpenRequest>>>;

struct OpenRequest {
    thread_id: String,
    turn_id: Option<String>,
    /// Dropped with the entry, which wakes `ServerRequest::withdrawn`.
    _withdraw: oneshot::Sender<()>,
}

/// Where the requests of one thread go.
struct Route {
    turn: mpsc::UnboundedSender<ServerRequest>,
    /// Changes of the file edits in progress, by item id: their approval
    /// requests don't repeat them.
    file_changes: HashMap<String, Value>,
}

type Routes = Arc<PlMutex<HashMap<String, Route>>>;

/// Hands the requests of one runtime to the turns that can answer them.
#[derive(Clone)]
struct ServerRequests {
    /// Only threads with an interactive turn, and the subagents of those.
    routes: Routes,
    open: OpenRequests,
    /// Weak: a waiting request must not keep the child's stdin open.
    stdin: mpsc::WeakSender<String>,
}

impl ServerRequests {
    fn new(stdin: mpsc::WeakSender<String>) -> Self {
        Self {
            routes: Arc::default(),
            open: Arc::default(),
            stdin,
        }
    }

    /// The requests for a turn that is about to start in `thread_id`. The
    /// caller holds the thread's lease, so no other turn can own the route.
    fn for_turn(&self, thread_id: &str, interactive: bool) -> TurnRequests {
        let (sender, receiver) = mpsc::unbounded_channel();
        if interactive {
            self.routes.lock().insert(
                thread_id.to_string(),
                Route {
                    turn: sender.clone(),
                    file_changes: HashMap::new(),
                },
            );
        }
        TurnRequests {
            routes: self.routes.clone(),
            sender,
            receiver,
        }
    }

    /// Pass a request to the interactive turn of its thread; `false` when
    /// there is none.
    fn offer(&self, id: &Value, method: &str, params: &Value) -> bool {
        let Some(thread_id) = request_thread(params) else {
            return false;
        };
        let routes = self.routes.lock();
        let Some(route) = routes.get(thread_id) else {
            return false;
        };
        let turn = route.turn.clone();
        let file_changes = str_field(params, "itemId")
            .and_then(|item_id| route.file_changes.get(item_id))
            .cloned();
        drop(routes);

        let (withdraw, withdrawn) = oneshot::channel();
        self.open.lock().insert(
            id.to_string(),
            OpenRequest {
                thread_id: thread_id.to_string(),
                turn_id: str_field(params, "turnId").map(str::to_string),
                _withdraw: withdraw,
            },
        );
        // A turn that ended just now drops the request, which answers it.
        let _ = turn.send(ServerRequest {
            method: method.to_string(),
            params: params.clone(),
            file_changes,
            id: id.clone(),
            open: self.open.clone(),
            stdin: self.stdin.clone(),
            withdrawn,
        });
        true
    }

    /// Keep up with what a notification says about requests and their threads.
    fn observe(&self, method: &str, params: &Value) {
        let Some(thread_id) = str_field(params, "threadId") else {
            return;
        };
        match method {
            "serverRequest/resolved" => {
                if let Some(id) = params.get("requestId") {
                    self.open.lock().remove(&id.to_string());
                }
            }
            // Codex forgets the requests of a turn that ended.
            "turn/completed" | "turn/failed" => {
                let ended = params.pointer("/turn/id").and_then(Value::as_str);
                self.open.lock().retain(|_, request| {
                    let same_turn = match (request.turn_id.as_deref(), ended) {
                        (Some(turn_id), Some(ended)) => turn_id == ended,
                        _ => true,
                    };
                    request.thread_id != thread_id || !same_turn
                });
            }
            "item/fileChange/patchUpdated" => {
                if let (Some(route), Some(item_id), Some(changes)) = (
                    self.routes.lock().get_mut(thread_id),
                    str_field(params, "itemId"),
                    params.get("changes"),
                ) {
                    route
                        .file_changes
                        .insert(item_id.to_string(), changes.clone());
                }
            }
            "item/started" | "item/completed" => {
                if let Some(item) = params.get("item") {
                    self.observe_item(thread_id, item, method == "item/completed");
                }
            }
            _ => {}
        }
    }

    fn observe_item(&self, thread_id: &str, item: &Value, completed: bool) {
        let mut routes = self.routes.lock();
        let Some(route) = routes.get_mut(thread_id) else {
            return;
        };
        match str_field(item, "type") {
            Some("fileChange") => {
                let Some(item_id) = str_field(item, "id") else {
                    return;
                };
                if completed {
                    route.file_changes.remove(item_id);
                } else if let Some(changes) = item.get("changes") {
                    route
                        .file_changes
                        .insert(item_id.to_string(), changes.clone());
                }
            }
            // A subagent asks under its own thread id, which only the items
            // of the thread that started it connect to this turn.
            Some("subAgentActivity" | "collabAgentToolCall") => {
                let turn = route.turn.clone();
                let receivers = item
                    .get("receiverThreadIds")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str);
                for agent in str_field(item, "agentThreadId").into_iter().chain(receivers) {
                    routes.entry(agent.to_string()).or_insert_with(|| Route {
                        turn: turn.clone(),
                        file_changes: HashMap::new(),
                    });
                }
            }
            _ => {}
        }
    }
}

/// The receiving end of one turn; its threads are unrouted when it is dropped.
struct TurnRequests {
    routes: Routes,
    sender: mpsc::UnboundedSender<ServerRequest>,
    receiver: mpsc::UnboundedReceiver<ServerRequest>,
}

impl Drop for TurnRequests {
    fn drop(&mut self) {
        self.routes
            .lock()
            .retain(|_, route| !route.turn.same_channel(&self.sender));
    }
}

/// An approval or question Codex waits for. Dropping it unanswered refuses it
/// (an approval also stops the turn that asked), so Codex never waits forever.
pub struct ServerRequest {
    pub method: String,
    pub params: Value,
    /// The changes a file approval is about, when Codex announced them.
    pub file_changes: Option<Value>,
    id: Value,
    open: OpenRequests,
    stdin: mpsc::WeakSender<String>,
    withdrawn: oneshot::Receiver<()>,
}

impl ServerRequest {
    /// Resolves once Codex no longer waits for this request. Await it once.
    pub async fn withdrawn(&mut self) {
        let _ = (&mut self.withdrawn).await;
    }

    /// Send the user's reply; ignored when Codex no longer waits for it.
    pub fn respond(self, result: Value) {
        self.reply(result_frame(&self.id, &result));
    }

    /// Refuse the request but let the turn go on. Returns the notice that
    /// tells the user about it.
    pub fn decline(self) -> CodexNotification {
        let (frame, message) = answer_server_request(&self.id, &self.method);
        self.reply(frame);
        declined_notice(&self.method, &self.params, &message)
    }

    fn reply(&self, frame: String) {
        let waiting = self.open.lock().remove(&self.id.to_string());
        if waiting.is_some() {
            queue_reply(&self.stdin, frame);
        }
    }
}

impl Drop for ServerRequest {
    fn drop(&mut self) {
        let frame = match self.method.as_str() {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                result_frame(&self.id, &json!({ "decision": "cancel" }))
            }
            "execCommandApproval" | "applyPatchApproval" => {
                result_frame(&self.id, &json!({ "decision": "abort" }))
            }
            "mcpServer/elicitation/request" => {
                result_frame(&self.id, &json!({ "action": "cancel", "content": null }))
            }
            method => answer_server_request(&self.id, method).0,
        };
        self.reply(frame);
    }
}

/// Write a reply without waiting: neither the reader task nor `Drop` can.
fn queue_reply(stdin: &mpsc::WeakSender<String>, frame: String) {
    let Some(stdin) = stdin.upgrade() else {
        return;
    };
    if let Err(mpsc::error::TrySendError::Full(frame)) = stdin.try_send(frame) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = stdin.send(frame).await;
            });
        }
    }
}

/// What a running turn produces.
pub enum TurnEvent {
    Notification(CodexNotification),
    /// Only in turns opened with an interactive [`ThreadPolicy`].
    Request(ServerRequest),
}

/// Owns one turn in the exact runtime that accepted it. Cancellation never
/// re-resolves credentials or targets a turn inferred from another pane's events.
pub struct CodexTurn {
    runtime: Arc<Runtime>,
    lease: ThreadLease,
    turn_id: String,
    subscription: CodexSubscription,
    requests: TurnRequests,
    finished: bool,
}

impl CodexTurn {
    pub async fn next_event(&mut self) -> Result<TurnEvent, String> {
        loop {
            let notification = tokio::select! {
                biased;
                Some(request) = self.requests.receiver.recv() => {
                    return Ok(TurnEvent::Request(request));
                }
                notification = self.subscription.recv() => notification?,
            };
            if self.accept(&notification) {
                return Ok(TurnEvent::Notification(notification));
            }
        }
    }

    async fn recv(&mut self) -> Result<CodexNotification, String> {
        loop {
            let notification = self.subscription.recv().await?;
            if self.accept(&notification) {
                return Ok(notification);
            }
        }
    }

    /// Whether a notification of the thread concerns this turn.
    fn accept(&mut self, notification: &CodexNotification) -> bool {
        let turn_id = notification
            .params
            .get("turnId")
            .and_then(Value::as_str)
            .or_else(|| notification.params.get("turn")?.get("id")?.as_str());
        if turn_id.is_some_and(|id| id != self.turn_id) {
            return false;
        }
        self.finished = notification.turn_outcome().is_some();
        true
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
    requests: &ServerRequests,
    reason: &str,
) {
    alive.store(false, Ordering::Relaxed);
    requests.open.lock().clear();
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
    requests: ServerRequests,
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
        fail_runtime(
            &self.alive,
            &self.pending,
            &self.subscribers,
            &self.requests,
            reason,
        );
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
        policy: ThreadPolicy,
    ) -> Result<OpenedThread, String> {
        let thread_id_of = |resp: &Value| {
            resp.get("thread")
                .and_then(|t| t.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        if let Some(thread_id) = resume_thread_id {
            let resp = self
                .resume_thread(creds, thread_id, cwd, model, policy)
                .await
                .map_err(|e| format!("codex thread/resume failed: {e}"))?;
            Ok(OpenedThread {
                policy,
                sandbox_policy: self.turn_sandbox(creds, cwd, policy, &resp).await,
                thread_id: thread_id_of(&resp).unwrap_or_else(|| thread_id.to_string()),
                history_turns: resp
                    .get("thread")
                    .and_then(|t| t.get("turns"))
                    .cloned()
                    .unwrap_or(Value::Null),
            })
        } else {
            let resp = self
                .start_thread(creds, cwd, model, policy)
                .await
                .map_err(|e| format!("codex thread/start failed: {e}"))?;
            Ok(OpenedThread {
                policy,
                sandbox_policy: self.turn_sandbox(creds, cwd, policy, &resp).await,
                thread_id: thread_id_of(&resp)
                    .ok_or_else(|| "codex thread/start: missing thread.id".to_string())?,
                history_turns: Value::Null,
            })
        }
    }

    /// The `sandboxPolicy` for the turns of a thread that was just opened.
    /// Codex answers with the one in effect, including the user's settings;
    /// only a loaded thread still has that of its previous mode.
    async fn turn_sandbox(
        &self,
        creds: &ResolvedCliCredentials,
        cwd: &str,
        policy: ThreadPolicy,
        opened: &Value,
    ) -> Value {
        let wanted = policy.sandbox.policy_type();
        if let Some(active) = opened.get("sandbox") {
            if str_field(active, "type") == Some(wanted) {
                return active.clone();
            }
        }
        if policy.sandbox != Sandbox::WorkspaceWrite {
            return json!({ "type": wanted });
        }
        let config = self
            .request(creds, "config/read", json!({ "cwd": cwd, "includeLayers": false }))
            .await
            .unwrap_or_default();
        workspace_write_policy(&config)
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
        policy: ThreadPolicy,
    ) -> Result<Value, String> {
        let mut params = json!({
            "cwd": cwd,
            "experimentalRawEvents": false,
            "persistExtendedHistory": false,
        });
        policy.apply_to_thread(&mut params);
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
        policy: ThreadPolicy,
    ) -> Result<Value, String> {
        let mut params = json!({
            "threadId": thread_id,
            "cwd": cwd,
            "persistExtendedHistory": false,
        });
        policy.apply_to_thread(&mut params);
        if let Some(m) = model.filter(|s| !s.is_empty()) {
            params["model"] = json!(m);
        }
        self.request(creds, "thread/resume", params).await
    }

    pub async fn start_turn(
        &self,
        creds: &ResolvedCliCredentials,
        thread: &OpenedThread,
        prompt: &str,
        model: Option<&str>,
        cwd: Option<&str>,
        cancellation: &watch::Receiver<bool>,
    ) -> Result<Option<CodexTurn>, String> {
        let thread_id = thread.thread_id.as_str();
        let runtime = self.ensure(creds).await?;
        if *cancellation.borrow() {
            return Ok(None);
        }
        let lease = ThreadLease::acquire(&runtime.active_threads, thread_id)?;
        let subscription = register_subscription(&runtime, thread_id)?;
        let requests = runtime
            .requests
            .for_turn(thread_id, thread.policy.interactive);
        let mut params = json!({
            "threadId": thread_id,
            "input": [{
                "type": "text",
                "text": prompt,
                "text_elements": [],
            }],
        });
        thread
            .policy
            .apply_to_turn(&thread.sandbox_policy, &mut params);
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
            requests,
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
    // Weak: dropping the Runtime must still close the child's stdin.
    let requests = ServerRequests::new(stdin_tx.downgrade());

    // Writer task — drains stdin_rx into the child's stdin.
    {
        let alive = alive.clone();
        let pending = pending.clone();
        let subscribers = subscribers.clone();
        let requests = requests.clone();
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
                &requests,
                "codex app-server stdin closed",
            );
        });
    }

    // Reader task — parses NDJSON and dispatches.
    {
        let pending = pending.clone();
        let subscribers = subscribers.clone();
        let requests = requests.clone();
        let alive = alive.clone();
        tokio::spawn(async move {
            let reader = BufReader::new(stdout);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let reply = handle_inbound_line(&line, &pending, &subscribers, &requests);
                if let Some(reply) = reply {
                    // Never stop reading while stdin is backed up.
                    queue_reply(&requests.stdin, reply);
                }
            }
            fail_runtime(
                &alive,
                &pending,
                &subscribers,
                &requests,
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
        let requests = requests.clone();
        tokio::spawn(async move {
            let _ = child.wait().await;
            fail_runtime(
                &alive,
                &pending,
                &subscribers,
                &requests,
                "codex app-server exited",
            );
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
        requests,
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
/// request that nobody can answer; other requests are replied to later.
///
/// A message with `method` *and* `id` is a server request, `method` alone a
/// notification, `id` alone the response to one of our requests. The ids of
/// the two directions are independent and may be equal, so `method` decides.
fn handle_inbound_line(
    line: &str,
    pending: &PendingMap,
    subscribers: &SubscriberMap,
    requests: &ServerRequests,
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
        requests.observe(method, &params);
        dispatch_notification(
            CodexNotification {
                method: method.to_string(),
                params,
            },
            subscribers,
        );
        return None;
    };

    if refusal(method).is_some() && requests.offer(id, method, &params) {
        return None;
    }
    let (reply, message) = answer_server_request(id, method);
    if request_thread(&params).is_some() {
        dispatch_notification(declined_notice(method, &params, &message), subscribers);
    } else {
        eprintln!("[codex app-server] declined server request {method}");
    }
    Some(reply)
}

fn declined_notice(method: &str, params: &Value, message: &str) -> CodexNotification {
    CodexNotification {
        method: REQUEST_DECLINED.to_string(),
        params: json!({
            "threadId": request_thread(params),
            "turnId": params.get("turnId"),
            "request": method,
            "message": message,
        }),
    }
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

fn result_frame(id: &Value, result: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

/// The result that refuses a request while the turn goes on, and what to tell
/// the user. `None` for requests this client does not know.
fn refusal(method: &str) -> Option<(Value, &'static str)> {
    let refusal = match method {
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
        _ => return None,
    };
    Some(refusal)
}

/// Reply frame and user-facing explanation for a request nobody answers.
/// Approvals are declined (the turn goes on without the action) and anything
/// unknown gets a JSON-RPC error: leaving a request unanswered would block the
/// turn forever.
fn answer_server_request(id: &Value, method: &str) -> (String, String) {
    if let Some((result, message)) = refusal(method) {
        return (
            result_frame(id, &result),
            format!("{message}如需执行，请在终端中继续此会话。"),
        );
    }
    let frame = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32601,
            "message": format!("{method} is not supported by this client"),
        },
    });
    (
        frame.to_string(),
        format!("Codex 发来应用内对话不支持的请求（{method}），已回复不支持。"),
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

    /// Requests of a runtime without any interactive turn.
    fn no_requests() -> ServerRequests {
        ServerRequests::new(mpsc::channel(1).0.downgrade())
    }

    fn opened(thread_id: &str) -> OpenedThread {
        OpenedThread {
            thread_id: thread_id.to_string(),
            history_turns: Value::Null,
            policy: ThreadPolicy::new(PermissionMode::Ask, true),
            sandbox_policy: json!({ "type": "readOnly" }),
        }
    }

    fn mock_runtime() -> (Arc<Runtime>, mpsc::Receiver<String>) {
        let (stdin_tx, stdin_rx) = mpsc::channel(8);
        (
            Arc::new(Runtime {
                next_id: AtomicU64::new(1),
                pending: PendingMap::default(),
                subscribers: SubscriberMap::default(),
                requests: ServerRequests::new(stdin_tx.downgrade()),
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
        let thread = opened("thread");
        let start = server.start_turn(&credentials, &thread, "prompt", None, None, &cancellation);
        let malformed_reply = async {
            let request: Value = serde_json::from_str(&requests.recv().await.unwrap()).unwrap();
            handle_inbound_line(
                &json!({ "id": request["id"], "result": {} }).to_string(),
                &runtime.pending,
                &runtime.subscribers,
                &runtime.requests,
            );
        };
        let (result, ()) = tokio::join!(start, malformed_reply);
        assert!(result.is_err());
        assert!(runtime.subscribers.lock().is_empty());
        assert!(runtime.requests.routes.lock().is_empty());
        assert!(runtime.active_threads.lock().is_empty());

        let timed_out = tokio::time::timeout(
            Duration::from_millis(10),
            server.start_turn(&credentials, &thread, "prompt", None, None, &cancellation),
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
                &opened("thread"),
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
        let thread = opened("owned-thread");
        let start = server.start_turn(
            &credentials,
            &thread,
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
                &runtime.requests,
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
                &runtime.requests,
            );
            for turn_id in ["another-turn", "owned-turn"] {
                handle_inbound_line(
                    &json!({ "method": "turn/completed", "params": {
                    "threadId": "owned-thread", "turn": { "id": turn_id },
                } })
                    .to_string(),
                    &runtime.pending,
                    &runtime.subscribers,
                    &runtime.requests,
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

            fail_runtime(&alive, &pending, &subscribers, &no_requests(), reason);
            assert!(!alive.load(Ordering::Relaxed));
            assert!(pending.lock().is_empty());
            assert!(subscribers.lock().is_empty());
            assert_eq!(response_rx.await.unwrap().unwrap_err(), reason);
            assert_eq!(first.recv().await.unwrap_err(), reason);
            assert_eq!(second.recv().await.unwrap_err(), reason);
            // EOF and the process watchdog can both observe the same exit.
            fail_runtime(&alive, &pending, &subscribers, &no_requests(), "a later failure");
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
                &no_requests(),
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
        handle_inbound_line(&completed, &pending, &subscribers, &no_requests());
        assert!(!subscribers.lock().contains_key("closed-thread"));
        handle_inbound_line(&completed, &pending, &subscribers, &no_requests());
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
            &no_requests(),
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
                &no_requests(),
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
            &no_requests(),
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
            &no_requests(),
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
        let policy = ThreadPolicy::new(PermissionMode::AcceptEdits, true);
        let active = json!({ "type": "workspaceWrite", "networkAccess": true });
        for resume in [None, Some("thread")] {
            let open = server.open_thread(&credentials, "/project", None, resume, policy);
            let answer = async {
                let request: Value = serde_json::from_str(&requests.recv().await.unwrap()).unwrap();
                assert_eq!(request["params"]["approvalPolicy"], "on-request");
                assert_eq!(request["params"]["sandbox"], "workspace-write");
                handle_inbound_line(
                    &json!({ "id": request["id"], "result": {
                        "thread": { "id": "thread" }, "sandbox": active,
                    } })
                    .to_string(),
                    &runtime.pending,
                    &runtime.subscribers,
                    &runtime.requests,
                );
            };
            let (opened, ()) = tokio::join!(open, answer);
            let opened = opened.unwrap();
            assert_eq!(opened.thread_id, "thread");
            // The user's own sandbox settings stay in effect for the turns.
            assert_eq!(opened.sandbox_policy, active);
        }
    }

    #[test]
    fn permission_modes_map_to_sandbox_and_approvals() {
        let thread = |mode, interactive| {
            let mut params = json!({});
            ThreadPolicy::new(mode, interactive).apply_to_thread(&mut params);
            (params["sandbox"].clone(), params["approvalPolicy"].clone())
        };
        let expect = |sandbox: &str, approvals: &str| (json!(sandbox), json!(approvals));
        use PermissionMode::{AcceptEdits, Ask, Full};
        assert_eq!(thread(Ask, true), expect("read-only", "on-request"));
        assert_eq!(thread(AcceptEdits, true), expect("workspace-write", "on-request"));
        assert_eq!(thread(Full, true), expect("danger-full-access", "never"));
        // Nobody to ask: never more than the project, and never a prompt.
        assert_eq!(thread(Ask, false), expect("workspace-write", "never"));
        assert_eq!(thread(AcceptEdits, false), expect("workspace-write", "never"));
    }

    #[test]
    fn the_users_workspace_settings_are_kept() {
        let root = std::env::temp_dir().to_string_lossy().into_owned();
        let policy = workspace_write_policy(&json!({ "config": { "sandbox_workspace_write": {
            "writable_roots": [root, "relative"], "network_access": true,
        } } }));
        assert_eq!(policy["writableRoots"], json!([root]));
        assert_eq!(policy["networkAccess"], true);
        assert_eq!(policy["excludeSlashTmp"], false);
        assert_eq!(workspace_write_policy(&Value::Null)["networkAccess"], false);
    }

    const COMMAND_APPROVAL: &str = "item/commandExecution/requestApproval";

    /// Send one line from Codex to `runtime`; returns its immediate reply.
    fn inbound(runtime: &Runtime, line: Value) -> Option<String> {
        handle_inbound_line(
            &line.to_string(),
            &runtime.pending,
            &runtime.subscribers,
            &runtime.requests,
        )
    }

    fn approval_line(id: u64, thread_id: &str) -> Value {
        json!({ "id": id, "method": COMMAND_APPROVAL, "params": {
            "threadId": thread_id, "turnId": "t1", "itemId": "i", "command": "ls",
        } })
    }

    fn sent(stdin: &mut mpsc::Receiver<String>) -> Value {
        serde_json::from_str(&stdin.try_recv().expect("no reply sent")).unwrap()
    }

    #[tokio::test]
    async fn an_interactive_turn_answers_its_requests_exactly_once() {
        let (runtime, mut stdin) = mock_runtime();
        let mut turn = runtime.requests.for_turn("thread", true);

        assert!(inbound(&runtime, approval_line(1, "thread")).is_none());
        let request = turn.receiver.try_recv().unwrap();
        assert_eq!(request.method, COMMAND_APPROVAL);
        request.respond(json!({ "decision": "accept" }));
        let reply = sent(&mut stdin);
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["result"], json!({ "decision": "accept" }));
        assert!(stdin.try_recv().is_err(), "dropping an answered request adds no reply");

        // Dropped without an answer: refused, so Codex never waits forever.
        inbound(&runtime, approval_line(2, "thread"));
        drop(turn.receiver.try_recv().unwrap());
        assert_eq!(sent(&mut stdin)["result"], json!({ "decision": "cancel" }));

        // Other threads, and this one after its turn, have nobody to ask.
        assert!(inbound(&runtime, approval_line(3, "other")).is_some());
        drop(turn);
        assert!(inbound(&runtime, approval_line(4, "thread")).is_some());
    }

    #[tokio::test]
    async fn a_request_codex_withdrew_takes_no_reply() {
        let (runtime, mut stdin) = mock_runtime();
        let mut turn = runtime.requests.for_turn("thread", true);
        for (id, end) in [
            (1, json!({ "method": "serverRequest/resolved", "params": { "threadId": "thread", "requestId": 1 } })),
            (2, json!({ "method": "turn/completed", "params": { "threadId": "thread", "turn": { "id": "t1" } } })),
        ] {
            inbound(&runtime, approval_line(id, "thread"));
            let mut request = turn.receiver.try_recv().unwrap();
            inbound(&runtime, end);
            request.withdrawn().await;
            request.respond(json!({ "decision": "accept" }));
            assert!(stdin.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn subagents_ask_through_the_turn_that_started_them() {
        let (runtime, _stdin) = mock_runtime();
        let mut turn = runtime.requests.for_turn("thread", true);
        inbound(
            &runtime,
            json!({ "method": "item/started", "params": { "threadId": "thread", "item": {
                "type": "collabAgentToolCall", "id": "c", "receiverThreadIds": ["agent"],
            } } }),
        );
        assert!(inbound(&runtime, approval_line(1, "agent")).is_none());
        assert!(turn.receiver.try_recv().is_ok());
        drop(turn);
        assert!(runtime.requests.routes.lock().is_empty());
    }

    #[tokio::test]
    async fn a_file_approval_carries_the_announced_changes() {
        let (runtime, _stdin) = mock_runtime();
        let mut turn = runtime.requests.for_turn("thread", true);
        let changes = json!([{ "path": "a.txt", "kind": { "type": "add" }, "diff": "one" }]);
        inbound(
            &runtime,
            json!({ "method": "item/started", "params": { "threadId": "thread", "item": {
                "type": "fileChange", "id": "i", "changes": changes,
            } } }),
        );
        inbound(
            &runtime,
            json!({ "id": 1, "method": "item/fileChange/requestApproval", "params": {
                "threadId": "thread", "turnId": "t1", "itemId": "i",
            } }),
        );
        let request = turn.receiver.try_recv().unwrap();
        assert_eq!(request.file_changes.as_ref(), Some(&changes));
    }
}
