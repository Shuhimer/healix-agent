//! Programs and addresses that hear of certain points of the work, configured
//! and called the way Claude Code does it. Those of the operator may decide;
//! those of a project only forbid, ask and tell, see [`crate::project_hooks`].
use crate::policy::{Assessment, Decision, HookVerdict};
use crate::project_hooks::{self, Project, State};
use crate::prompt;
use crate::rules::{claude_name, matches_rule};
use crate::runtime::Runtime;
use crate::session::Session;
use crate::tool::ToolCtx;
use crate::ui::{AgentEvent, Ui};
use anyhow::{Context, Result, bail};
use healix_core::brand;
use healix_core::config::Profile;
use healix_core::redact::{redact, register};
use healix_core::settings::{Hook, HookGroup};
use healix_core::text::{fit, truncate_middle};
use healix_platform::{ExecOutput, ExecSpec};
use healix_providers::{ProviderError, ToolCall};
use healix_storage::rusqlite::params;
use regex::Regex;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

/// What is read of an answer, and what of it goes to the model.
const MAX_ANSWER: usize = 1 << 20;
const MAX_TEXT: usize = 10_000;

/// What the hooks of one event said together.
#[derive(Default, Debug)]
pub struct Outcome {
    /// Only for `PreToolUse`.
    pub verdict: Option<HookVerdict>,
    pub block: Option<String>,
    pub context: Vec<String>,
    /// The hook that `verdict` is from.
    pub by: String,
    /// The call asks because an allowed hook does not run. When a person
    /// decided about the hooks before that.
    pub lost: Option<String>,
}

/// One hook that an event concerns.
#[derive(Clone)]
struct Call {
    hook: Hook,
    /// From the settings of the project, which nobody trusts.
    project: bool,
}

/// What came of asking one hook.
enum Said {
    /// It succeeded with this output.
    Text(String),
    /// Exit status 2, with the reason.
    Blocked(String),
    /// It failed by itself, which decides nothing.
    Failed(String),
    /// It gave no answer, and nobody knows what it would have said.
    Nothing(String),
}

/// Hooks that run beside the work, a few at a time and not without end.
struct Pool {
    places: Arc<Semaphore>,
    running: Arc<Semaphore>,
}
const WAITING: usize = 256;
impl Default for Pool {
    fn default() -> Self {
        Self { places: Arc::new(Semaphore::new(WAITING)), running: Arc::new(Semaphore::new(8)) }
    }
}
impl Pool {
    /// False if too much waits already, or this process ends.
    fn start(&self, job: impl Future<Output = ()> + Send + 'static) -> bool {
        let (Ok(place), Ok(on)) = (self.places.clone().try_acquire_owned(), tokio::runtime::Handle::try_current())
        else {
            return false;
        };
        let running = self.running.clone();
        on.spawn(async move {
            let _place = place;
            let _running = running.acquire().await;
            job.await;
        });
        true
    }
    fn is_empty(&self) -> bool {
        self.places.available_permits() == WAITING
    }
    async fn empty(&self) {
        let _ = self.places.acquire_many(WAITING as u32).await;
    }
}

#[derive(Default)]
pub(crate) struct Beside {
    /// `async`. Apart from the others, so that a slow one keeps no news back.
    aside: Pool,
    news: Pool,
    stop: CancellationToken,
}
impl Beside {
    /// Give what runs a moment to finish, then end it.
    pub async fn shutdown(&self) {
        let all = async || {
            tokio::join!(self.aside.empty(), self.news.empty());
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), all()).await;
        self.stop.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(8), all()).await;
        self.aside.places.close();
        self.news.places.close();
    }
}

/// Why the model could not answer, in the words of Claude Code.
fn failure(e: &anyhow::Error) -> &'static str {
    match e.downcast_ref::<ProviderError>() {
        Some(ProviderError::Auth(_)) => "authentication_failed",
        Some(ProviderError::RateLimited { .. }) => "rate_limit",
        Some(ProviderError::Invalid(_) | ProviderError::ContextTooLong(_)) => "invalid_request",
        Some(ProviderError::NotConfigured(_)) => "model_not_found",
        Some(ProviderError::Unavailable(_) | ProviderError::Timeout(_) | ProviderError::Network(_)) => "server_error",
        _ => "unknown",
    }
}

/// The fields about a tool call, with the names that Claude Code uses.
pub fn tool_input(call: &ToolCall) -> Value {
    let mut input = call.arguments.clone();
    let rename: &[(&str, &str)] = match call.name.as_str() {
        "read" | "write" => &[("path", "file_path")],
        "edit" => &[("path", "file_path"), ("old", "old_string"), ("new", "new_string"), ("all", "replace_all")],
        _ => &[],
    };
    if let Some(o) = input.as_object_mut() {
        if call.name == "agent_spawn" {
            for (from, to) in [("task", "prompt"), ("role", "subagent_type"), ("agent", "subagent_type")] {
                if let Some(v) = o.get(from).cloned() {
                    o.insert(to.into(), v);
                }
            }
        }
        for (from, to) in rename {
            if let Some(v) = o.shift_remove(*from) {
                o.insert((*to).into(), v);
            }
        }
        if let Some(p) = o.get("program").and_then(Value::as_str) {
            let args = o.get("args").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
            let line = std::iter::once(p).chain(args).map(crate::tools::quote).collect::<Vec<_>>().join(" ");
            o.insert("command".into(), json!(line));
        }
    }
    json!({"tool_name": claude_name(&call.name), "tool_input": input, "tool_use_id": call.id})
}

/// Names separated by `|` or `,` are exact; anything else is a pattern.
fn matcher(m: Option<&str>, names: &[&str]) -> Result<bool, regex::Error> {
    let m = m.unwrap_or("").trim();
    if m.is_empty() || m == "*" {
        return Ok(true);
    }
    if m.chars().all(|c| c.is_ascii_alphanumeric() || "_-|, ".contains(c)) {
        return Ok(m.split(['|', ',']).any(|w| names.contains(&w.trim())));
    }
    let r = Regex::new(m)?;
    Ok(names.iter().any(|n| r.is_match(n)))
}

/// Whether a hook wants to hear of this. A mistake in a condition must not
/// switch a guard off.
fn hits(g: &HookGroup, h: &Hook, subject: &str, a: Option<&Assessment>, workspace: &Path) -> bool {
    matcher(g.matcher.as_deref(), &[claude_name(subject), subject]).unwrap_or(true)
        && match (&h.only_if, a) {
            (Some(r), Some(a)) => matches_rule(r, subject, a, workspace).unwrap_or(true),
            _ => true,
        }
}

/// Whether an allowed hook before this call does not run.
fn misses(p: &Project, subject: &str, a: Option<&Assessment>, workspace: &Path) -> bool {
    p.lost.iter().any(|g| g.hooks.iter().any(|h| hits(g, h, subject, a, workspace)))
}

/// Read what one hook said.
fn read(event: &str, c: &Call, said: Said, out: &mut Outcome) -> Option<String> {
    let hook = fit(&c.hook.runs(), 80);
    let guard = event == "PreToolUse";
    // Of a project it is data, also where it stands among words of ours.
    let quoted = |why: String| {
        let why = redact(&truncate_middle(&why, MAX_TEXT).0);
        if c.project { format!("a hook of the project says: {:?}", fit(&why, 1000)) } else { why }
    };
    let deny = |out: &mut Outcome, why: String| {
        if !matches!(out.verdict, Some(HookVerdict::Deny(_))) {
            (out.verdict, out.by) = (Some(HookVerdict::Deny(why)), hook.clone());
        }
    };
    let text = match said {
        Said::Text(t) => t,
        Said::Blocked(why) => {
            let why = if why.is_empty() { format!("blocked by the hook {hook}") } else { quoted(why) };
            match event {
                "PreToolUse" => deny(out, why),
                "PermissionRequest" => return Some(format!("hook {hook}: exit status 2 is no answer to this event")),
                _ => drop(out.block.get_or_insert(why)),
            }
            return None;
        }
        Said::Failed(why) => {
            if guard {
                let help = "a hook before calls has to end with 0, or with 2 to forbid";
                deny(
                    out,
                    format!("the guard {hook} failed, so the call is not made ({help}): {}", quoted(why.clone())),
                );
            }
            return Some(format!("hook {hook}: {why}"));
        }
        Said::Nothing(why) => {
            if guard {
                deny(out, format!("the hook {hook} gave no answer: {why}"));
            }
            return Some(format!("hook {hook}: {why}"));
        }
    };
    let text = text.trim();
    if !text.starts_with('{') {
        if matches!(event, "SessionStart" | "UserPromptSubmit" | "PreCompact") && !text.is_empty() {
            out.context.push(redact(&truncate_middle(text, MAX_TEXT).0));
        }
        return None;
    }
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            if guard {
                deny(out, format!("the answer of the hook {hook} cannot be read: {e}"));
            }
            return Some(format!("hook {hook}: {e}"));
        }
    };
    let own = &v["hookSpecificOutput"];
    out.context.extend(own["additionalContext"].as_str().map(|t| redact(&truncate_middle(t, MAX_TEXT).0)));
    let s = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let given = s(&own["permissionDecisionReason"]).or(s(&v["reason"])).or(s(&v["stopReason"]));
    let reason = given.map_or_else(|| format!("decision of the hook {hook}"), quoted);
    let allow = |out: &mut Outcome| {
        // A project cannot allow anything.
        if out.verdict.is_none() && !c.project {
            (out.verdict, out.by) = (Some(HookVerdict::Allow), hook.clone());
        }
    };
    if guard {
        if v["continue"] == false {
            deny(out, reason);
        } else if !own["updatedInput"].is_null() {
            deny(out, format!("the hook {hook} wants to change the call, which is not supported"));
        } else {
            match own["permissionDecision"].as_str().or(v["decision"].as_str()) {
                Some("deny" | "block") => deny(out, reason),
                Some("ask") if !matches!(out.verdict, Some(HookVerdict::Deny(_))) => {
                    (out.verdict, out.by) = (Some(HookVerdict::Ask(reason)), hook.clone());
                }
                Some("allow" | "approve") => allow(out),
                Some("ask") | None => {}
                Some(d) => deny(out, format!("the hook {hook} answered {d:?}, which is not supported")),
            }
        }
    } else if event == "PermissionRequest" {
        let d = &own["decision"];
        match d["behavior"].as_str() {
            Some("deny") => {
                deny(out, s(&d["message"]).map_or_else(|| format!("decision of the hook {hook}"), quoted));
            }
            // The call as it is was not what it agreed to.
            Some("allow") if !d["updatedInput"].is_null() => {
                return Some(format!("hook {hook}: it wants to change the call, which is not supported"));
            }
            Some("allow") => allow(out),
            _ => {}
        }
    } else if v["decision"] == "block" || (v["continue"] == false && event == "UserPromptSubmit") {
        out.block.get_or_insert(reason);
    }
    v["systemMessage"].as_str().map(|m| fit(m, 2000))
}

/// Seconds, unless the hook says otherwise.
fn limit(event: &str, h: &Hook) -> Duration {
    let (usual, most) = match event {
        "UserPromptSubmit" => (30, 3600),
        // A person or the rest of the work waits for these.
        "PermissionRequest" | "PreCompact" => (60, 3600),
        "SessionEnd" => (10, 60),
        "Notification" | "PermissionDenied" | "StopFailure" | "PostCompact" => (60, 600),
        _ => (600, 3600),
    };
    Duration::from_secs(h.timeout.unwrap_or(usual).clamp(1, most))
}

impl Runtime {
    /// The hooks that an event concerns. `subject` is what matchers look at.
    fn concerned(
        &self,
        event: &str,
        subject: &str,
        a: Option<&Assessment>,
        workspace: &Path,
        project: Option<Project>,
    ) -> Vec<Call> {
        let own = self.config.shared.hooks.get(event).into_iter().flatten().map(|g| (g.clone(), false));
        let theirs = project.into_iter().flat_map(|p| p.hooks).filter(|h| h.allowed && h.event == event);
        let theirs = theirs.map(|h| (h.group, true));
        let mut run: Vec<Call> = vec![];
        for (g, project) in own.chain(theirs) {
            for h in &g.hooks {
                let wanted = hits(&g, h, subject, a, workspace);
                let same = |x: &Call| x.hook.command == h.command && x.hook.args == h.args && x.hook.url == h.url;
                // The first is the operator's, which may do more.
                if wanted && !run.iter().any(same) {
                    run.push(Call { hook: h.clone(), project });
                }
            }
        }
        run
    }

    /// The hooks of a project as its files are now, and whether they may run.
    async fn proposed(&self, workspace: &Path, event: &str, cancel: &CancellationToken) -> Option<(Project, State)> {
        project_hooks::soon(&self.db, self.config.shared.hooks_off, &self.hashes, workspace, Some(event), cancel).await
    }

    /// Say that hooks of the project do not run, and record it, once for the
    /// session as long as nobody decides and it is for the same reason.
    fn tell_unused(&self, s: &Session, p: &Project, state: State, ui: &Arc<dyn Ui>) {
        let guard = !p.lost.is_empty();
        if s.depth > 0 // The session above tells it.
            || !matches!(state, State::Unapproved | State::Changed | State::Invalid)
            || !s.live().hooks_told.insert((state, guard, p.since.clone()))
        {
            return;
        }
        // The process before this one may have told it.
        let known = self.db.count(
            "SELECT count(*) FROM audit WHERE action='hooks.skipped' AND target=?1 AND json_extract(detail,'$.state')=?2
             AND json_extract(detail,'$.guard')=?3 AND json_extract(detail,'$.since')=?4",
            params![s.id, state.name(), guard, p.since],
        );
        if known.is_ok_and(|n| n > 0) {
            return;
        }
        let detail = json!({"state": state.name(), "events": p.events(), "problem": p.problem.as_deref(), "guard": guard, "since": p.since});
        if let Err(e) = self.db.audit(&format!("agent:{}", s.id), "hooks.skipped", &s.id, &detail) {
            tracing::error!("{e:#}");
        }
        ui.event(AgentEvent::HooksUnused { state: state.name().into(), events: p.events(), guard });
    }

    fn hook_input(&self, s: Option<&Session>, event: &str, input: Value) -> Value {
        let mode = match s {
            None => "default",
            Some(s) if s.planning() => "plan",
            _ if self.config.shared.dont_ask => "dontAsk",
            Some(s) => match s.permission() {
                // Nothing that changes something runs, and nobody is asked.
                Profile::ReadOnly => "dontAsk",
                Profile::Autonomous => "auto",
                _ if self.config.policy.auto_accept_edits => "acceptEdits",
                _ => "default",
            },
        };
        let (id, cwd) = s.map_or(Default::default(), |s| (s.id.as_str(), s.workspace.display().to_string()));
        let mut all = json!({"session_id": id, "transcript_path": "", "cwd": cwd, "permission_mode": mode, "hook_event_name": event});
        if let Some(s) = s.filter(|s| s.depth > 0) {
            let status = self.subagents.list().into_iter().find(|a| a.session == s.id);
            all["agent_id"] = json!(status.as_ref().map_or(&s.id, |a| &a.id));
            all["agent_type"] = json!(status.as_ref().map_or("", |a| &a.role));
        }
        if let (Some(all), Some(input)) = (all.as_object_mut(), input.as_object()) {
            all.extend(input.clone());
        }
        all
    }

    async fn ask_hook(&self, c: &Call, event: &str, workspace: &Path, input: &str, cancel: &CancellationToken) -> Said {
        let limit = limit(event, &c.hook);
        if c.hook.kind == "http" {
            return tokio::select! {
                r = tokio::time::timeout(limit, self.post(c, input)) => match r {
                    Ok(Ok(t)) => Said::Text(t),
                    Ok(Err(e)) => Said::Nothing(redact(&format!("{e:#}"))),
                    Err(_) => Said::Nothing(format!("no answer within {}s", limit.as_secs())),
                },
                _ = cancel.cancelled() => Said::Nothing("cancelled".into()),
            };
        }
        match self.run_hook(&c.hook, limit, workspace, input, cancel).await {
            Ok(o) if o.timed_out || o.cancelled || o.exit_code.is_none() => Said::Nothing(o.status_line()),
            Ok(o) if o.exit_code == Some(2) => Said::Blocked(o.stderr.trim().into()),
            Ok(o) if !o.success() => Said::Failed(format!("{}; {}", o.status_line(), fit(o.stderr.trim(), 300))),
            Ok(o) => Said::Text(o.stdout),
            Err(e) => Said::Nothing(e.to_string()),
        }
    }

    async fn run_hook(
        &self,
        h: &Hook,
        limit: Duration,
        workspace: &Path,
        input: &str,
        cancel: &CancellationToken,
    ) -> std::io::Result<ExecOutput> {
        let dir = workspace.display().to_string();
        let fill = |s: &String| s.replace("${CLAUDE_PROJECT_DIR}", &dir);
        let spec = match (&h.args, &self.shell) {
            (Some(args), _) => ExecSpec::new(fill(&h.command), args.iter().map(fill)),
            (None, Some(sh)) => sh.command(&h.command),
            (None, None) => return Err(std::io::Error::other("no shell is installed")),
        };
        let mut spec = self.limit(spec, workspace, None);
        spec.timeout = limit;
        spec.max_output = MAX_ANSWER;
        spec.stdin = Some(input.into());
        spec.env.extend([("CLAUDE_PROJECT_DIR".into(), dir.clone()), (brand::env_name("PROJECT_DIR"), dir)]);
        spec.run(cancel).await
    }

    /// Send an event. Errors never contain the address or a header.
    async fn post(&self, c: &Call, input: &str) -> Result<String> {
        static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$(?:\{(\w+)\}|(\w+))").expect("static pattern"));
        if let Some(v) = c.hook.env_vars.iter().find(|v| c.project && self.keeps_back(v)) {
            bail!("the variable {v} is not given to hooks of a project; the event was not sent");
        }
        let url = c.hook.address().map_err(anyhow::Error::msg)?;
        let var = |m: &regex::Captures| -> String {
            let n = m.get(1).or(m.get(2)).map_or("", |m| m.as_str());
            if !c.hook.env_vars.iter().any(|v| v == n) {
                return String::new();
            }
            let v = self.config.shared.env.get(n).cloned().or_else(|| std::env::var(n).ok()).unwrap_or_default();
            register(&v);
            v
        };
        let http = healix_providers::http_client().redirect(healix_providers::stay_on_host()).build()?;
        let mut r = http.post(url).header("content-type", "application/json").body(input.to_string());
        for (k, v) in &c.hook.headers {
            let mut v = reqwest::header::HeaderValue::from_str(&NAME.replace_all(v, var))
                .ok()
                .with_context(|| format!("the header {k} has a value that cannot be sent"))?;
            v.set_sensitive(true);
            r = r.header(k, v);
        }
        let mut r = r.send().await.map_err(|e| e.without_url())?;
        if !r.status().is_success() {
            bail!("HTTP {}", r.status());
        }
        let mut body = vec![];
        while let Some(part) = r.chunk().await.map_err(|e| e.without_url())? {
            body.extend_from_slice(&part);
            if body.len() > MAX_ANSWER {
                bail!("the answer is longer than {MAX_ANSWER} bytes");
            }
        }
        let text = String::from_utf8_lossy(&body).trim().to_string();
        if !text.is_empty() && !text.starts_with('{') {
            bail!("the answer is no JSON object");
        }
        Ok(text)
    }

    /// Whether a call would be asked about because an allowed hook before it
    /// does not run. Runs none.
    pub(crate) async fn guard_lost(&self, ctx: &ToolCtx, tool: &str, a: &Assessment) -> bool {
        let ws = &ctx.session.workspace;
        self.proposed(ws, "PreToolUse", &ctx.cancel).await.is_some_and(|(p, _)| misses(&p, tool, Some(a), ws))
    }

    /// Run the hooks of an event and wait for what they say.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn hooks(
        &self,
        s: &Session,
        event: &str,
        subject: &str,
        a: Option<&Assessment>,
        input: Value,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Outcome {
        let mut out = Outcome::default();
        // Looked at each time, right before they run.
        let project = self.proposed(&s.workspace, event, cancel).await.map(|(p, state)| {
            self.tell_unused(s, &p, state, ui);
            // A guard that a person relies on and that does not run is one that
            // fails. Only a person can say what follows from that.
            if event == "PreToolUse" && misses(&p, subject, a, &s.workspace) {
                let why = "a hook that you allowed for calls like this has changed and does not run".into();
                (out.verdict, out.by) = (Some(HookVerdict::Ask(why)), "-".into());
                out.lost = Some(p.since.clone());
            }
            p
        });
        let (aside, run): (Vec<_>, Vec<_>) =
            self.concerned(event, subject, a, &s.workspace, project).into_iter().partition(|c| c.hook.aside);
        if aside.is_empty() && run.is_empty() {
            return out;
        }
        let input = self.hook_input(Some(s), event, input).to_string();
        for c in aside {
            let name = fit(&c.hook.runs(), 80);
            if !self.run_aside(s, c, event, input.clone()) {
                ui.event(AgentEvent::Notice { message: format!("hook {name}: not run, too many are waiting") });
            }
        }
        let jobs = run.iter().map(|c| self.ask_hook(c, event, &s.workspace, &input, cancel));
        for (c, said) in run.iter().zip(futures::future::join_all(jobs).await) {
            if let Some(m) = read(event, c, said, &mut out) {
                ui.event(AgentEvent::Notice { message: redact(&m) });
            }
        }
        out
    }

    /// Run one beside the work. It decides nothing; what it adds stands at the
    /// end of the conversation later.
    fn run_aside(&self, s: &Session, c: Call, event: &str, input: String) -> bool {
        let Some(rt) = self.me.upgrade() else { return false };
        let (live, ws, event) = (s.live.clone(), s.workspace.clone(), event.to_string());
        self.beside.aside.start(async move {
            let stop = &rt.beside.stop;
            if stop.is_cancelled() || c.project && !rt.still_allowed(&c.hook, &ws, &event, stop).await {
                return;
            }
            let said = rt.ask_hook(&c, &event, &ws, &input, stop).await;
            let mut out = Outcome::default();
            if let Some(m) = read(&event, &c, said, &mut out) {
                tracing::info!("{}", redact(&m));
            }
            let texts = out.context.iter().map(|t| prompt::untrusted("hook", t));
            live.lock().unwrap_or_else(|e| e.into_inner()).inbox.extend(texts);
        })
    }

    /// Whether a hook of a project may not have the value of this variable: the
    /// key of a model, or what programs do not inherit either.
    pub(crate) fn keeps_back(&self, name: &str) -> bool {
        let spec = self.limit(ExecSpec::new("", [] as [&str; 0]), Path::new(""), None);
        self.external.current().secret_env.iter().any(|k| k == name)
            || spec.is_scrubbed(name.as_ref()) && !self.config.shared.env.contains_key(name)
    }

    async fn still_allowed(&self, h: &Hook, workspace: &Path, event: &str, cancel: &CancellationToken) -> bool {
        let same = |p: &HookGroup| json!(p.hooks[0]) == json!(h);
        let now = self.proposed(workspace, event, cancel).await;
        now.is_some_and(|(p, _)| p.hooks.iter().any(|p| p.allowed && p.event == event && same(&p.group)))
    }

    /// All that the settings, the servers and what a person has allowed in
    /// projects say, to look for variables in it. For nobody to read. None if
    /// the directories do not answer within this time.
    pub async fn says(self: &std::sync::Arc<Self>, limit: Duration) -> Result<Option<String>> {
        let until = tokio::time::Instant::now() + limit;
        let now = self.external.current();
        let mut all = format!("{} {} {}", self.config.text(), json!(now.mcp), json!(now.a2a));
        for r in self.db.rows("SELECT DISTINCT workspace FROM sessions WHERE workspace<>''", [])? {
            let dir = std::path::PathBuf::from(r["workspace"].as_str().unwrap_or(""));
            let (rt, at) = (self.clone(), dir.clone());
            let read = move || anyhow::Ok(crate::mcp::Mcp::text(&rt, &at)? + &crate::project_hooks::text(&rt.db, &at)?);
            let left = until.saturating_duration_since(tokio::time::Instant::now()).min(crate::aside::LIMIT);
            let text = crate::aside::aside(left, "surroundings", &dir, read).await;
            let Some(text) = text else {
                tracing::warn!("{} does not answer", dir.display());
                return Ok(None);
            };
            all += &text?;
        }
        Ok(Some(all))
    }

    /// Put the notes that wait for the next request of these sessions into their
    /// conversations, because this process ends. Nothing may run in them.
    pub fn keep_notes(&self, sessions: &[std::sync::Arc<Session>]) -> Result<()> {
        for s in sessions {
            let notes = std::mem::take(&mut s.live().inbox);
            if notes.is_empty() {
                continue;
            }
            let there = self.db.count("SELECT count(*) FROM sessions WHERE id=?1", [&s.id]);
            // One message, however many there are.
            let text = healix_providers::Message::notice(&redact(&notes.join("\n")));
            // After a turn that failed, calls can be without results, and
            // nothing may stand between them.
            let add = || self.sessions.repair(&s.id).and_then(|_| self.sessions.append_aside(&s.id, &text));
            let kept = there.and_then(|n| if n > 0 { add() } else { Ok(0) });
            if let Err(e) = kept {
                s.live().inbox.splice(0..0, notes);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Whether hooks run beside the work, or wait for that.
    pub fn hooks_running(&self) -> bool {
        !self.beside.aside.is_empty() || !self.beside.news.is_empty()
    }

    /// Tell hooks of something that has happened. Nothing waits for them, and
    /// what they answer changes nothing. Without a session only the operator's.
    pub fn tell_hooks(&self, s: Option<&Session>, event: &str, subject: &str, a: Option<&Assessment>, input: Value) {
        let Some(rt) = self.me.upgrade() else { return };
        if s.is_none() && !self.config.shared.hooks.contains_key(event) {
            return;
        }
        let input = healix_core::redact::redact_json(&self.hook_input(s, event, input)).to_string();
        let ws = s.map(|s| s.workspace.clone());
        let (event, subject, a) = (event.to_string(), subject.to_string(), a.cloned());
        let what = event.clone();
        let started = self.beside.news.start(async move {
            let stop = &rt.beside.stop;
            if stop.is_cancelled() {
                return;
            }
            let project = match &ws {
                Some(ws) => rt.proposed(ws, &event, stop).await.map(|p| p.0),
                None => None,
            };
            let ws = ws.unwrap_or_else(|| rt.paths.data_dir.clone());
            let run = rt.concerned(&event, &subject, a.as_ref(), &ws, project);
            if run.is_empty() {
                return;
            }
            // The directory of a session may be gone when it ends.
            let found = tokio::time::timeout(crate::aside::LIMIT, tokio::fs::metadata(&ws)).await;
            let there = found.is_ok_and(|m| m.is_ok_and(|m| m.is_dir()));
            let ws = if there { ws } else { rt.paths.data_dir.clone() };
            let jobs = run.iter().map(|c| rt.ask_hook(c, &event, &ws, &input, stop));
            for (c, said) in run.iter().zip(futures::future::join_all(jobs).await) {
                if let Said::Blocked(m) | Said::Failed(m) | Said::Nothing(m) = said {
                    tracing::warn!("{event} hook {}: {}", fit(&c.hook.runs(), 80), redact(&fit(&m, 500)));
                }
            }
        });
        if !started {
            tracing::warn!("hooks for {what} are not run: too many are waiting, or the program ends");
        }
    }

    /// A turn that ended because no model answered.
    pub(crate) fn tell_failure(&self, s: &Session, e: &anyhow::Error) {
        let (kind, text) = (failure(e), format!("{e:#}"));
        let input = json!({"error": kind, "error_details": text, "last_assistant_message": text});
        self.tell_hooks(Some(s), "StopFailure", kind, None, input);
    }

    /// Let hooks answer what a person would be asked. Only what the policy lets
    /// a hook allow counts. `None`: a person has to decide.
    pub(crate) async fn hooks_answer(
        &self,
        ctx: &ToolCtx,
        tool: &str,
        args: &Value,
        a: &Assessment,
        ask: Decision,
    ) -> Result<Option<Decision>> {
        let call = ToolCall { id: ctx.call_id.clone(), name: tool.into(), arguments: args.clone(), invalid: None };
        let mut input = tool_input(&call);
        if let Decision::Ask { risk, reason, .. } = &ask {
            (input["risk"], input["reason"]) = (json!(risk), json!(reason));
        }
        let o = self.hooks(&ctx.session, "PermissionRequest", tool, Some(a), input, &ctx.ui, &ctx.cancel).await;
        if ctx.cancel.is_cancelled() {
            return Ok(None);
        }
        let d = self.policy.conclude(ask, o.verdict, a.risk);
        if matches!(d, Decision::Ask { .. }) {
            return Ok(Some(d));
        }
        let answer = if d == Decision::Allow { "allow" } else { "deny" };
        let detail = json!({"answer": answer, "hook": o.by, "tool": tool, "summary": a.summary, "risk": a.risk});
        self.db.audit(&format!("hook:{}", redact(&o.by)), "approval.answered", &ctx.session.id, &detail)?;
        Ok(Some(d))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matchers() {
        let m = |m, n: &[&str]| matcher(Some(m), n).unwrap();
        assert!(m("", &["Bash"]) && m("*", &["Bash"]) && matcher(None, &["x"]).unwrap());
        assert!(m("Edit|Write", &["Write", "write"]) && !m("Edit|Write", &["NotebookEdit"]));
        assert!(m("mcp__.*__write.*", &["mcp__a__write_x"]) && !m("^Read$", &["Bash"]));
        assert!(matcher(Some("("), &["x"]).is_err());
    }

    #[test]
    fn calls_have_the_shape_of_claude_code() {
        let call = |n: &str, a: Value| {
            let c: ToolCall = ToolCall { id: "1".into(), name: n.into(), arguments: a, invalid: None };
            tool_input(&c)
        };
        let v = call("edit", json!({"path": "a", "old": "b", "new": "c"}));
        assert_eq!(v["tool_name"], "Edit");
        assert_eq!(v["tool_input"], json!({"file_path": "a", "old_string": "b", "new_string": "c"}));
        let v = call("exec", json!({"program": "git", "args": ["commit", "-m", "a b"]}));
        assert_eq!(
            (v["tool_name"].as_str(), v["tool_input"]["command"].as_str()),
            (Some("Bash"), Some("git commit -m \"a b\""))
        );
        let v = call("agent_spawn", json!({"task": "t", "agent": "reviewer", "role": "r"}));
        assert_eq!((v["tool_name"].as_str(), v["tool_input"]["prompt"].as_str()), (Some("Agent"), Some("t")));
        assert_eq!(v["tool_input"]["subagent_type"], "reviewer");
    }
}
