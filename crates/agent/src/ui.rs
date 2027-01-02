//! Interface between the runtime and whoever is watching: a terminal, an IPC
//! client or nobody.
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgentEvent {
    Text {
        delta: String,
    },
    /// The complete text of a model response that was streamed before.
    Message {
        text: String,
    },
    /// Text streamed since the last message boundary is void.
    TextReset,
    ThinkingStarted,
    ThinkingCompleted {
        elapsed_ms: Option<u64>,
    },
    Responding,
    /// The provider has explicitly scheduled another attempt.
    ProviderRetry {
        attempt: u32,
        max: u32,
        delay_ms: u64,
    },
    ToolStarted {
        call_id: String,
        tool: String,
        summary: String,
        risk: String,
    },
    ToolOutput {
        call_id: String,
        chunk: String,
        #[serde(default)]
        stderr: bool,
    },
    ToolFinished {
        call_id: String,
        tool: String,
        ok: bool,
        preview: String,
        /// Lines of the whole result, of which the preview may be a part.
        lines: usize,
        brief: String,
        /// The preview is a unified diff.
        diff: bool,
        duration_ms: u64,
    },
    /// Nobody needs to decide on it any more; the call is judged again
    /// or runs without that.
    ApprovalWithdrawn {
        id: String,
    },
    ApprovalPending {
        id: String,
        tool: String,
        summary: String,
        risk: String,
        reason: String,
    },
    /// A list of operations for a person to approve in advance. With `waits`,
    /// a tool waits for the answer.
    Proposed {
        list: String,
        waits: bool,
        /// The numbers of those that nobody was told of yet.
        news: Vec<u64>,
    },
    /// A call was not asked about, because of this grant.
    Granted {
        grant: String,
        summary: String,
        source: String,
    },
    Usage {
        model: String,
        /// Of the whole turn so far.
        input: u64,
        output: u64,
        /// Of the last request alone.
        step: healix_providers::Usage,
        context_tokens: usize,
        context_window: usize,
    },
    Compacted {
        before: usize,
        after: usize,
    },
    Notice {
        message: String,
    },
    /// Hooks in the settings of the project do not run, because nobody has
    /// allowed them, or not as they are now.
    HooksUnused {
        state: String,
        events: String,
        /// A person had allowed one that looks at calls. Those now ask.
        guard: bool,
    },
    /// A file that the person named with `@` went to the model.
    Attached {
        path: String,
        note: String,
        /// A text for people about a picture, `image.<code>`, and what to
        /// put into it.
        #[serde(default)]
        code: String,
        #[serde(default)]
        detail: String,
    },
    FileChanged {
        path: String,
    },
    /// The steps that the agent notes for its work are others than before.
    StepsChanged,
    /// A subagent started, progressed or ended.
    Agent {
        status: Box<crate::subagent::AgentStatus>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub tool: String,
    pub summary: String,
    pub risk: String,
    pub reason: String,
    pub args: Value,
    /// Whether "allow for this session" may be offered.
    pub can_remember: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    Once,
    Session,
    Deny,
    /// Nobody can answer now; the request stays pending in the database.
    Unavailable,
}

/// What became of a plan. Whoever answers has already changed the mode of the
/// session; the tool only tells the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanAnswer {
    Agreed,
    /// Planning goes on, with what should be different.
    Declined(String),
    /// A person ended planning in another way and did not decide on the plan.
    Left,
    /// Nobody is there to decide. The plan is the result.
    Unavailable,
}

/// Local, one-attempt handoff. The assessment never enters the wire protocol.
#[derive(Clone)]
pub struct Handoff {
    pub foreground: std::sync::Arc<healix_platform::process::Foreground>,
    pub assessment: std::sync::Arc<crate::policy::Assessment>,
}

/// A local handle for an authorized invocation. Cancellation tokens never
/// enter serializable events or provider input.
pub trait CommandWatch: Send + Sync {
    fn output(&self, stderr: bool, end: usize, partial: bool, masked: &str);
    fn finish(&self, output: Option<&healix_platform::ExecOutput>);
}

#[async_trait]
pub trait Ui: Send + Sync {
    fn command(
        &self,
        _call: &str,
        _tool: &str,
        _summary: &str,
        _pid: u32,
        _cancel: tokio_util::sync::CancellationToken,
        _handoff: Option<Handoff>,
    ) -> Option<std::sync::Arc<dyn CommandWatch>> {
        None
    }
    fn event(&self, event: AgentEvent);
    async fn approve(&self, request: &ApprovalRequest) -> Approval;
    /// `None` when no operator is available.
    async fn ask(&self, question: &str, options: &[String]) -> Option<String>;
    /// Show a plan and wait for a person to decide on it.
    async fn propose(&self, _plan: &str) -> PlanAnswer {
        PlanAnswer::Unavailable
    }
    /// Display only. Deliberately separate from serializable events.
    fn public_summary(&self, _text: String) {}
    /// The receiver looks up masked output in the owning runtime. Never
    /// include preview bytes in the serializable event or model context.
    fn child_preview(&self, _id: &str, _run: &str) {}
    /// Whether anybody could type "go on" after an answer. If not, work of
    /// several steps is checked once more before it ends.
    fn somebody(&self) -> bool {
        true
    }
    /// What people added to this work since it began: identifier and text.
    fn additions(&self) -> Vec<(String, String)> {
        vec![]
    }
    /// Pictures that came with the prompt of a task. Their bytes are kept.
    fn pictures(&self, _task: &str) -> Vec<healix_providers::Image> {
        vec![]
    }
    /// Put an addition into the conversation, or refuse it with a reason.
    /// False if it was withdrawn or taken in the meantime.
    fn settle(&self, _id: &str, _refused: Option<&str>) -> bool {
        false
    }
}

/// Records nothing and answers nothing; for unattended work.
pub struct QuietUi;

#[async_trait]
impl Ui for QuietUi {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Unavailable
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
    fn somebody(&self) -> bool {
        false
    }
}
