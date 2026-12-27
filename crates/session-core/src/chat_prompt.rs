//! Approvals and questions a CLI raises during an in-app chat turn.
//!
//! Every backend (Claude, Codex, ACP) turns its own request into a
//! [`ChatPrompt`], awaits [`ChatPrompts::ask`], and maps the
//! [`PromptAnswer`] back to its protocol. The front ends deliver the user's
//! reply through [`ChatPrompts::answer`].

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};

use crate::chat_cli::{ChatEvent, ChatSink};

/// How much a turn may do without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionMode {
    /// Ask before edits and commands.
    Ask,
    /// Edit files in the project freely; still ask before other actions.
    AcceptEdits,
    /// Never ask ("skip permissions").
    Full,
}

impl PermissionMode {
    /// `mode` is what current clients send; older ones only send the
    /// `skip_permissions` switch.
    pub fn from_request(mode: Option<&str>, skip_permissions: bool) -> Result<Self, String> {
        match mode {
            Some("ask") => Ok(Self::Ask),
            Some("acceptEdits") => Ok(Self::AcceptEdits),
            Some("full") => Ok(Self::Full),
            Some(other) => Err(format!("未知的权限模式：{other}")),
            None if skip_permissions => Ok(Self::Full),
            None => Ok(Self::Ask),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

/// One button of an approval.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptOption {
    pub id: String,
    /// The CLI's own wording; empty to let the UI name it after `kind`.
    pub label: String,
    pub kind: PromptOptionKind,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionChoice {
    /// Also the value sent back when it is picked.
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    /// Empty for a free-text question.
    pub choices: Vec<QuestionChoice>,
    pub multi_select: bool,
    /// Whether free text is accepted besides `choices`.
    pub allow_other: bool,
    /// The reply is a secret: mask the input.
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PromptBody {
    /// Allow or refuse one action.
    Approval { options: Vec<PromptOption> },
    /// Questions answered together.
    Questions { questions: Vec<PromptQuestion> },
}

/// A request that waits for the user.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPrompt {
    pub id: String,
    /// The tool or action, such as `Bash`; empty when there is none.
    pub tool_name: String,
    /// One line saying what is asked; may be empty.
    pub title: String,
    /// What would run or change (command, diff, JSON input), shown verbatim.
    pub detail: String,
    /// The CLI's reason for asking; may be empty.
    pub reason: String,
    #[serde(flatten)]
    pub body: PromptBody,
}

impl ChatPrompt {
    pub fn new(body: PromptBody) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            tool_name: String::new(),
            title: String::new(),
            detail: String::new(),
            reason: String::new(),
            body,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PromptAnswer {
    /// The picked approval option.
    Option { option_id: String },
    /// Replies by question id.
    Answers { answers: HashMap<String, Vec<String>> },
    /// Closed without an answer, stopped, or nobody to ask. Never an approval.
    Dismissed,
}

struct Pending {
    body: PromptBody,
    reply: oneshot::Sender<PromptAnswer>,
}

/// The open prompts of one turn. Clones share them.
#[derive(Clone)]
pub struct ChatPrompts {
    interactive: bool,
    pending: Arc<Mutex<HashMap<String, Pending>>>,
}

impl ChatPrompts {
    /// `interactive`: whether the client can show prompts and may answer them.
    pub fn new(interactive: bool) -> Self {
        Self {
            interactive,
            pending: Arc::default(),
        }
    }

    /// When false, backends should run the CLI in its non-interactive mode;
    /// `ask` answers `Dismissed` at once.
    pub fn is_interactive(&self) -> bool {
        self.interactive
    }

    /// Show `prompt` and wait for its answer. Stopping the turn, or a client
    /// that is gone, dismisses it.
    pub async fn ask(
        &self,
        prompt: ChatPrompt,
        sink: &impl ChatSink,
        cancel: &watch::Receiver<bool>,
    ) -> PromptAnswer {
        if !self.interactive {
            return PromptAnswer::Dismissed;
        }
        let id = prompt.id.clone();
        let (reply, answer) = oneshot::channel();
        self.pending.lock().insert(
            id.clone(),
            Pending {
                body: prompt.body.clone(),
                reply,
            },
        );
        // Also forgets the prompt when the caller drops this future.
        let _guard = Forget { prompts: self, id: &id };
        if !sink.send(ChatEvent::Prompt(prompt)).await {
            return PromptAnswer::Dismissed;
        }
        let mut cancel = cancel.clone();
        let answer = tokio::select! {
            answer = answer => answer.unwrap_or(PromptAnswer::Dismissed),
            _ = cancel.wait_for(|cancelled| *cancelled) => PromptAnswer::Dismissed,
        };
        sink.send(ChatEvent::PromptResolved(id.clone())).await;
        answer
    }

    /// Deliver the user's answer. Refuses one that does not fit the prompt.
    /// Backends call it with `Dismissed` when the CLI withdraws a request.
    pub fn answer(&self, prompt_id: &str, answer: PromptAnswer) -> Result<(), String> {
        let mut pending = self.pending.lock();
        let entry = pending
            .get(prompt_id)
            .ok_or_else(|| "这个请求已经处理过或已失效".to_string())?;
        let fits = match (&entry.body, &answer) {
            (_, PromptAnswer::Dismissed) => true,
            (PromptBody::Approval { options }, PromptAnswer::Option { option_id }) => {
                options.iter().any(|option| &option.id == option_id)
            }
            (PromptBody::Questions { questions }, PromptAnswer::Answers { answers }) => answers
                .keys()
                .all(|id| questions.iter().any(|question| &question.id == id)),
            _ => false,
        };
        if !fits {
            return Err("回答与请求不匹配".to_string());
        }
        if let Some(entry) = pending.remove(prompt_id) {
            let _ = entry.reply.send(answer);
        }
        Ok(())
    }
}

struct Forget<'a> {
    prompts: &'a ChatPrompts,
    id: &'a str,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.prompts.pending.lock().remove(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    #[derive(Clone)]
    struct TestSink(mpsc::UnboundedSender<ChatEvent>);

    impl ChatSink for TestSink {
        fn send(&self, event: ChatEvent) -> impl std::future::Future<Output = bool> + Send {
            std::future::ready(self.0.send(event).is_ok())
        }
    }

    fn approval() -> ChatPrompt {
        ChatPrompt::new(PromptBody::Approval {
            options: vec![PromptOption {
                id: "allow".into(),
                label: String::new(),
                kind: PromptOptionKind::AllowOnce,
            }],
        })
    }

    #[tokio::test]
    async fn an_answer_must_fit_and_is_taken_once() {
        let prompts = ChatPrompts::new(true);
        let (events, mut shown) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel) = watch::channel(false);
        let asking = tokio::spawn({
            let prompts = prompts.clone();
            async move { prompts.ask(approval(), &TestSink(events), &cancel).await }
        });
        let Some(ChatEvent::Prompt(prompt)) = shown.recv().await else {
            panic!("no prompt shown");
        };
        let pick = |id: &str| PromptAnswer::Option { option_id: id.into() };
        assert!(prompts.answer(&prompt.id, pick("other")).is_err());
        prompts.answer(&prompt.id, pick("allow")).unwrap();
        assert!(prompts.answer(&prompt.id, pick("allow")).is_err());
        assert_eq!(asking.await.unwrap(), pick("allow"));
        assert_eq!(shown.recv().await, Some(ChatEvent::PromptResolved(prompt.id)));
    }

    #[tokio::test]
    async fn stopping_or_a_client_that_cannot_answer_dismisses() {
        let (events, mut shown) = mpsc::unbounded_channel();
        let (cancel_tx, cancel) = watch::channel(false);
        let silent = ChatPrompts::new(false);
        let answer = silent.ask(approval(), &TestSink(events.clone()), &cancel).await;
        assert_eq!(answer, PromptAnswer::Dismissed);
        assert!(shown.try_recv().is_err());

        cancel_tx.send_replace(true);
        let prompts = ChatPrompts::new(true);
        let answer = prompts.ask(approval(), &TestSink(events), &cancel).await;
        assert_eq!(answer, PromptAnswer::Dismissed);
        assert!(prompts.pending.lock().is_empty());
    }

    #[test]
    fn the_wire_format_matches_the_front_end() {
        let shown = serde_json::to_value(approval()).unwrap();
        assert_eq!(shown["kind"], "approval");
        assert_eq!(shown["options"][0]["kind"], "allow_once");
        let answer: PromptAnswer =
            serde_json::from_str(r#"{"type":"option","optionId":"allow"}"#).unwrap();
        assert_eq!(answer, PromptAnswer::Option { option_id: "allow".into() });
        let answer: PromptAnswer = serde_json::from_str(r#"{"type":"dismissed"}"#).unwrap();
        assert_eq!(answer, PromptAnswer::Dismissed);
    }
}
