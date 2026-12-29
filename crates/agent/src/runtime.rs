//! The agent loop.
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

/// For looking through the workspace beside a command.
const LOOK: Duration = Duration::from_secs(5);
const CANCELLED: &str = "NOT EXECUTED: cancelled by the operator.";
const REFUSED: &str = "DENIED by policy";
/// For the refusal of a client that has no person, such as `healix run` in a
/// script. Models took the answer of a person for a reason to try another way.
const NOBODY: &str = "NOT APPROVED: nobody can approve anything while this work runs, so the request was refused \
    automatically. No person has decided about it. Do not try to reach the same with another command or tool: that is refused \
    as well. Continue with work that needs no approval, and say at the end what was left out because of this.";
pub const HOOKS_DECIDED: &str = "somebody decided about the hooks";

/// What the model hears of a call that the policy denied.
fn refusal(reason: &str, s: &Session) -> String {
    if reason == READ_ONLY && s.planning() {
        return PLANNING_DENIED.into();
    }
    format!("{REFUSED}: {reason}. Do not try to achieve the same effect another way.")
}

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
        let billed = Mutex::new(vec![]);
        // A sink must not block, so they are written beside it.
        let own = |e: StreamEvent| match e {
            StreamEvent::Billed { model, usage } => {
                let work = self.sessions.keep_usage(owner, &model, &usage);
                billed.lock().unwrap_or_else(|e| e.into_inner()).push(work);
            }
            e => sink(e),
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
            let sink = move |e: StreamEvent| match e {
                StreamEvent::Text(delta) => {
                    written.lock().unwrap_or_else(|e| e.into_inner()).push_str(&delta);
                    sink_ui.event(AgentEvent::Text { delta });
                }
                StreamEvent::ToolCall(_) | StreamEvent::Thinking { .. } | StreamEvent::Billed { .. } => {}
                StreamEvent::Retry { reason, delay, attempt, max } => {
                    void();
                    sink_ui.event(AgentEvent::TextReset);
                    let message = format!("{reason}; retry {attempt} of {max} in {:.1}s", delay.as_secs_f64());
                    sink_ui.event(AgentEvent::Notice { message });
                }
                StreamEvent::Fallback { from, to } => {
                    sink_fell.store(true, Relaxed);
                    void();
                    sink_ui.event(AgentEvent::TextReset);
                    sink_ui.event(AgentEvent::Notice { message: format!("{from} is unavailable; using {to}") });
                }
            };
            let mut resp = match self.ask_model(&s.id, task, req, &sink, cancel).await {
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
            if !(resp.text.is_empty() && calls.is_empty()) {
                self.sessions.append(
                    &s.id,
                    &Message::Assistant {
                        text: redact(&resp.text),
                        tool_calls: redact_calls(&calls),
                        meta: resp.meta.clone(),
                    },
                )?;
            }
            ui.event(AgentEvent::Message { text: redact(&resp.text) });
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
                continue;
            }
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

    /// Run the calls of one model response and store a result for each, in
    /// order. Neighbouring read-only calls run in parallel; changes, and calls whose
    /// order matters, run alone.
    async fn execute(
        self: &Arc<Self>,
        s: &Arc<Session>,
        calls: Vec<ToolCall>,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
    ) -> Result<bool> {
        let mut looping = false;
        let mut batch: Vec<Prepared> = vec![];
        s.live().calls = calls.len();
        // What was thought of together with a plan does not know the answer.
        let mut proposed = false;
        for call in calls {
            if proposed {
                let m = "NOT EXECUTED: a plan was proposed before this call. Decide anew with the answer to it.";
                batch.push(Prepared { call, outcome: Prep::Answer(ToolOutput::text(m).error(true)) });
                continue;
            }
            let again = repeats.next(&call.name, &call.arguments);
            looping |= again.hopeless;
            let p = if let Some(m) = again.refused {
                Prepared { call, outcome: Prep::Answer(ToolOutput::text(m).error(true)) }
            } else {
                // Finish pending reads first if this one may prompt or change something.
                let ctx = self.ctx(s, ui, cancel, &call);
                let quiet = self.registry.get(&call.name, &s.workspace).is_some_and(|t| {
                    !t.in_order && call.arguments.is_object() && !t.assessment(&call.arguments, &ctx).mutates
                });
                if !quiet {
                    self.flush(s, &mut batch, repeats, ui, cancel).await?;
                }
                self.prepare(s, call, ui, cancel).await?
            };
            proposed = p.call.name == PROPOSE && matches!(p.outcome, Prep::Run { .. }) && s.planning();
            let alone = matches!(&p.outcome, Prep::Run { mutates, tool, .. } if *mutates || tool.in_order);
            batch.push(p);
            if alone || batch.len() >= self.config.agent.max_parallel_tools {
                self.flush(s, &mut batch, repeats, ui, cancel).await?;
            }
        }
        self.flush(s, &mut batch, repeats, ui, cancel).await?;
        Ok(looping)
    }

    fn ctx(
        self: &Arc<Self>,
        s: &Arc<Session>,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
        call: &ToolCall,
    ) -> ToolCtx {
        ToolCtx {
            rt: self.clone(),
            session: s.clone(),
            ui: ui.clone(),
            cancel: cancel.clone(),
            call_id: call.id.clone(),
        }
    }

    /// Validate and authorize one call, and record that it is about to start.
    async fn prepare(
        self: &Arc<Self>,
        s: &Arc<Session>,
        call: ToolCall,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Result<Prepared> {
        let fail = |call: ToolCall, m: String| {
            ui.event(AgentEvent::ToolFinished {
                call_id: call.id.clone(),
                tool: call.name.clone(),
                ok: false,
                preview: text::fit(m.lines().next().unwrap_or(""), 300),
                lines: 1,
                brief: String::new(),
                diff: false,
                duration_ms: 0,
            });
            Ok(Prepared { call, outcome: Prep::Answer(ToolOutput::text(m).error(true)) })
        };
        if cancel.is_cancelled() {
            return fail(call, CANCELLED.into());
        }
        if call.name.starts_with("mcp__")
            && self.registry.get(&call.name, &s.workspace).is_none()
            && let Err(e) = self.mcp.wait_for(self, s, &call.name, cancel).await
        {
            let mut p = fail(call, e.to_string())?;
            if crate::mcp::outside(&e)
                && let Prep::Answer(o) = &mut p.outcome
            {
                o.text = prompt::untrusted("mcp", &o.text);
            }
            return Ok(p);
        }
        let Some(tool) = self.registry.get(&call.name, &s.workspace) else {
            let near: Vec<String> =
                self.registry.search(&call.name, 3, &s.workspace).iter().map(|t| t.name.clone()).collect();
            let m = format!(
                "There is no tool named {:?}. Similar: {}. Use tool_search to find tools.",
                call.name,
                near.join(", ")
            );
            return fail(call, m);
        };
        if let Some(raw) = &call.invalid {
            let m = format!("The arguments are not a valid JSON object: {}", text::fit(raw, 300));
            return fail(call, m);
        }
        if let Err(e) = tool.validate(&call.arguments) {
            // The model may have guessed the schema of a tool it has not loaded.
            s.live().activated.insert(tool.name.clone());
            let m = format!("Invalid arguments: {e}\nExpected schema: {}", tool.schema);
            return fail(call, m);
        }
        let ctx = self.ctx(s, ui, cancel, &call);
        let a = tool.assessment(&call.arguments, &ctx);
        let summary = redact(&a.summary);
        let exec_id = new_id("exe");
        let record = |status: &str, note: &str| {
            self.db.exec(
                "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,mutates,args,status,summary,started_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    exec_id, s.id, call.id, tool.name, a.risk.to_string(), a.mutates,
                    text::truncate_middle(&healix_core::redact::redact_json(&call.arguments).to_string(), 8000).0,
                    status, format!("{summary}{note}"), now()
                ],
            )
        };
        let audit = |action: &str, extra: Value| {
            self.db.audit(
                &ctx.actor(),
                action,
                &tool.name,
                &json!({"summary": summary, "risk": a.risk, "profile": s.permission(), "detail": extra}),
            )
        };
        // Asked anew each time, because the answer may change meanwhile.
        let judge = || self.judge(s, &tool, &a);
        // What is denied must not tell whether a file is there.
        if self.tool_allowed(s, &tool.name)
            && !matches!(judge(), Decision::Deny { .. })
            && let Some(m) = crate::tools::exec::no_such_program(&tool.name, &call.arguments, &ctx)
        {
            return fail(call, m);
        }
        let (mut by_hook, mut granted);
        let mut waits = None;
        let mut automatic = None;
        let denied = loop {
            granted = false;
            let decision = if self.tool_allowed(s, &tool.name) {
                judge()
            } else {
                Decision::Deny { reason: format!("tool {} is not available in this session", tool.name) }
            };
            // Nothing is asked about what the policy forbids in any case.
            let (hook, lost) = if matches!(decision, Decision::Deny { .. }) {
                (None, None)
            } else {
                let input = crate::hooks::tool_input(&call);
                let o = self.hooks(s, "PreToolUse", &tool.name, Some(&a), input, ui, cancel).await;
                (o.verdict, o.lost)
            };
            by_hook = matches!(hook, Some(crate::policy::HookVerdict::Deny(_)));
            break match self.policy.conclude(decision, hook, a.risk) {
                Decision::Allow => None,
                Decision::Deny { reason } => Some(refusal(&reason, s)),
                Decision::Ask { risk, reason, always } => {
                    let scope = self.policy.for_session(&a, &s.workspace).filter(|_| risk < Risk::R4 && !always);
                    let edits = scope.as_deref() == Some(FILE_EDITS) && risk <= Risk::R2 && s.live().accept_edits;
                    if edits || scope.as_ref().is_some_and(|sc| s.live().allowed.contains(sc)) {
                        break None;
                    }
                    let op = Op::of(&ctx, &tool, &call.arguments, &a, risk, &reason).await;
                    // What a hook or a rule wants to be asked is not answered in advance.
                    if !always && self.granted(&ctx, &op, &call.arguments)?.is_some() {
                        granted = true;
                        break None;
                    }
                    match self.ask_operator(&ctx, &tool, &call.arguments, &a, &op, always, scope, lost).await? {
                        Answer::Yes => None,
                        Answer::Automatic(ticket) => {
                            automatic = Some(ticket);
                            None
                        }
                        Answer::Granted => {
                            granted = true;
                            None
                        }
                        Answer::No(why) => Some(why),
                        Answer::Later { id, why } => {
                            waits = Some(id);
                            Some(why)
                        }
                        Answer::Again => continue,
                    }
                }
            };
        };
        // A hook or a person may have taken their time, and planning or a lower
        // level may have begun meanwhile. What was allowed before does not
        // count then.
        let denied = denied.or_else(|| match judge() {
            Decision::Deny { reason } => Some(refusal(&reason, s)),
            _ => None,
        });
        // Hooks that were interrupted have not said that it may run.
        let denied = denied.or_else(|| cancel.is_cancelled().then(|| CANCELLED.into()));
        if let Some(why) = denied {
            record("denied", "")?;
            audit("tool.denied", json!(why))?;
            // Not what a person or a hook has just decided themselves.
            if why.starts_with("NOT APPROVED") || why.starts_with(REFUSED) && !by_hook {
                let mut input = crate::hooks::tool_input(&call);
                input["reason"] = json!(why);
                // It is still open for a person.
                if let Some(id) = waits {
                    input["approval_id"] = json!(id);
                }
                self.tell_hooks(Some(s), "PermissionDenied", &tool.name, Some(&a), input);
            }
            return fail(call, why);
        }
        // With a grant this is only known when it starts.
        if !granted && (a.mutates || a.risk > Risk::R0) {
            self.not_open_any_more(&ctx, &tool.name, &call.arguments)?;
        }
        // Written before the call runs, so that a crash leaves evidence of it.
        record("started", "")?;
        if a.mutates || a.risk > Risk::R0 {
            audit("tool.start", Value::Null)?;
        }
        ui.event(AgentEvent::ToolStarted {
            call_id: call.id.clone(),
            tool: tool.name.clone(),
            summary: summary.clone(),
            risk: a.risk.to_string(),
        });
        Ok(Prepared {
            call,
            outcome: Prep::Run { tool, exec_id, mutates: a.mutates, summary, granted, automatic, alters: a.alters },
        })
    }

    /// What the policy says about a call at this moment.
    pub(crate) fn judge(&self, s: &Session, tool: &Tool, a: &Assessment) -> Decision {
        if a.also.iter().any(|n| crate::policy::listed(&s.settings.deny_tools, n)) {
            return Decision::Deny { reason: format!("tool {} is not available in this session", tool.name) };
        }
        match s.planning() {
            true => self.policy.decide_planning(&tool.name, a, &s.workspace),
            false => self.policy.decide(&tool.name, a, s.permission(), &s.workspace),
        }
    }

    /// Obtain an operator's decision. `lost`: it is only asked because an allowed
    /// hook does not run, since that decision about the hooks.
    #[allow(clippy::too_many_arguments)]
    async fn ask_operator(
        &self,
        ctx: &ToolCtx,
        tool: &Tool,
        args: &Value,
        a: &Assessment,
        op: &Op,
        always: bool,
        scope: Option<String>,
        lost: Option<String>,
    ) -> Result<Answer> {
        let (risk, summary, reason) = (op.risk, op.summary.as_str(), op.reason.as_str());
        let fp = fingerprint(&tool.name, args, &ctx.session.workspace);
        let caller = crate::grants::Caller::of(&ctx.session);
        let task = caller.task.as_deref().unwrap_or("");
        // Whoever said yes later has not seen another reason to ask.
        let same = always.then_some(reason);
        if self.db.use_late_approval(&fp, &caller.session, caller.attended, task, op.files(), same)? {
            return Ok(Answer::Yes);
        }
        let ask = Decision::Ask { risk, reason: reason.into(), always };
        let mut mandatory = always;
        match self.hooks_answer(ctx, &tool.name, args, a, ask).await? {
            Some(Decision::Allow) => return Ok(Answer::Yes),
            Some(Decision::Deny { reason }) => return Ok(Answer::No(format!("DENIED by a hook: {reason}"))),
            Some(Decision::Ask { always: true, .. }) => mandatory = true,
            _ => {}
        }
        if let Some(why) = self.undecided(ctx, a)? {
            return Ok(Answer::No(why));
        }
        let ttl = Duration::from_secs(self.config.policy.approval_timeout_secs);
        // The same call again while its request is still open.
        let open = "SELECT reason, context FROM approvals WHERE session_id=?1 AND fingerprint=?2 AND status='pending' AND expires_at>?3";
        let before = self.db.row(open, [ctx.session.id.as_str(), &fp, &now()])?;
        if let Some((ticket, reject)) = Ticket::current(&ctx.session) {
            if before.is_none()
                && !mandatory
                && lost.is_none()
                && op.files().is_some()
                && self.policy.automatic(&ticket.scope, &ctx.session, &tool.name, args, a, risk)
            {
                return Ok(Answer::Automatic(ticket));
            }
            if reject {
                self.auto_refused(ctx, tool, "outside_scope")?;
                return Ok(Answer::No("NOT APPROVED: outside the confirmed scope. Do not retry. Continue independent work and report what was blocked.".into()));
            }
        }
        let known = before.as_ref().is_some_and(|b| b["reason"] == reason);
        let put_off = before.filter(|b| b["context"]["deferred"] == true);
        let id = self.db.request_approval(
            &ctx.session.id,
            ctx.session.incident.as_deref(),
            &tool.name,
            args,
            &risk.to_string(),
            &fp,
            reason,
            // The call decides how long it waits. An answer counts until then.
            ttl + Duration::from_secs(30),
        )?;
        self.requested(ctx, a, &id);
        let req = ApprovalRequest {
            id: id.clone(),
            tool: tool.name.clone(),
            summary: summary.into(),
            risk: risk.to_string(),
            reason: reason.into(),
            args: healix_core::redact::redact_json(args),
            can_remember: scope.is_some(),
        };
        // What an operator needs to judge the request from anywhere.
        let diff = {
            let (c, name, a) = (ctx.clone(), tool.name.clone(), args.clone());
            let work = move || crate::tools::files::proposed(&c, &name, &a);
            let limit = Duration::from_secs(10);
            healix_platform::sys::with_deadline(limit, &ctx.cancel, work).await.ok().flatten().map(|d| redact(&d))
        };
        let context = json!({"diff": diff, "host": self.host.hostname, "user": healix_platform::sys::username(), "privileged": self.host.privileged,
            "workspace": ctx.session.workspace.display().to_string(), "summary": summary, "rememberable": scope.is_some(),
            "operation": (!always).then_some(op), "caller": caller, "lost": lost, "known": known,
            "grantable": !always && op.grantable(), "loads": op.loads, "files": op.files(), "similar": op.similar().filter(|_| !always)});
        self.db.exec("UPDATE approvals SET context=?2 WHERE id=?1", params![id, context.to_string()])?;
        // What earlier work has left open stays so if this one is cancelled.
        let cancelled = || -> Result<Answer> {
            match &put_off {
                Some(b) => drop(self.db.exec(
                    "UPDATE approvals SET reason=?2, context=?3 WHERE id=?1 AND status='pending'",
                    params![id, b["reason"].as_str(), b["context"].to_string()],
                )?),
                None => drop(self.db.decide_approval(&id, false, "cancelled")?),
            }
            Ok(Answer::No("NOT EXECUTED: cancelled while waiting for approval.".into()))
        };
        let me = healix_platform::sys::username();
        let answer = tokio::select! {
            a = ctx.ui.approve(&req) => a,
            _ = ctx.cancel.cancelled() => return cancelled(),
        };
        match answer {
            Approval::Once | Approval::Session => {
                if answer == Approval::Session
                    && let Some(sc) = scope
                {
                    ctx.session.live().allowed.insert(sc);
                }
                self.db.decide_approval(&id, true, &me)?;
                self.db.use_approval(&id)?;
                return Ok(Answer::Yes);
            }
            Approval::Deny => {
                self.db.decide_approval(&id, false, &me)?;
                return Ok(Answer::No(
                    "DENIED by the operator. Ask what they would prefer instead of retrying.".into(),
                ));
            }
            Approval::Unavailable => {}
        }
        ctx.ui.event(AgentEvent::ApprovalPending {
            id: id.clone(),
            tool: tool.name.clone(),
            summary: summary.into(),
            risk: risk.to_string(),
            reason: reason.into(),
        });
        let unanswered = ctx.session.live().turn.as_ref().is_some_and(|t| t.unanswered.load(SeqCst));
        if (unanswered || put_off.is_some() && !caller.attended)
            && let Some(later) = self.defer(ctx, &id, op, always, false)?
        {
            return Ok(later);
        }
        // The request may stay open for longer than this call waits.
        let until = Instant::now() + ttl;
        // Wait for a decision made elsewhere, e.g. `approval approve`.
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                _ = ctx.cancel.cancelled() => return cancelled(),
            }
            match self.db.approval_status(&id)?.as_str() {
                // Before anything else is made of it: the reason to ask may be gone.
                "pending" | "expired"
                    if lost
                        .as_ref()
                        .is_some_and(|l| crate::project_hooks::decided_since(&self.db, &ctx.session.workspace, l)) =>
                {
                    if self.db.withdraw_approval(&id, HOOKS_DECIDED)? {
                        ctx.ui.event(AgentEvent::ApprovalWithdrawn { id });
                        return Ok(Answer::Again);
                    }
                }
                "pending" if Instant::now() < until => {}
                "approved" if self.db.use_approval(&id)? => {
                    if self.db.count("SELECT remember FROM approvals WHERE id=?1", [&id])? != 0
                        && let Some(sc) = scope
                    {
                        ctx.session.live().allowed.insert(sc);
                    }
                    return Ok(Answer::Yes);
                }
                "settled" => return Ok(Answer::Granted),
                "denied" => {
                    let nobody = "SELECT count(*) FROM approvals WHERE id=?1 AND json_extract(context,'$.nobody')=1";
                    let nobody = self.db.count(nobody, [&id])? > 0;
                    return Ok(Answer::No(if nobody { NOBODY } else { "DENIED by the operator." }.into()));
                }
                // The same call elsewhere has used the answer up.
                "used" => return Ok(Answer::Again),
                _ => {
                    // Unless somebody has answered at this moment.
                    if let Some(later) = self.defer(ctx, &id, op, always, true)? {
                        return Ok(later);
                    }
                }
            }
        }
    }

    fn auto_refused(&self, ctx: &ToolCtx, tool: &Tool, reason: &str) -> Result<()> {
        if let Some(t) = &mut ctx.session.live().turn {
            t.auto_blocked = true;
        }
        // Other tools can have names supplied by an external server.
        let name = match tool.name.as_str() {
            "write" | "edit" | "exec" => tool.name.as_str(),
            _ => "other",
        };
        self.db.audit(&ctx.actor(), "auto.refused", &ctx.session.id, &json!({"tool":name,"reason":reason}))?;
        Ok(())
    }

    async fn flush(
        self: &Arc<Self>,
        s: &Arc<Session>,
        batch: &mut Vec<Prepared>,
        repeats: &mut Repeats,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let work = std::mem::take(batch).into_iter().map(|p| async move {
            let ran = match &p.outcome {
                Prep::Run { mutates, .. } => Some(*mutates),
                Prep::Answer(_) => None,
            };
            let out = match p.outcome {
                Prep::Answer(o) => o,
                Prep::Run { tool, exec_id, summary, granted, automatic, mutates, alters } => {
                    let ctx = self.ctx(s, ui, cancel, &p.call);
                    let mut refused = match granted {
                        true => self.start_granted(&ctx, &tool, &p.call.arguments, &exec_id).await?,
                        false => None,
                    };
                    let mut kept = vec![];
                    if refused.is_none() && !alters.is_empty() {
                        match keep_files(&ctx, alters).await {
                            Ok(k) => kept = k,
                            Err(e) => refused = Some(format!("NOT EXECUTED: {e:#}")),
                        }
                    }
                    let before = match mutates && matches!(&*tool.name, "exec" | "shell" | "terminal") {
                        true => look_before(&ctx).await,
                        false => None,
                    };
                    let mut spec = None;
                    if let Some(ticket) = automatic {
                        match ticket.start(&ctx, &tool, &p.call.arguments).await {
                            Some(cmd) => {
                                spec = cmd;
                                // Label a decision policy already made. Never log argv or paths.
                                let reason = match tool.name.as_str() {
                                    "write" => "write",
                                    "edit" => "edit",
                                    "exec" if p.call.arguments["program"] == "cargo" => "cargo",
                                    "exec" if p.call.arguments["program"] == "npm" => "npm",
                                    _ => "used",
                                };
                                self.db.audit(
                                    &ctx.actor(),
                                    "auto.used",
                                    &s.id,
                                    &json!({"tool":tool.name,"task":ticket.task,"reason":reason}),
                                )?;
                            }
                            None => {
                                self.auto_refused(&ctx, &tool, "scope_changed")?;
                                refused = Some("NOT EXECUTED: the confirmed scope changed.".into());
                            }
                        }
                    }
                    if let Some(why) = refused {
                        let sql = "UPDATE tool_executions SET status='denied', finished_at=?2 WHERE id=?1";
                        self.db.exec(sql, params![exec_id, now()])?;
                        ui.event(AgentEvent::ToolFinished {
                            call_id: p.call.id.clone(),
                            tool: tool.name.clone(),
                            ok: false,
                            preview: why.clone(),
                            lines: 1,
                            brief: String::new(),
                            diff: false,
                            duration_ms: 0,
                        });
                        return Ok((p.call, ToolOutput::text(why).error(true), None));
                    }

                    let out = self.invoke(s, &p.call, &tool, &exec_id, &summary, ui, cancel, spec).await;
                    look_after(&ctx, before, kept).await;
                    out?
                }
            };
            Ok::<_, anyhow::Error>((p.call, out, ran))
        });
        for r in futures::future::join_all(work).await {
            let (call, out, ran) = r?;
            if let Some(mutates) = ran {
                repeats.done(&call.name, &call.arguments, mutates, !out.is_error, &out.text);
            }
            self.sessions.append(
                &s.id,
                &Message::Tool { call_id: call.id, name: call.name, content: out.text, is_error: out.is_error },
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn perform(
        self: &Arc<Self>,
        s: &Arc<Session>,
        call: &ToolCall,
        tool: &Tool,
        exec_id: &str,
        summary: &str,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
        spec: Option<ExecSpec>,
    ) -> Result<ToolOutput> {
        let t = Instant::now();
        let ctx = self.ctx(s, ui, &cancel.child_token(), call);
        let inner = ctx.cancel.clone();
        // Tools with their own `timeout_secs` argument get a little longer
        // than they ask for, so that they can report the timeout themselves.
        let own = call.arguments["timeout_secs"].as_u64().unwrap_or(0).min(self.config.execution.max_timeout_secs);
        let limit = tool.timeout.max(Duration::from_secs(own + 15));
        // A separate task contains panics to this one call.
        let mut job = match spec {
            Some(cmd) => tokio::spawn(async move { tools::exec::run(&ctx, cmd).await }),
            None => tokio::spawn(tool.call(call.arguments.clone(), ctx)),
        };
        let r = tokio::select! {
            r = &mut job => r.unwrap_or_else(|e| Err(anyhow::anyhow!("the tool crashed: {e}"))),
            _ = tokio::time::sleep(limit) => {
                inner.cancel();
                if tokio::time::timeout(Duration::from_secs(10), &mut job).await.is_err() { job.abort(); }
                Err(anyhow::anyhow!("timed out after {}s", limit.as_secs()))
            }
        };
        let mut out = r.unwrap_or_else(|e| ToolOutput::text(format!("Error: {e:#}")).error(true));
        out.text = redact(&out.text);
        let is_diff = !out.diff.is_empty();
        let whole = if is_diff { redact(&out.diff) } else { out.text.clone() };
        // A change is what people look at; of other results a part will do.
        let (lines, bytes) = if is_diff { (400, 32_000) } else { (60, 6000) };
        let preview: String = whole.lines().take(lines).collect::<Vec<_>>().join("\n");
        let preview = text::truncate_middle(&preview, bytes).0;
        let mut max = self.config.agent.max_result_bytes;
        let (task, calls) = {
            let l = s.live();
            (l.task.clone(), l.calls)
        };
        if let Ok(room) = context::room(self, Some(s), s.settings.model.as_deref(), &task) {
            max = max.min(room.result(calls));
        }
        let (page, all) = (out.page.take(), out.text.len() <= max);
        if !all {
            let file = self.paths.artifacts().join(format!("{exec_id}.txt"));
            std::fs::write(&file, &out.text).with_context(|| format!("saving {}", file.display()))?;
            let short = match &page {
                Some(p) => p.fit(&out.text, max),
                None => text::truncate_middle(&out.text, max).0 + "\n",
            };
            out.text = format!(
                "{short}[Full output, {} bytes: {}. Use read or grep on that file.]",
                out.text.len(),
                file.display()
            );
        }
        if let Some(p) = page {
            let (shown, note) = p.note(&out.text, all);
            if !note.is_empty() {
                out.text.push_str(if out.text.ends_with('\n') { "" } else { "\n" });
                out.text.push_str(&note);
            }
            if shown.1 < p.lines.1 {
                out.brief = format!("lines {}-{} of {}", shown.0, shown.1, p.total);
            }
            let mut live = s.live();
            let seen = p.seen(live.seen.get(&p.path), shown);
            live.seen.insert(p.path, seen);
        }
        let ms = t.elapsed().as_millis() as u64;
        ui.event(AgentEvent::ToolFinished {
            call_id: call.id.clone(),
            tool: tool.name.clone(),
            ok: !out.is_error,
            preview,
            lines: whole.lines().count(),
            brief: redact(&out.brief),
            diff: is_diff,
            duration_ms: ms,
        });
        self.db.exec(
            "UPDATE tool_executions SET status=?2, duration_ms=?3, finished_at=?4 WHERE id=?1",
            params![exec_id, if out.is_error { "error" } else { "ok" }, ms as i64, now()],
        )?;
        tracing::info!(session = %s.id, tool = %tool.name, ok = !out.is_error, ms, "{summary}");
        Ok(out)
    }

    /// Run a call and prepare its result for the model.
    #[allow(clippy::too_many_arguments)]
    async fn invoke(
        self: &Arc<Self>,
        s: &Arc<Session>,
        call: &ToolCall,
        tool: &Tool,
        exec_id: &str,
        summary: &str,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
        spec: Option<ExecSpec>,
    ) -> Result<ToolOutput> {
        let mut out = self.perform(s, call, tool, exec_id, summary, ui, cancel, spec).await?;
        if out.untrusted {
            out.text = prompt::untrusted(&tool.name, &out.text);
        }
        let event = if out.is_error { "PostToolUseFailure" } else { "PostToolUse" };
        let a = tool.assessment(&call.arguments, &self.ctx(s, ui, cancel, call));
        let mut input = crate::hooks::tool_input(call);
        input[if out.is_error { "error" } else { "tool_response" }] = json!(out.text);
        let o = self.hooks(s, event, &tool.name, Some(&a), input, ui, cancel).await;
        for t in o.block.iter().chain(&o.context) {
            out.text.push('\n');
            out.text.push_str(&prompt::untrusted("hook", &redact(t)));
        }
        Ok(out)
    }

    /// Run a command line that the operator typed. They have decided by typing
    /// it, so nothing is asked; what the policy forbids stays forbidden.
    pub async fn operator_shell(
        self: &Arc<Self>,
        s: &Arc<Session>,
        command: &str,
        user: &str,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput> {
        let tool = self.registry.get("shell", &s.workspace).context("there is no shell tool")?;
        let call = ToolCall {
            id: new_id("call"),
            name: tool.name.clone(),
            arguments: json!({"command": command, "timeout_secs": self.config.execution.max_timeout_secs}),
            invalid: None,
        };
        let ui: Arc<dyn Ui> = Arc::new(crate::ui::QuietUi);
        let ctx = self.ctx(s, &ui, cancel, &call);
        let a = tool.assessment(&call.arguments, &ctx);
        let summary = redact(&a.summary);
        let mut decision = self.policy.decide(&tool.name, &a, s.permission(), &s.workspace);
        if !matches!(decision, Decision::Deny { .. }) {
            let hook =
                self.hooks(s, "PreToolUse", &tool.name, Some(&a), crate::hooks::tool_input(&call), &ui, cancel).await;
            decision = self.policy.conclude(decision, hook.verdict, a.risk);
        }
        let detail = json!({"summary": summary, "risk": a.risk, "session": s.id});
        let actor = format!("user:{user}");
        if let Decision::Deny { reason } = decision {
            self.db.audit(&actor, "shell.denied", &tool.name, &detail)?;
            anyhow::bail!("not run: {reason}");
        }
        let id = new_id("exe");
        self.db.exec(
            "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,mutates,args,status,summary,started_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'started',?8,?9)",
            params![
                id, s.id, call.id, tool.name, a.risk.to_string(), a.mutates,
                healix_core::redact::redact_json(&call.arguments).to_string(), summary, now()
            ],
        )?;
        self.db.audit(&actor, "shell.start", &tool.name, &detail)?;
        self.perform(s, &call, &tool, &id, &summary, &ui, cancel, None).await
    }

    pub async fn shutdown(&self) {
        self.beside.shutdown().await;
        self.procs.stop_all().await;
        self.mcp.shutdown().await;
    }
}

/// Keep what a command may remove or replace, if it is still as it was when
/// that was allowed.
async fn keep_files(c: &ToolCtx, files: BTreeMap<PathBuf, bool>) -> Result<Vec<(i64, PathBuf)>> {
    let c2 = c.clone();
    let made = c.session.live().made.clone();
    with_deadline(FS_LIMIT, &c.cancel, move || {
        let mut out = vec![];
        for (p, writes) in files {
            let kept = match made.now(&p) {
                Now::Absent if !writes => continue,
                Now::Absent | Now::Ours => crate::undo::keep_going(&c2, &p),
                Now::Other => Err(anyhow::anyhow!("{} was changed meanwhile", p.display())),
            };
            match kept {
                Ok(id) => out.push((id, p)),
                Err(e) => {
                    out.iter().for_each(|(id, _)| crate::undo::forget(&c2, *id));
                    return Err(e);
                }
            }
        }
        Ok(out)
    })
    .await?
}

async fn look_before(c: &ToolCtx) -> Option<Before> {
    if !healix_platform::file::MARKS {
        return None;
    }
    let (ws, made) = (c.session.workspace.clone(), c.session.live().made.clone());
    with_deadline(LOOK, &c.cancel, move || Before::new(&ws, &made)).await.ok()
}

/// Whatever became of the command. If the disk does not answer, nothing counts
/// as made by the session.
async fn look_after(c: &ToolCtx, before: Option<Before>, kept: Vec<(i64, PathBuf)>) {
    let on = CancellationToken::new();
    if !kept.is_empty() {
        let c2 = c.clone();
        let work = move || {
            for (id, p) in kept {
                if let Err(e) = crate::undo::settle(&c2, id, &p) {
                    tracing::warn!("what a command left is not recorded: {e:#}");
                }
            }
        };
        if let Err(e) = with_deadline(FS_LIMIT, &on, work).await {
            tracing::warn!("what a command left is not recorded: {e:#}");
        }
    }
    if healix_platform::file::MARKS {
        let made = match before {
            Some(b) => with_deadline(LOOK, &on, move || b.after()).await.unwrap_or_default(),
            None => return,
        };
        c.session.live().made = made;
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

fn redact_calls(calls: &[ToolCall]) -> Vec<ToolCall> {
    calls.iter().map(|c| ToolCall { arguments: healix_core::redact::redact_json(&c.arguments), ..c.clone() }).collect()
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
