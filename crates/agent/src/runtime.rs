//! The agent loop.
mod calls;
use crate::auto::Ticket;
use crate::context::{self, Why};
use crate::ending::Ending;
use crate::external::External;
use crate::grants::Op;
use crate::made::{Before, Now};
use crate::mcp::Mcp;
use crate::policy::{Assessment, Decision, PolicyEngine, READ_ONLY, Risk};
use crate::repeats::Repeats;
use crate::session::{Live, Loaded, Session, SessionInfo, Sessions};
use crate::skills::Skills;
use crate::subagent::Subagents;
use crate::tool::{Registry, Tool, ToolCtx, ToolOutput};
use crate::tools::plan::{DENIED as PLANNING_DENIED, PROPOSE};
use crate::tools::{FILE_EDITS, body, files::FS_LIMIT};
use crate::ui::{AgentEvent, Approval, ApprovalRequest, Ui};
use crate::{prompt, tools};
use anyhow::{Context, Result};
use healix_core::i18n::Said;
use healix_core::{Config, Paths, new_id, now, redact::redact, sha256_hex, text};
use healix_platform::{ExecSpec, ProcessManager, Shell, host::HostInfo, sys::with_deadline};
use healix_providers::{
    ChatRequest, ChatResponse, Message, ModelRouter, ProviderError, Sink, StopReason, StreamEvent, ToolCall,
};
use healix_storage::{Db, rusqlite::params};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Everything shared by the sessions of one process.
pub struct Runtime {
    pub config: Config,
    pub paths: Paths,
    pub db: Db,
    pub sessions: Sessions,
    pub router: ModelRouter,
    pub policy: PolicyEngine,
    pub registry: Registry,
    pub procs: ProcessManager,
    pub skills: Skills,
    pub mcp: Mcp,
    pub external: External,
    pub subagents: Subagents,
    pub host: HostInfo,
    pub shell: Option<Shell>,
    pub programs: Vec<String>,
    /// Held while a file is compared and replaced, so that sessions editing
    /// the same file cannot overwrite each other unseen.
    pub files: tokio::sync::Mutex<()>,
    pub(crate) titles: crate::title::Titles,
    /// Whoever starts work of a daemon goes in here first.
    pub gate: Arc<crate::gate::Gate>,
    pub(crate) beside: crate::hooks::Beside,
    pub(crate) hashes: Arc<crate::project_hooks::Hashes>,
    pub(crate) me: std::sync::Weak<Runtime>,
    /// Who owns a file. Only tests say something else than the system.
    pub owner: std::sync::OnceLock<fn(&Path) -> Option<u32>>,
}

/// Optional programs worth telling the model about.
const PROGRAMS: &[&str] = &[
    "git",
    "curl",
    "wget",
    "python3",
    "python",
    "node",
    "npm",
    "cargo",
    "go",
    "java",
    "docker",
    "podman",
    "kubectl",
    "helm",
    "systemctl",
    "journalctl",
    "ss",
    "netstat",
    "jq",
    "rg",
    "nginx",
    "psql",
    "mysql",
    "redis-cli",
    "openssl",
    "ssh",
    "pwsh",
    "sc",
    "wmic",
    "winget",
    "schtasks",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopKind {
    Completed,
    Incomplete,
    EmptyAnswer,
    Refused,
    Cancelled,
    /// Stopped at a safe point; continue with an empty input.
    Paused,
    StepBudget,
    TokenBudget,
    TimeBudget,
    /// The model kept repeating itself.
    Loop,
}

impl StopKind {
    /// A stable reason for a terminal turn that did not fail in a provider.
    pub fn limit(self) -> Option<&'static str> {
        match self {
            Self::StepBudget => Some("limit.steps"),
            Self::TokenBudget => Some("limit.tokens"),
            Self::TimeBudget => Some("limit.time"),
            Self::Loop => Some("limit.loop"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnOutcome {
    pub session: String,
    pub text: String,
    pub stop: StopKind,
    pub steps: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Part of the input that the service read from its cache, as it reports.
    pub cached_tokens: u64,
    pub model: String,
}

/// What an operator said about a call.
pub(crate) enum Answer {
    Yes,
    /// There is a grant for it now, which is looked at when the call starts.
    Granted,
    Automatic(Ticket),
    No(String),
    /// Nobody has decided, and the request stays open.
    Later {
        id: String,
        why: String,
    },
    /// The reason to ask may be gone.
    Again,
}

struct Prepared {
    call: ToolCall,
    outcome: Prep,
}
enum Prep {
    Run {
        tool: Arc<Tool>,
        exec_id: String,
        mutates: bool,
        summary: String,
        granted: bool,
        automatic: Option<Ticket>,
        alters: BTreeMap<PathBuf, bool>,
    },
    Answer(ToolOutput),
}

pub const HOOKS_DECIDED: &str = "somebody decided about the hooks";

/// What the model is told after an answer that the output limit has cut. What it
/// writes next belongs to that answer.
pub const CUT: &str = "your output reached the length limit and was cut off. Continue, in smaller steps.";

/// What the model is told behind an answer that somebody interrupted.
const INTERRUPTED: &str = "this answer was interrupted before it was complete, so what follows in it was never said.";

/// What the model is told of calls that the output limit has cut.
fn dropped(tools: &[String]) -> String {
    let names: Vec<String> = tools.iter().map(|n| format!("`{}`", text::fit(n, 64))).collect();
    format!(
        "your call to {} was cut off by the output limit and was NOT executed. The same call would be cut off again: \
         make it smaller, for example by writing the beginning of a file and adding the rest with edit.",
        names.join(", ")
    )
}

impl Runtime {
    pub fn new(config: Config, paths: Paths, db: Db) -> Result<Arc<Self>> {
        let rt = Self {
            sessions: Sessions { db: db.clone() },
            router: ModelRouter::new(config.clone()),
            policy: PolicyEngine::new(&config, &paths, db.clone())?,
            registry: Registry::default(),
            procs: ProcessManager::default(),
            skills: Skills::new(&paths, db.clone()),
            mcp: Mcp::default(),
            external: External::new(&config, paths.config_file()),
            subagents: Subagents::default(),
            owner: Default::default(),
            host: healix_platform::host::info(),
            shell: Shell::select(&config.execution.shell).ok(),
            programs: PROGRAMS.iter().filter(|p| healix_platform::which(p).is_some()).map(|p| p.to_string()).collect(),
            files: Default::default(),
            titles: Default::default(),
            gate: Default::default(),
            beside: Default::default(),
            hashes: Default::default(),
            me: Default::default(),
            config,
            paths,
            db,
        };
        tools::register(&rt.registry, &rt.config);
        Ok(Arc::new_cyclic(|me| Self { me: me.clone(), ..rt }))
    }

    /// Ask a model on behalf of a session, or of `owner` where there is none.
    /// Attempts that brought no answer are counted here if the service said
    /// what they cost, each as soon as it is known: who asks may give up during
    /// the pauses between them. The answer itself is counted by who asked.
    pub async fn ask_model(
        &self,
        owner: &str,
        task: &str,
        req: ChatRequest,
        sink: Sink<'_>,
        cancel: &CancellationToken,
    ) -> Result<ChatResponse, ProviderError> {
        let result = self.model_request(owner, task, req, sink, cancel).await;
        let category = match task {
            "title" => "title",
            "report" => "report",
            _ => "auxiliary",
        };
        tracing::debug!(category, success = result.is_ok(), "model request");
        result
    }

    pub(crate) async fn model_request(
        &self,
        owner: &str,
        task: &str,
        req: ChatRequest,
        sink: Sink<'_>,
        cancel: &CancellationToken,
    ) -> Result<ChatResponse, ProviderError> {
        let billed = Mutex::new(vec![]);
        // A sink must not block, so they are written beside it.
        let own = |e: StreamEvent| match e {
            StreamEvent::Billed { model, usage } => {
                let work = self.sessions.keep_usage(owner, &model, &usage);
                billed.lock().unwrap_or_else(|e| e.into_inner()).push(work);
            }
            e => {
                let reason = match &e {
                    StreamEvent::Retry { .. } => Some("retry"),
                    StreamEvent::Fallback { .. } => Some("fallback"),
                    StreamEvent::EffortLowered { .. } => Some("effort"),
                    _ => None,
                };
                if let Some(reason) = reason {
                    tracing::debug!(reason, "model reroute");
                }
                sink(e);
            }
        };
        let r = self.router.chat(task, req, &own, cancel).await;
        Sessions::kept(billed.into_inner().unwrap_or_else(|e| e.into_inner()), cancel).await;
        r
    }

    /// Apply the operator's execution limits to a command.
    pub fn limit(&self, mut spec: ExecSpec, cwd: &Path, timeout: Option<u64>) -> ExecSpec {
        let e = &self.config.execution;
        spec.cwd = Some(cwd.into());
        spec.timeout = Duration::from_secs(timeout.unwrap_or(e.timeout_secs).clamp(1, e.max_timeout_secs));
        spec.max_output = e.max_output_bytes;
        spec.encoding = e.encoding.clone();
        spec.scrub = e.scrub_env.clone();
        spec.scrub.extend(self.external.current().secret_env.iter().cloned());
        // First, so that a call can replace them.
        let general = self.config.shared.env.iter().map(|(k, v)| (k.clone(), v.clone()));
        spec.env.splice(0..0, general);
        spec
    }

    pub fn create_session(&self, kind: &str, workspace: &Path) -> Result<Arc<Session>> {
        let profile = if kind == "chat" { self.config.policy.profile } else { self.config.policy.daemon_profile };
        self.open(&self.sessions.create(kind, workspace, profile, None)?)
    }

    pub fn open(&self, info: &SessionInfo) -> Result<Arc<Session>> {
        self.open_with(info, None, 0)
    }

    /// Prepare a stored session for use, repairing an interrupted turn.
    pub fn open_with(&self, info: &SessionInfo, incident: Option<String>, depth: u8) -> Result<Arc<Session>> {
        self.sessions.repair(&info.id)?;
        let live = Live {
            activated: self.sessions.loaded(&info.id)?,
            seen: self.sessions.seen(&info.id)?,
            made: self.sessions.made(&info.id)?,
            auto_edits: self.config.policy.auto_accept_edits,
            only_reads: info.only_reads(),
            ..Default::default()
        };
        live.planning.store(info.planning, Relaxed);
        Ok(Arc::new(Session {
            id: info.id.clone(),
            workspace: info.workspace.clone().into(),
            profile: info.profile,
            incident: incident.or(info.incident_id.clone()),
            depth,
            settings: info.settings.clone(),
            pause: Default::default(),
            live: Arc::new(Mutex::new(live)),
        }))
    }

    pub async fn run_turn(
        self: &Arc<Self>,
        s: &Arc<Session>,
        input: &str,
        ui: Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Result<TurnOutcome> {
        self.run_turn_for("default", s, input, ui, cancel).await
    }

    /// Process one user message to completion. An empty `input` continues an
    /// interrupted turn.
    pub async fn run_turn_for(
        self: &Arc<Self>,
        task: &str,
        s: &Arc<Session>,
        input: &str,
        ui: Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Result<TurnOutcome> {
        // Fail before recording anything if no model can answer.
        let model = s.settings.model.as_deref();
        self.router.resolve_for(model, task)?;
        let busy = s.live().busy.clone();
        let _turn = tokio::select! {
            t = busy.lock() => t,
            _ = cancel.cancelled() => anyhow::bail!(Said::new("e.cancelled_before_it_began")),
        };
        self.sessions.repair(&s.id)?;
        self.admit(s, input, &ui, cancel).await?;
        if !input.is_empty() {
            self.sessions.set_objective(&s.id, &redact(input))?;
            self.sessions.append(&s.id, &Message::user(redact(input)))?;
        }
        if s.depth == 0 && !input.is_empty() {
            s.live().turn = Some(crate::session::Turn::new(&new_id("turn"), &s.id, input));
        }
        self.mcp.start(self, s, cancel);
        crate::a2a::offer(self);
        let r = self.run_loop(task, s, ui, cancel).await;
        if let Err(e) = &r {
            self.tell_failure(s, e);
        }
        if !matches!(&r, Ok(o) if o.stop == StopKind::Paused) {
            self.checkpoint(s, "idle", 0)?;
        }
        r
    }

    /// Let the operator's hooks look at a prompt before it becomes part of the
    /// conversation. An error means that one of them refused it.
    pub async fn admit(
        self: &Arc<Self>,
        s: &Arc<Session>,
        input: &str,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut context = vec![];
        if !std::mem::replace(&mut s.live().greeted, true) {
            let source = if self.sessions.active(&s.id)?.is_empty() { "startup" } else { "resume" };
            let o = self.hooks(s, "SessionStart", source, None, json!({"source": source}), ui, cancel).await;
            context.extend(o.context);
            if s.depth > 0 {
                let role =
                    self.subagents.list().into_iter().find(|a| a.session == s.id).map_or(String::new(), |a| a.role);
                context.extend(self.hooks(s, "SubagentStart", &role, None, json!({}), ui, cancel).await.context);
            }
        }
        if !input.is_empty() {
            let o = self.hooks(s, "UserPromptSubmit", "", None, json!({"prompt": input}), ui, cancel).await;
            if let Some(why) = o.block {
                anyhow::bail!(Said::new("e.a_hook_refused_this_prompt").with("why", redact(&why)));
            }
            context.extend(o.context);
        }
        for c in context {
            s.live().inbox.push(prompt::untrusted("hook", &c));
        }
        Ok(())
    }

    /// Take in what people added while the work was going on.
    async fn join(
        self: &Arc<Self>,
        task: &str,
        s: &Arc<Session>,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> bool {
        let mut any = false;
        for (id, text) in ui.additions() {
            let refused = self.admit(s, &text, ui, cancel).await.err().map(|e| e.to_string());
            if cancel.is_cancelled() {
                break; // It stays queued and runs on its own.
            }
            let ok = refused.is_none();
            if ui.settle(&id, refused.as_deref()) && ok {
                s.live().auto.revoke();
                self.attach_all(task, s, (&id, &text), ui, cancel).await;
                // Somebody is there again.
                if let Some(t) = &s.live().turn {
                    t.unanswered.store(false, SeqCst);
                }
                any = true;
            }
        }
        any
    }

    fn checkpoint(&self, s: &Session, phase: &str, step: u32) -> Result<()> {
        let state = {
            let live = s.live();
            json!({"activated": live.activated.names(), "incident": s.incident, "seen": body::stored(&live.seen), "made": live.made.stored()})
        };
        self.sessions.checkpoint(&s.id, phase, step, &state)
    }

    async fn run_loop(
        self: &Arc<Self>,
        task: &str,
        s: &Arc<Session>,
        ui: Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Result<TurnOutcome> {
        let started = Instant::now();
        let cfg = &self.config.agent;
        let caps = self.router.capabilities(s.settings.model.as_deref(), task)?;
        let mut out = TurnOutcome {
            session: s.id.clone(),
            text: String::new(),
            stop: StopKind::Completed,
            steps: 0,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            model: String::new(),
        };
        let mut repeats = Repeats::new(cfg.max_identical_calls);
        // Input that the service had in its cache is no new work.
        let mut fresh = 0;
        let (mut overflow, mut continued) = (0, 0);
        let mut end = Ending::default();
        let mut called_tools = false;
        context::begin(s);
        let (mut told, mut bare) = (false, false);
        // Messages whose pictures the next request goes without, and why.
        let (mut without, mut refusal, mut for_good) = (HashSet::<i64>::new(), String::new(), false);
        {
            let mut live = s.live();
            live.task = task.into();
            (live.plan, live.waited) = (None, Duration::ZERO);
        }
        loop {
            if std::mem::take(&mut end.over) {
                let more = !cancel.is_cancelled()
                    && !s.pause.load(Relaxed)
                    && self.reached(s, out.steps, fresh, started).is_ok_and(|l| l.is_none());
                if self.may_end(task, s, &ui, cancel, (&mut repeats, &mut end, &mut out), more).await? {
                    if out.stop == StopKind::Completed && s.live().turn.as_ref().is_some_and(|t| t.auto_blocked) {
                        out.stop = StopKind::Incomplete;
                        let message = Said::new("auto.incomplete").text(self.config.language.interface());
                        out.text.push_str(&format!("\n{message}"));
                        ui.event(AgentEvent::Notice { message });
                    } else if out.stop == StopKind::Completed && out.text.trim().is_empty() && !called_tools {
                        // A normal provider stop can still leave a request unanswered.
                        // Do not turn this into a retryable provider error.
                        out.stop = StopKind::EmptyAnswer;
                    }
                    return Ok(out);
                }
            }
            if cancel.is_cancelled() {
                self.place_images(s)?;
                out.stop = StopKind::Cancelled;
                return Ok(out);
            }
            if s.pause.load(Relaxed) {
                out.stop = StopKind::Paused;
                self.place_images(s)?;
                self.checkpoint(s, "paused", out.steps)?;
                return Ok(out);
            }
            let mut limit = self.reached(s, out.steps, fresh, started)?;
            if out.stop == StopKind::Loop {
                limit = limit.or(Some(StopKind::Loop));
            }
            if limit.is_some() && self.stands(s, &repeats, &mut end, &mut out) {
                continue;
            }
            self.checkpoint(s, "model", out.steps)?;
            if limit.is_none() && self.join(task, s, &ui, cancel).await {
                repeats.news();
                end.goes_on();
                end.forget();
            }
            match context::compact_for(self, s, task, None, Why::Full, &ui, cancel).await {
                Ok(Some((before, after))) => ui.event(AgentEvent::Compacted { before, after }),
                Ok(None) => {}
                Err(_) if cancel.is_cancelled() => continue,
                Err(e) if self.stands(s, &repeats, &mut end, &mut out) => {
                    tracing::warn!("no check before the end: {e:#}");
                    continue;
                }
                Err(e) => return Err(e),
            }
            let found = self.subagents.news(s, self.config.agent.max_result_bytes);
            if !found.is_empty() {
                repeats.news();
                s.live().inbox.extend(found);
            }
            let inbox = std::mem::take(&mut s.live().inbox);
            for n in inbox {
                self.sessions.append(&s.id, &Message::notice(&redact(&n)))?;
            }
            self.place_images(s)?;
            if let Some(l) = limit
                && !told
            {
                told = true;
                let mut m = format!(
                    "the {l:?} limit of this turn is reached and no more tools can run. State what was done, \
                     what was verified, what remains and the next step."
                );
                if self.goes_on(s, l).is_some() {
                    m.push_str(" Nothing has failed: the operator can go on from here with another message.");
                }
                self.sessions.append(&s.id, &Message::notice(&m))?;
            }
            // Requests only ever grow at their end. Whatever stands before is
            // sent again byte for byte, so that the service finds it in its
            // cache. What changed is therefore told, not rewritten.
            let mut active = self.sessions.active(&s.id)?;
            let prompt::Prepared { system, say } = prompt::prepare(self, s, &mut active, out.steps == 0).await?;
            say.into_iter().for_each(|message| ui.event(AgentEvent::Notice { message }));
            for (_, m) in active.iter_mut().filter(|(seq, _)| without.contains(seq)) {
                m.refuse_images();
            }
            s.restore_replay(&mut active);
            let messages = context::assemble(&self.sessions.get(&s.id)?, &active);
            // At a limit the list stays, for the same reason.
            let tools = if bare { vec![] } else { self.tool_specs(s) };
            let estimate = context::tokens(&messages, caps.images)
                + text::estimate_tokens(&system)
                + tools.iter().map(context::tool_tokens).sum::<usize>();
            let room = context::room(self, Some(s), s.settings.model.as_deref(), task)?;
            let req = ChatRequest {
                images: self.sessions.images(&s.id, &messages)?,
                system,
                tools,
                messages,
                ongoing: true,
                max_output_tokens: room.output.or(s.settings.max_output_tokens),
                temperature: s.settings.temperature,
                model_override: s.settings.model.clone(),
                effort: s.settings.effort.clone(),
                priority: s.settings.priority,
                owner: s.id.clone(),
                ..Default::default()
            };
            let fell = Arc::new(AtomicBool::new(false));
            let (sink_ui, sink_fell) = (ui.clone(), fell.clone());
            let partial = Arc::new(Mutex::new(String::new()));
            let written = partial.clone();
            let void = move || written.lock().unwrap_or_else(|e| e.into_inner()).clear();
            let written = partial.clone();
            let lang = self.config.language.interface();
            // Measure only the interval between explicit provider signals.
            // A retry, fallback, error or cancellation also ends the interval.
            let thinking = Mutex::new(None::<Instant>);
            let speaking = AtomicBool::new(false);
            let finish = |late: bool| {
                let since = thinking.lock().unwrap_or_else(|e| e.into_inner()).take();
                if late || since.is_some() {
                    ui.event(AgentEvent::ThinkingCompleted {
                        elapsed_ms: since.map(|t| t.elapsed().as_millis() as u64),
                    });
                }
            };
            let sink = |e: StreamEvent| match e {
                StreamEvent::Text(delta) => {
                    if !delta.is_empty() && !speaking.swap(true, Relaxed) {
                        finish(false);
                        sink_ui.event(AgentEvent::Responding);
                    }
                    written.lock().unwrap_or_else(|e| e.into_inner()).push_str(&delta);
                    sink_ui.event(AgentEvent::Text { delta });
                }
                StreamEvent::Thinking { seen: true } => {
                    let mut start = thinking.lock().unwrap_or_else(|e| e.into_inner());
                    if start.is_none() {
                        *start = Some(Instant::now());
                        speaking.store(false, Relaxed);
                        sink_ui.event(AgentEvent::ThinkingStarted);
                    }
                }
                StreamEvent::Thinking { seen: false } => finish(true),
                StreamEvent::PublicSummary(text) => sink_ui.public_summary(text),
                StreamEvent::ToolCall(_) => finish(false),
                StreamEvent::Billed { .. } => {}
                StreamEvent::Retry { delay, attempt, max, .. } => {
                    finish(false);
                    speaking.store(false, Relaxed);
                    void();
                    sink_ui.event(AgentEvent::TextReset);
                    sink_ui.event(AgentEvent::ProviderRetry { attempt, max, delay_ms: delay.as_millis() as u64 });
                }
                StreamEvent::EffortLowered { from, to } => {
                    let message = Said::new("provider.effort_lowered").with("from", from).with("to", to).text(lang);
                    sink_ui.event(AgentEvent::Notice { message });
                }
                StreamEvent::Fallback { from, to } => {
                    sink_fell.store(true, Relaxed);
                    finish(false);
                    speaking.store(false, Relaxed);
                    void();
                    sink_ui.event(AgentEvent::TextReset);
                    sink_ui.event(AgentEvent::Notice { message: format!("{from} is unavailable; using {to}") });
                }
            };
            let response = self.model_request(&s.id, task, req, &sink, cancel).await;
            if response.is_err() {
                tracing::debug!(
                    category = request_category(end.stands(), &[]),
                    child = s.depth > 0,
                    success = false,
                    "model request"
                );
            }
            finish(false);
            let mut resp = match response {
                Ok(r) => r,
                Err(ProviderError::Cancelled) => {
                    // The person has seen it and may speak of it.
                    let text = std::mem::take(&mut *partial.lock().unwrap_or_else(|e| e.into_inner()));
                    if !text.trim().is_empty() {
                        self.sessions.append(&s.id, &Message::assistant(redact(text.trim_end())))?;
                        self.sessions.append(&s.id, &Message::notice(INTERRUPTED))?;
                    }
                    continue;
                }
                Err(e) => {
                    // The router has already asked a fallback without images,
                    // and what that one refuses says nothing about this model.
                    let ours = caps.images && !fell.load(Relaxed) && e.may_be_images();
                    let (fresh, older) = if ours { suspects(&active) } else { Default::default() };
                    if fresh.is_empty()
                        && overflow < 4
                        && let ProviderError::ContextTooLong(m) = &e
                    {
                        overflow += 1;
                        tracing::warn!("context overflow: {m}");
                        // With what is known now it may fit as it is.
                        let new = context::refused(self, s, task, &e, fell.load(Relaxed))?;
                        let force = (!new).then_some("");
                        let done = match context::compact_for(self, s, task, force, Why::Refused, &ui, cancel).await {
                            Err(e) if !cancel.is_cancelled() && self.stands(s, &repeats, &mut end, &mut out) => {
                                tracing::warn!("no check before the end: {e:#}");
                                continue;
                            }
                            r => r?,
                        };
                        if done.is_none() && new {
                            continue;
                        }
                        if let Some((before, after)) = done {
                            ui.event(AgentEvent::Compacted { before, after });
                            // The pictures were not the reason, or not alone.
                            without.clear();
                            continue;
                        }
                    }
                    // A picture that is refused would be refused with every
                    // later request too. It stays away only if that helps, and
                    // one that was accepted before only if the error is about
                    // images: it may be a passing one.
                    let (next, blamed) = if fresh.is_empty() { (older, e.speaks_of_images()) } else { (fresh, true) };
                    if next.is_empty() {
                        if self.stands(s, &repeats, &mut end, &mut out) {
                            tracing::warn!("no check before the end: {e}");
                            ui.event(AgentEvent::TextReset);
                            continue;
                        }
                        return Err(e.into());
                    }
                    tracing::warn!("trying again without images: {e}");
                    ui.event(AgentEvent::TextReset);
                    if without.is_empty() {
                        refusal = e.to_string();
                    }
                    for_good = blamed;
                    without.extend(next);
                    continue;
                }
            };
            tracing::debug!(
                category = request_category(end.stands(), &resp.tool_calls),
                child = s.depth > 0,
                success = true,
                input = resp.usage.input,
                cached = resp.usage.cached,
                output = resp.usage.output,
                "model request"
            );
            // A long piece of work may come to its limits again and again.
            overflow = 0;
            let whole = without.is_empty() && !fell.load(Relaxed);
            context::answered(self, s, task, estimate, if whole { resp.usage.input as usize } else { 0 })?;
            if !without.is_empty() {
                let detail = text::fit(&redact(&refusal), 200);
                if for_good && !fell.load(Relaxed) {
                    for (seq, m) in active.iter().filter(|(seq, _)| without.contains(seq)) {
                        self.sessions.refuse_images(*seq, m)?;
                        for i in m.images() {
                            ui.event(AgentEvent::Attached {
                                path: i.name.clone(),
                                note: format!("left out from now on, the service did not accept it: {detail}"),
                                code: "refused".into(),
                                detail: detail.clone(),
                            });
                        }
                    }
                } else {
                    let message = format!("this answer was made without images, which stay for the next: {detail}");
                    ui.event(AgentEvent::Notice { message });
                }
                without.clear();
            }
            for c in &mut resp.tool_calls {
                crate::tools::as_meant(&mut c.name, &mut c.arguments, |t| self.registry.get(t, &s.workspace).is_some());
            }
            out.steps += 1;
            out.input_tokens += resp.usage.input;
            out.output_tokens += resp.usage.output;
            out.model = resp.model.clone();
            out.cached_tokens += resp.usage.cached;
            fresh += resp.usage.input.saturating_sub(resp.usage.cached) + resp.usage.output;
            if !self.sessions.record_answer_usage(&s.id, &resp.model, &resp.usage, cancel).await? {
                out.stop = StopKind::Cancelled;
                return Ok(out);
            }
            ui.event(AgentEvent::Usage {
                model: resp.model.clone(),
                input: out.input_tokens,
                output: out.output_tokens,
                step: resp.usage,
                // As the service counted, if it did.
                context_tokens: if resp.usage.input > 0 { resp.usage.input as usize } else { estimate },
                context_window: caps.context_window,
            });
            if limit.is_some() && !bare && resp.text.trim().is_empty() && !resp.tool_calls.is_empty() {
                // It wants to go on. Without tools it has to answer; this is
                // the same step once more.
                bare = true;
                out.steps -= 1;
                continue;
            }
            let calls =
                if limit.is_none() && resp.stop == StopReason::ToolUse { resp.tool_calls.clone() } else { vec![] };
            resp.text = redact(&resp.text);
            if calls.is_empty() && resp.stop == StopReason::End && resp.text.trim().is_empty() {
                resp.text.clear();
            }
            if !(resp.text.is_empty() && calls.is_empty()) {
                let seq = self.sessions.append(
                    &s.id,
                    &Message::Assistant {
                        text: resp.text.clone(),
                        tool_calls: redact_calls(&calls),
                        meta: resp.meta.clone(),
                    },
                )?;
                if resp.meta["parts"].as_array().is_some_and(|parts| parts.iter().any(|p| p.get("keep").is_some())) {
                    s.live().replay.insert(seq, resp.meta);
                }
            }
            ui.event(AgentEvent::Message { text: resp.text.clone() });
            out.text = resp.text.clone();
            if let Some(l) = limit {
                out.stop = l;
                if let Some(message) = self.goes_on(s, l) {
                    ui.event(AgentEvent::Notice { message });
                }
                return Ok(out);
            }
            if resp.stop == StopReason::Length && !resp.dropped.is_empty() {
                self.sessions.append(&s.id, &Message::notice(&dropped(&resp.dropped)))?;
            }
            if resp.stop != StopReason::Length {
                continued = 0;
            }
            if resp.stop == StopReason::Length && continued < 3 {
                continued += 1;
                end.cut(&resp.text);
                self.sessions.append(&s.id, &Message::notice(CUT))?;
                continue;
            }
            if calls.is_empty() && resp.stop != StopReason::End {
                if self.stands(s, &repeats, &mut end, &mut out) {
                    continue;
                }
                // Keep the partial answer, but never release dependent work.
                out.stop = if resp.stop == StopReason::Refusal { StopKind::Refused } else { StopKind::Incomplete };
                return Ok(out);
            }
            if calls.is_empty() {
                end.answered(&mut out.text);
                out.text = redact(&out.text);
                continue;
            }
            called_tools = true;
            end.works();
            self.checkpoint(s, "tools", out.steps)?;
            let looping = match self.execute(s, calls, &ui, cancel, &mut repeats).await {
                Ok(l) => l,
                Err(e) => {
                    // Some results are missing, and pictures may not stand
                    // between results. `repair` tells the model.
                    s.live().images.clear();
                    return Err(e);
                }
            };
            // At once: the results promise them, and this process may end.
            self.place_images(s)?;
            let plan = s.live().plan.take();
            if let Some(plan) = plan {
                // Nobody can decide on it here, so it is what this turn gives.
                let plan = redact(&plan);
                self.sessions.append(&s.id, &Message::assistant(&plan))?;
                ui.event(AgentEvent::Text { delta: plan.clone() });
                ui.event(AgentEvent::Message { text: plan.clone() });
                out.text = plan;
                return Ok(out);
            }
            if looping {
                out.stop = StopKind::Loop;
            }
        }
    }

    /// The limit that this turn has reached, except that of going in a circle.
    fn reached(&self, s: &Session, steps: u32, fresh: u64, started: Instant) -> Result<Option<StopKind>> {
        let cfg = &self.config.agent;
        let time = Duration::from_secs(s.settings.max_turn_secs.unwrap_or(cfg.max_turn_secs));
        Ok(if steps >= s.settings.max_steps.unwrap_or(cfg.max_steps) {
            Some(StopKind::StepBudget)
        } else if fresh >= cfg.max_turn_tokens || self.over_budget(s)? {
            Some(StopKind::TokenBudget)
        } else if started.elapsed().saturating_sub(s.live().waited) >= time {
            Some(StopKind::TimeBudget)
        } else {
            None
        })
    }

    /// Whether a turn that has its answer ends with it. `more`: the model may
    /// still be asked something.
    async fn may_end(
        self: &Arc<Self>,
        task: &str,
        s: &Arc<Session>,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
        (repeats, end, out): (&mut Repeats, &mut Ending, &mut TurnOutcome),
        more: bool,
    ) -> Result<bool> {
        let now = self.changed(s, repeats, end);
        end.accept(&mut out.text, now);
        // Somebody added something while the last answer was written.
        if self.join(task, s, ui, cancel).await {
            repeats.news();
            end.goes_on();
            end.forget();
            return Ok(false);
        }
        // Or a subagent has finished meanwhile.
        if self.subagents.has_news(s) && (!end.stands() || more && end.hears_news(now)) {
            return Ok(false);
        }
        // Before the hooks, which look at the final answer.
        let check = if more && !end.stands() { self.before_the_end(s, &**ui, now, end) } else { Ok(None) };
        match check {
            Ok(Some(m)) => {
                self.sessions.append(&s.id, &Message::notice(&redact(&m)))?;
                end.ask(&out.text, now);
                // It is asked to look at the same files again.
                repeats.news();
                let message = Said::new("turn.checked").text(self.config.language.interface());
                ui.event(AgentEvent::Notice { message });
                return Ok(false);
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("no check before the end: {e:#}"),
        }
        if end.held < 3 {
            let input = json!({"stop_hook_active": end.held > 0, "last_assistant_message": out.text, "waiting_approvals": self.left_open(s)});
            let role = self.subagents.list().into_iter().find(|a| a.session == s.id).map_or(String::new(), |a| a.role);
            let event = if s.depth == 0 { "Stop" } else { "SubagentStop" };
            let o = self.hooks(s, event, &role, None, input, ui, cancel).await;
            if let Some(why) = o.block {
                end.held += 1;
                end.goes_on();
                let m = format!("a hook does not let this turn end yet:\n{why}");
                self.sessions.append(&s.id, &Message::notice(&redact(&m)))?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// What a person reads who can simply go on after this limit. Work that
    /// nobody follows ends there, as does what goes round in a circle.
    fn goes_on(&self, s: &Session, l: StopKind) -> Option<String> {
        if s.depth > 0 || !s.live().turn.as_ref().is_some_and(|t| t.attended) {
            return None;
        }
        let cfg = &self.config.agent;
        let (key, n) = match l {
            StopKind::StepBudget => ("limit.steps", u64::from(s.settings.max_steps.unwrap_or(cfg.max_steps))),
            StopKind::TimeBudget => ("limit.seconds", s.settings.max_turn_secs.unwrap_or(cfg.max_turn_secs)),
            // The budget of a session stays used up.
            StopKind::TokenBudget if s.settings.token_budget.is_none() => ("limit.tokens", cfg.max_turn_tokens),
            _ => return None,
        };
        Some(Said::new(key).with("n", n).text(self.config.language.interface()))
    }

    /// What this work went on without. A hook that wants it done cannot have it.
    fn left_open(&self, s: &Session) -> i64 {
        let c = crate::grants::Caller::of(s);
        crate::grants::left_open(&self.db, &c.session, c.task.as_deref()).unwrap_or_default()
    }

    /// Store the pictures that wait. Only after all results of a response.
    fn place_images(&self, s: &Session) -> Result<()> {
        let images = std::mem::take(&mut s.live().images);
        for m in images {
            self.sessions.append(&s.id, &m)?;
        }
        Ok(())
    }

    fn over_budget(&self, s: &Session) -> Result<bool> {
        let Some(max) = s.settings.token_budget else { return Ok(false) };
        let i = self.sessions.get(&s.id)?;
        Ok(i.input_tokens + i.output_tokens >= max)
    }

    /// Whether this session may use a tool: the operator's policy first, then
    /// the session's own restrictions.
    pub fn tool_allowed(&self, s: &Session, tool: &str) -> bool {
        self.allowed_by(&s.settings, tool)
    }
    pub fn allowed_by(&self, settings: &healix_core::config::SessionPreset, tool: &str) -> bool {
        let hit = |l: &[String]| crate::policy::listed(l, tool);
        self.policy.tool_available(tool)
            && (settings.tools.is_empty() || hit(&settings.tools))
            && !hit(&settings.deny_tools)
    }

    /// Those that are always there, then the loaded ones in their order.
    pub(crate) fn tool_specs(&self, s: &Session) -> Vec<healix_providers::ToolSpec> {
        let on = s.live().activated.clone();
        self.specs_with(&s.workspace, &s.settings, &on)
    }
    pub(crate) fn specs_with(
        &self,
        workspace: &Path,
        settings: &healix_core::config::SessionPreset,
        on: &Loaded,
    ) -> Vec<healix_providers::ToolSpec> {
        let all = self.registry.all(workspace);
        let loaded = on.names().iter().filter_map(|n| all.iter().find(|t| !t.core && t.name == *n));
        all.iter()
            .filter(|t| t.core)
            .chain(loaded)
            .filter(|t| self.allowed_by(settings, &t.name))
            .map(|t| t.spec())
            .collect()
    }

    pub async fn shutdown(&self) {
        self.beside.shutdown().await;
        self.procs.stop_all().await;
        self.mcp.shutdown().await;
    }
}

/// Messages with pictures that can be the reason for a refusal: those that no
/// model has answered yet, and the others.
fn suspects(active: &[(i64, Message)]) -> (Vec<i64>, Vec<i64>) {
    let new = active.iter().rposition(|(_, m)| matches!(m, Message::Assistant { .. })).map_or(0, |i| i + 1);
    let of = |part: &[(i64, Message)]| -> Vec<i64> {
        part.iter().filter(|(_, m)| m.images().iter().any(|i| !i.refused)).map(|(seq, _)| *seq).collect()
    };
    (of(&active[new..]), of(&active[..new]))
}

// Only observable purposes. A read may be research or verification, so
// count verification only when the runtime explicitly requested a check.
fn request_category(check: bool, calls: &[ToolCall]) -> &'static str {
    if check {
        "verification"
    } else if !calls.is_empty() && calls.iter().all(|c| matches!(c.name.as_str(), "task_create" | "task_update")) {
        "task_only"
    } else {
        "primary"
    }
}

fn redact_calls(calls: &[ToolCall]) -> Vec<ToolCall> {
    calls
        .iter()
        .map(|c| ToolCall {
            arguments: healix_core::redact::redact_json(&c.arguments),
            invalid: c.invalid.as_deref().map(redact),
            ..c.clone()
        })
        .collect()
}

/// Identifies one exact action, for single-use approvals.
pub fn fingerprint(tool: &str, args: &Value, workspace: &Path) -> String {
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Object(o) => {
                let mut k: Vec<_> = o.iter().collect();
                k.sort_by_key(|(k, _)| k.as_str());
                Value::Array(k.into_iter().map(|(k, v)| json!([k, sorted(v)])).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            v => v.clone(),
        }
    }
    sha256_hex(json!([tool, sorted(args), workspace.to_string_lossy()]).to_string())
}

#[cfg(test)]
mod auto_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_categories_separate_bookkeeping_from_work_and_checks() {
        let call = |name: &str| ToolCall::parse("c".into(), name.into(), "{}");
        assert_eq!(request_category(false, &[]), "primary");
        assert_eq!(request_category(false, &[call("task_create"), call("task_update")]), "task_only");
        assert_eq!(request_category(false, &[call("task_update"), call("read")]), "primary");
        assert_eq!(request_category(true, &[]), "verification");
    }
}
