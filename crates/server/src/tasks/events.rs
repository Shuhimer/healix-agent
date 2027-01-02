//! Translate runtime events and requests into the session event stream.
use crate::server::{Activity, Question, Reply, Server, lock};
use async_trait::async_trait;
use healix_agent::{AgentEvent, Approval, ApprovalRequest, PlanAnswer, Ui};
use healix_core::{new_id, text};
use healix_providers::Image;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Output of one tool call kept as events.
const MAX_LIVE_OUTPUT: usize = 64 * 1024;

/// Observable kind of work, derived from the tool and never from the model's
/// reasoning.
fn activity_of(tool: &str, summary: &str) -> &'static str {
    match tool {
        "read" | "grep" | "glob" | "list_directory" | "file_info" | "diff" => "reading",
        "write" | "edit" | "move" | "copy" | "delete" | "mkdir" => "editing",
        "task_create" | "task_update" | "task_list" | "task_get" => "planning",
        "exec" | "shell" | "terminal" => {
            let s = summary.to_lowercase();
            if s.split(|c: char| !c.is_alphanumeric())
                .any(|w| matches!(w, "test" | "tests" | "pytest" | "jest" | "ctest" | "nextest"))
            {
                "testing"
            } else {
                "executing"
            }
        }
        "ask_user" | "plan_propose" | "approval_propose" => "waiting_for_input",
        t if t.starts_with("process_") => "executing",
        t if t.starts_with("monitor_") => "monitoring",
        t if t.starts_with("incident_") || t == "remediate" => "investigating",
        t if t.starts_with("report_") => "reporting",
        t if t.starts_with("agent_") || t.starts_with("session_") => "delegating",
        _ => "waiting_for_tool",
    }
}

#[derive(Default)]
struct Preview {
    public: healix_core::redact::Preview,
    started: bool,
    pending: String,
    generation: u64,
}

impl Preview {
    // Serialize publication with reset and completion so a timer cannot
    // resurrect a fragment of an old answer.
    fn send(&mut self, server: &Server, session: &str, task: &str) {
        self.generation = self.generation.wrapping_add(1);
        if !self.pending.is_empty() {
            // Redact across timer and size boundaries. A flush can occur on
            // an unrelated event, so only a final answer or reset starts over.
            let safe = self.public.push(&self.pending);
            self.pending.clear();
            if !safe.is_empty() {
                server.hub.preview(session, task, safe);
            }
        }
    }
}

/// Turns what the runtime reports into stored events.
pub(super) struct HubUi {
    server: std::sync::Weak<Server>,
    session: String,
    task: String,
    task_attempt: i64,
    text: Arc<Mutex<Preview>>,
    output: Mutex<HashMap<String, usize>>,
    attempts: Mutex<HashMap<String, Option<String>>>,
    tools: Mutex<Vec<(String, &'static str, String)>>,
    files: Mutex<HashSet<String>>,
    waiting: std::sync::atomic::AtomicBool,
}

impl HubUi {
    pub(super) fn new(s: &Server, session: &str, task: &str, task_attempt: i64) -> Self {
        Self {
            server: s.me.clone(),
            session: session.into(),
            task: task.into(),
            task_attempt,
            text: Default::default(),
            output: Default::default(),
            attempts: Default::default(),
            tools: Default::default(),
            files: Default::default(),
            waiting: Default::default(),
        }
    }
    fn emit(&self, s: &Server, kind: &str, payload: Value) {
        s.hub.emit(&self.session, Some(&self.task), kind, payload);
    }
    /// Finishing one call does not mean that its siblings have finished.
    fn tool_progress(&self, s: &Server, call: &str, start: Option<(&'static str, &str)>, mut payload: Value) -> Value {
        let mut tools = lock(&self.tools);
        if let Some((activity, tool)) = start {
            tools.push((call.into(), activity, tool.into()));
        } else if let Some(index) = tools.iter().position(|t| t.0 == call) {
            tools.remove(index);
        }
        let mut activity = lock(&s.activity);
        let a = activity.entry(self.session.clone()).or_default();
        let (phase, tool) = tools.last().map_or(("waiting_for_model", ""), |t| (t.1, t.2.as_str()));
        a.activity = phase.into();
        a.tool = tool.into();
        a.tools_running = tools.len();
        payload["activity"] = json!(phase);
        payload["active_tool"] = json!(tool);
        payload["tools_running"] = json!(tools.len());
        payload["changed_files"] = json!(a.changed_files);
        payload
    }
    pub(super) fn flush(&self) {
        if let Some(s) = self.server.upgrade() {
            let mut b = lock(&self.text);
            b.send(&s, &self.session, &self.task);
            b.started = false;
        }
    }

    fn piece(&self, server: &Server, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let mut b = lock(&self.text);
        let schedule = b.pending.is_empty();
        b.pending.push_str(delta);
        if !b.started || b.pending.len() >= 4000 {
            b.started = true;
            b.send(server, &self.session, &self.task);
        } else if schedule {
            let generation = b.generation;
            let pending = Arc::downgrade(&self.text);
            let (weak, session, task) = (self.server.clone(), self.session.clone(), self.task.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(30)).await;
                if let (Some(s), Some(p)) = (weak.upgrade(), pending.upgrade()) {
                    let mut b = lock(&p);
                    if b.generation == generation {
                        b.send(&s, &session, &task);
                    }
                }
            });
        }
    }
    fn wait(&self, s: &Server, state: &str) {
        self.waiting.store(state != "running", Ordering::Relaxed);
        let r = s.mark(&self.task, state, "").and_then(|()| s.set_state(&self.session, state));
        if let Err(e) = r {
            tracing::error!("state change: {e:#}");
        }
    }
}

#[async_trait]
impl Ui for HubUi {
    fn command(
        &self,
        call: &str,
        tool: &str,
        summary: &str,
        pid: u32,
        cancel: tokio_util::sync::CancellationToken,
        handoff: Option<healix_agent::ui::Handoff>,
    ) -> Option<std::sync::Arc<dyn healix_agent::ui::CommandWatch>> {
        let attempt = new_id("cmd");
        // Never correlate a final result by an ambiguous provider ID.
        lock(&self.attempts).entry(call.to_owned()).and_modify(|a| *a = None).or_insert(Some(attempt.clone()));
        crate::commands::CommandUi {
            attempt,
            server: self.server.clone(),
            session: self.session.clone(),
            task: self.task.clone(),
            operator: false,
            task_attempt: self.task_attempt,
        }
        .command(call, tool, summary, pid, cancel, handoff)
    }
    fn somebody(&self) -> bool {
        self.server.upgrade().is_some_and(|s| s.can_be_typed_in(&self.session))
    }
    fn child_preview(&self, id: &str, run: &str) {
        if let Some(s) = self.server.upgrade()
            && let Some((token, payload)) = s.rt.subagents.preview(&self.session, id, run)
        {
            s.hub.detail_preview(&self.session, &self.task, &token, "agent.output", &payload);
        }
    }
    fn public_summary(&self, text: String) {
        if let Some(s) = self.server.upgrade() {
            s.hub.tell(&self.session, Some(&self.task), "thinking.summary", json!({"text":text}));
        }
    }
    fn additions(&self) -> Vec<(String, String)> {
        let Some(s) = self.server.upgrade() else { return vec![] };
        let rows = s.rt.db.rows(
            "SELECT id, prompt FROM agent_tasks WHERE session_id=?1 AND state='queued' AND started=0
             AND json_extract(overrides,'$.join')=1 ORDER BY created_at, id",
            [&self.session],
        );
        let text = |r: &Value, k: &str| r[k].as_str().unwrap_or("").to_string();
        match rows {
            Ok(v) => v.iter().map(|r| (text(r, "id"), text(r, "prompt"))).collect(),
            Err(e) => {
                tracing::error!("reading additions: {e:#}");
                vec![]
            }
        }
    }
    fn pictures(&self, task: &str) -> Vec<Image> {
        let t = self.server.upgrade().and_then(|s| s.task_row(task).ok()).unwrap_or_default();
        serde_json::from_value(t["overrides"]["images"].clone()).unwrap_or_default()
    }
    fn settle(&self, id: &str, refused: Option<&str>) -> bool {
        let Some(s) = self.server.upgrade() else { return false };
        let r = s.task_row(id).and_then(|t| match refused {
            Some(why) if t["state"] == "queued" => s.mark(id, "failed", why).map(|()| true),
            Some(_) => Ok(false),
            None => {
                let text = |k: &str| t[k].as_str().unwrap_or("");
                s.revoke_auto(&self.session);
                s.enter(&self.session, id, text("prompt"), text("origin"), Some(&self.task))
            }
        });
        r.unwrap_or_else(|e| {
            tracing::error!("taking in an addition: {e:#}");
            false
        })
    }
    fn event(&self, e: AgentEvent) {
        let Some(s) = self.server.upgrade() else { return };
        if let AgentEvent::Text { delta } = &e {
            self.piece(&s, delta);
            return;
        }
        if !matches!(e, AgentEvent::Agent { .. } | AgentEvent::FileChanged { .. }) {
            self.flush();
        }
        let progress =
            matches!(e, AgentEvent::ToolStarted { .. } | AgentEvent::ToolFinished { .. } | AgentEvent::Message { .. });
        if progress && self.waiting.load(Ordering::Relaxed) {
            self.wait(&s, "running");
        }
        match e {
            AgentEvent::Text { .. } => {}
            AgentEvent::Message { text } => {
                lock(&self.text).public = Default::default();
                s.hub.drop_deltas(&self.session);
                if !text.is_empty() {
                    self.emit(&s, "message.assistant", json!({"text": text}));
                }
            }
            AgentEvent::ThinkingStarted => {
                lock(&s.activity).entry(self.session.clone()).or_default().activity = "thinking".into();
                s.hub.tell(&self.session, Some(&self.task), "thinking.started", json!({}));
            }
            AgentEvent::ThinkingCompleted { elapsed_ms } => {
                let mut payload = json!({});
                if let Some(ms) = elapsed_ms {
                    payload["elapsed_ms"] = json!(ms);
                    lock(&s.activity).entry(self.session.clone()).or_default().activity = "waiting_for_model".into();
                }
                s.hub.tell(&self.session, Some(&self.task), "thinking.completed", payload);
            }
            AgentEvent::Responding => {
                lock(&s.activity).entry(self.session.clone()).or_default().activity = "responding".into();
            }
            AgentEvent::ProviderRetry { attempt, max, delay_ms } => {
                let mut p = json!({"code":"provider_retry","attempt":attempt,"max":max,"delay_ms":delay_ms});
                p["message"] = json!(healix_core::Lang::En.provider_retry(&p));
                self.emit(&s, "notice", p);
            }
            AgentEvent::TextReset => {
                lock(&s.activity).entry(self.session.clone()).or_default().activity = "waiting_for_model".into();
                lock(&self.text).public = Default::default();
                s.hub.drop_deltas(&self.session);
                self.emit(&s, "message.reset", json!({}));
            }
            AgentEvent::ToolStarted { call_id, tool, summary, risk } => {
                let activity = activity_of(&tool, &summary);
                let payload = json!({"call_id": call_id, "tool": tool, "summary": summary, "risk": risk});
                self.emit(&s, "tool.started", self.tool_progress(&s, &call_id, Some((activity, &tool)), payload));
            }
            AgentEvent::ToolOutput { call_id, chunk, stderr } => {
                let room = {
                    let mut m = lock(&self.output);
                    let used = m.entry(call_id.clone()).or_default();
                    let room = MAX_LIVE_OUTPUT.saturating_sub(*used);
                    *used += chunk.len();
                    room
                };
                if room > 0 {
                    let chunk = &chunk[..text::floor_boundary(&chunk, room)];
                    self.emit(&s, "tool.output", json!({"call_id": call_id, "chunk": chunk, "stderr":stderr}));
                }
            }
            AgentEvent::ToolFinished { call_id, tool, ok, preview, lines, brief, diff, duration_ms } => {
                lock(&self.output).remove(&call_id);
                // This snapshot comes from the capture, independent of gaps
                // and limits in the live prefix. Keep it on completion too
                // for replay and clients that skip transient events.
                let program = matches!(tool.as_str(), "shell" | "exec");
                let preview = if program { text::progress(&preview) } else { preview };
                if program && let Some((_, body)) = preview.split_once('\n') {
                    self.emit(&s, "tool.output", json!({"call_id":call_id,"chunk":body,"replace":true}));
                }
                let kind = if ok { "tool.completed" } else { "tool.failed" };
                let mut payload = json!({"call_id": call_id, "tool": tool, "ok": ok, "preview": preview,
                    "lines": lines, "brief": brief, "diff": diff, "duration_ms": duration_ms, "program_output":program});
                if let Some(Some(attempt)) = lock(&self.attempts).remove(&call_id) {
                    payload["attempt_id"] = json!(attempt);
                }
                self.emit(&s, kind, self.tool_progress(&s, &call_id, None, payload));
            }
            AgentEvent::ApprovalPending { id, .. } => {
                if let Ok(a) = s.approval(&id) {
                    s.agent_approval(&a, true, Some(&self.task));
                    self.emit(&s, "approval.requested", a.clone());
                    // The same call again is no other request.
                    if a["context"]["known"] != true {
                        s.approval_waiting(&a);
                        let message = format!("approval needed: {}", a["context"]["summary"].as_str().unwrap_or(""));
                        let input = json!({"message": message, "approval_id": id, "tool_name": a["tool"],
                            "risk": a["risk"], "reason": a["reason"]});
                        s.tell_hooks(&self.session, "Notification", "permission_prompt", input);
                    }
                }
                self.wait(&s, "waiting_for_approval");
            }
            AgentEvent::Proposed { waits, news, .. } => {
                let l = s.approval_list(&self.session).unwrap_or_default();
                if l.is_null() {
                    return;
                }
                self.emit(&s, "grants.proposed", l.clone());
                let new: Vec<&Value> = l["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|i| i["n"].as_u64().is_some_and(|n| news.contains(&n)))
                    .collect();
                if let Some(first) = new.first() {
                    let what: Vec<Value> = new
                        .iter()
                        .map(|i| json!({"summary": i["summary"], "risk": i["risk"], "reason": i["why"]}))
                        .collect();
                    let more = if new.len() > 1 { format!(" (+{})", new.len() - 1) } else { String::new() };
                    let message = format!("approval in advance: {}{more}", first["summary"].as_str().unwrap_or(""));
                    let input = json!({"message": message, "list_id": l["id"], "operations": what});
                    s.tell_hooks(&self.session, "Notification", "permission_prompt", input);
                }
                if waits {
                    self.wait(&s, "waiting_for_approval");
                } else {
                    s.list_waiting(&self.session, &l, &new);
                }
            }
            AgentEvent::Granted { grant, summary, source } => {
                self.emit(&s, "grant.used", json!({"grant": grant, "summary": summary, "source": source}));
            }
            AgentEvent::ApprovalWithdrawn { id } => {
                if let Ok(a) = s.approval(&id) {
                    s.agent_approval(&a, false, Some(&self.task));
                    self.emit(&s, "approval.resolved", a);
                }
                self.wait(&s, "running");
            }
            AgentEvent::Usage { model, input, output, step, context_tokens, context_window } => {
                {
                    let mut a = lock(&s.activity);
                    let a = a.entry(self.session.clone()).or_default();
                    *a = Activity {
                        context_tokens: Some(context_tokens),
                        context_cached: step.cached,
                        context_window: Some(context_window),
                        model: model.clone(),
                        ..a.clone()
                    };
                }
                self.emit(&s, "usage", json!({"model": model, "input": input, "output": output, "step": step, "context_tokens": context_tokens, "context_window": context_window}));
            }
            AgentEvent::Compacted { before, after } => {
                self.emit(&s, "context.compacted", json!({"before": before, "after": after}))
            }
            AgentEvent::HooksUnused { state, events, guard } => {
                let message = format!("hooks of this project do not run ({state}): {events}");
                let p = json!({"code": "hooks", "message": message, "state": state, "events": events, "guard": guard});
                self.emit(&s, "notice", p);
            }
            AgentEvent::Notice { message } => self.emit(&s, "notice", json!({"message": message})),
            AgentEvent::Attached { path, note, code, detail } => {
                self.emit(&s, "file.attached", json!({"path": path, "note": note, "code": code, "detail": detail}));
            }
            AgentEvent::FileChanged { path } => {
                {
                    let mut files = lock(&self.files);
                    if files.len() < 1000 && files.insert(path.clone()) {
                        lock(&s.activity).entry(self.session.clone()).or_default().changed_files = Some(files.len());
                    }
                }
                s.file_changed(&self.session, &path);
            }
            AgentEvent::StepsChanged => s.tell_steps(&self.session, Some(&self.task)),
            AgentEvent::Agent { status } => self.emit(&s, "agent.updated", json!(status)),
        }
    }

    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        // Decided by any authorized client through the database.
        Approval::Unavailable
    }

    async fn ask(&self, question: &str, options: &[String]) -> Option<String> {
        let s = self.server.upgrade()?;
        let (answer, rx) = tokio::sync::oneshot::channel();
        let q = Question {
            id: new_id("qst"),
            question: question.into(),
            options: options.to_vec(),
            reply: Reply::Text(answer),
        };
        let payload = json!({"id": q.id, "question": question, "options": options});
        lock(&s.questions).insert(self.session.clone(), q);
        self.flush();
        self.emit(&s, "input.requested", payload);
        self.wait(&s, "waiting_for_input");
        s.tell_hooks(&self.session, "Notification", "agent_needs_input", json!({"message": question}));
        let away = s.step_aside(&self.task);
        drop(s);
        let answer = rx.await.ok().flatten();
        away.back().await;
        answer
    }

    async fn propose(&self, plan: &str) -> PlanAnswer {
        let Some(s) = self.server.upgrade() else { return PlanAnswer::Unavailable };
        self.flush();
        let shown = |s: &Server| {
            self.wait(s, "waiting_for_input");
            let input = json!({"message": "a plan waits for an answer"});
            s.tell_hooks(&self.session, "Notification", "agent_needs_input", input);
        };
        s.propose(&self.session, &self.task, plan, shown).await.unwrap_or_else(|e| {
            tracing::error!("showing a plan: {e:#}");
            PlanAnswer::Unavailable
        })
    }
}

/// Session, question and options of an open question.
impl Question {
    pub(crate) fn json(&self) -> Value {
        let mut v = json!({"id": self.id, "question": self.question, "options": self.options});
        if let Reply::Plan(p) = &self.reply {
            v["plan"] = p.json();
        }
        v
    }
}
