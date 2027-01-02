//! Foreground commands. The process tree and approval stay with the runtime.
//! Only a scoped cancellation token, metadata and masked output live here.
use crate::server::{Server, lock};
use async_trait::async_trait;
use healix_agent::ui::Handoff;
use healix_agent::{AgentEvent, Approval, ApprovalRequest, Ui, ui::CommandWatch};
use healix_core::{now, redact::redact, text};
use healix_platform::ExecOutput;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const TAIL: usize = 64 * 1024;
const PER_SESSION: usize = 1024 * 1024;
const PIECE: usize = 8192;

#[derive(Default)]
pub(crate) struct Commands(HashMap<String, Active>, VecDeque<(Value, String)>);

fn matches_attempt(ids: &Value, session: &str, p: &Value) -> bool {
    ids["session_id"] == session
        && ["host_id", "session_id", "task_id", "attempt_id", "call_id", "instance_id"].iter().all(|&k| ids[k] == p[k])
}

struct Active {
    ids: Value,
    start: Value,
    cancel: CancellationToken,
    handoff: Option<Handoff>,
    pipes: [text::Progress; 2],
    bytes: [usize; 2],
    partial: bool,
    last: Option<String>,
    previews: [Preview; 2],
    limit: usize,
}

#[derive(Default)]
struct Preview {
    sent: Option<Instant>,
    offset: Option<usize>,
    chunk: String,
    partial: bool,
}

impl Active {
    fn trim(&mut self, latest: usize) {
        let mut over = (self.pipes[0].text.len() + self.pipes[1].text.len() + 1).saturating_sub(self.limit);
        for i in [1 - latest, latest] {
            if over == 0 {
                break;
            }
            let s = &mut self.pipes[i].text;
            let cut = s.ceil_char_boundary(over.min(s.len()));
            if cut > 0 {
                self.partial = true;
                *s = s[cut..].to_owned();
                over = over.saturating_sub(cut);
            }
        }
    }

    fn take_preview(&mut self, i: usize) -> Value {
        let pending = &mut self.previews[i];
        let mut p = self.ids.clone();
        p["chunk"] = Value::String(std::mem::take(&mut pending.chunk));
        p["stderr"] = json!(i == 1);
        p["offset"] = json!(pending.offset.take());
        p["end"] = json!(self.bytes[i]);
        p["bytes"] = json!(self.bytes.iter().sum::<usize>());
        p["partial"] = json!(self.partial || std::mem::take(&mut pending.partial));
        pending.sent = Some(Instant::now());
        p
    }

    fn snapshot(&self) -> Value {
        let mut v = self.start.clone();
        v["cancellable"] = json!(!self.cancel.is_cancelled());
        v["partial"] = json!(self.partial);
        v["last_output_at"] = json!(self.last);
        v["bytes"] = json!(self.bytes.iter().sum::<usize>());
        let [out, err] = &self.pipes;
        let sep = if !out.text.is_empty() && !out.text.ends_with('\n') && !err.text.is_empty() { "\n" } else { "" };
        v["offsets"] = json!(self.bytes);
        v["stdout_chars"] = json!(out.text.encode_utf16().count());
        v["separator"] = json!(sep.len());
        v["tail"] = json!(format!("{}{sep}{}", out.text, err.text));
        v
    }
}

impl Commands {
    pub(crate) fn list(&self, session: &str) -> Value {
        let items: Vec<_> = self.0.values().filter(|a| a.ids["session_id"] == session).map(Active::snapshot).collect();
        json!({"items":items})
    }

    pub(crate) fn receipt(&self, session: &str, p: &Value) -> Option<String> {
        self.1.iter().find(|(ids, _)| matches_attempt(ids, session, p)).map(|(_, id)| id.clone())
    }

    pub(crate) fn candidate(&self, session: &str, p: &Value) -> Option<(String, Handoff)> {
        let a = self.0.get(p["attempt_id"].as_str()?)?;
        if a.cancel.is_cancelled() || !matches_attempt(&a.ids, session, p) {
            return None;
        }
        Some((a.start["tool"].as_str()?.into(), a.handoff.clone()?))
    }

    pub(crate) fn promote(&mut self, server: &Server, session: &str, p: &Value) -> Option<String> {
        if let Some(id) = self.receipt(session, p) {
            return Some(id);
        }
        let a = self.0.get(p["attempt_id"].as_str()?)?;
        if !matches_attempt(&a.ids, session, p) {
            return None;
        }
        let id = server.rt.procs.promote(
            &a.handoff.as_ref()?.foreground,
            a.start["summary"].as_str()?,
            session,
            server.rt.config.execution.max_background,
            &a.cancel,
        )?;
        self.1.push_back((a.ids.clone(), id.clone()));
        if self.1.len() > 96 {
            self.1.pop_front();
        }
        Some(id)
    }

    /// The lease is held until the cancellation request has been delivered.
    pub(crate) fn stop(&self, session: &str, p: &Value) -> bool {
        let Some(a) = p["attempt_id"].as_str().and_then(|id| self.0.get(id)) else { return false };
        if a.ids["session_id"] != session
            || a.cancel.is_cancelled()
            || a.handoff.as_ref().is_some_and(|t| t.foreground.id().is_some())
            || !["host_id", "session_id", "task_id", "attempt_id", "call_id"].iter().all(|&k| a.ids[k] == p[k])
        {
            return false;
        }
        a.cancel.cancel();
        true
    }
}

struct Watch {
    server: Weak<Server>,
    attempt: String,
    session: String,
    task: String,
    live: Arc<()>,
}

pub(crate) struct CommandUi {
    pub server: Weak<Server>,
    pub session: String,
    pub task: String,
    pub operator: bool,
    pub task_attempt: i64,
    pub attempt: String,
}

#[async_trait]
impl Ui for CommandUi {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Unavailable
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
    fn command(
        &self,
        call: &str,
        tool: &str,
        summary: &str,
        pid: u32,
        cancel: CancellationToken,
        handoff: Option<Handoff>,
    ) -> Option<Arc<dyn CommandWatch>> {
        let server = self.server.upgrade()?;
        let attempt = self.attempt.clone();
        let ids = json!({"host_id":server.server_id,"instance_id":server.instance_id,"session_id":self.session,"task_id":self.task,
            "attempt_id":attempt,"call_id":redact(&text::strip_ansi(call))});
        let mut start = ids.clone();
        start["tool"] = json!(tool);
        start["summary"] = json!(text::fit(&redact(&text::strip_ansi(summary)), 500));
        if !self.operator {
            start["task_attempt"] = json!(self.task_attempt);
            server.stamp_process(&mut start, pid);
        }
        start["operator"] = json!(self.operator);
        start["started_at"] = json!(now());
        start["cancellable"] = json!(true);
        start["movable"] = json!(handoff.is_some());
        start["bytes"] = json!(0);
        start["partial"] = json!(false);
        {
            let mut commands = lock(&server.commands);
            let count = commands.0.values().filter(|a| a.ids["session_id"] == self.session).count() + 1;
            let limit = TAIL.min(PER_SESSION / count);
            if limit < TAIL {
                for a in commands.0.values_mut().filter(|a| a.ids["session_id"] == self.session) {
                    a.limit = limit;
                    a.trim(0);
                }
            }
            commands.0.insert(
                attempt.clone(),
                Active {
                    ids,
                    start: start.clone(),
                    cancel,
                    handoff,
                    pipes: Default::default(),
                    bytes: [0; 2],
                    partial: false,
                    last: None,
                    previews: Default::default(),
                    limit,
                },
            );
        }
        let watch = Watch {
            server: self.server.clone(),
            attempt,
            session: self.session.clone(),
            task: self.task.clone(),
            live: Arc::new(()),
        };
        server.hub.emit(&self.session, Some(&self.task), "command.started", start);
        Some(Arc::new(watch))
    }
}

impl CommandWatch for Watch {
    fn output(&self, stderr: bool, end: usize, partial: bool, masked: &str) {
        let Some(s) = self.server.upgrade() else { return };
        let i = usize::from(stderr);
        let payload = {
            let mut commands = lock(&s.commands);
            let Some(a) = commands.0.get_mut(&self.attempt) else { return };
            let offset = a.bytes[i];
            a.bytes[i] = end;
            a.partial |= partial;
            a.last = Some(now());
            a.pipes[i].push(masked);
            a.trim(i);
            // Send the first part now, then coalesce a bounded suffix for
            // 80 ms. A final burst followed by silence still reaches the UI.
            let pending = &mut a.previews[i];
            pending.chunk.push_str(masked);
            let from = pending.chunk.ceil_char_boundary(pending.chunk.len().saturating_sub(PIECE.min(a.limit)));
            if from > 0 {
                pending.chunk = pending.chunk[from..].to_owned();
                pending.partial = true;
            }
            if pending.offset.is_some() {
                return;
            }
            pending.offset = Some(offset);
            if let Some(delay) = pending.sent.and_then(|at| Duration::from_millis(80).checked_sub(at.elapsed())) {
                let (server, attempt, live) = (self.server.clone(), self.attempt.clone(), Arc::downgrade(&self.live));
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    let (Some(s), Some(live)) = (server.upgrade(), live.upgrade()) else { return };
                    let Some(payload) = lock(&s.commands).0.get_mut(&attempt).map(|a| a.take_preview(i)) else {
                        return;
                    };
                    let session = payload["session_id"].as_str().unwrap_or("");
                    let task = payload["task_id"].as_str().unwrap_or("");
                    s.hub.command_preview(session, task, &live, &payload);
                });
                return;
            }
            a.take_preview(i)
        };
        s.hub.command_preview(&self.session, &self.task, &self.live, &payload);
    }

    fn finish(&self, output: Option<&ExecOutput>) {
        let Some(s) = self.server.upgrade() else { return };
        let Some(a) = lock(&s.commands).0.remove(&self.attempt) else { return };
        let mut p = a.ids;
        if let Some(id) = a.handoff.and_then(|h| h.foreground.id()) {
            p["id"] = json!(id);
            p["summary"] = a.start["summary"].clone();
            p["bytes"] = json!(a.bytes.iter().sum::<usize>());
            p["running"] = json!(true);
            p["runtime_secs"] = json!(0);
            s.hub.emit(&self.session, Some(&self.task), "command.moved", p);
            return;
        }
        p["exit_code"] = json!(output.and_then(|o| o.exit_code));
        p["signal"] = json!(output.and_then(|o| o.signal));
        p["bytes"] = json!(output.map_or_else(|| a.bytes.iter().sum(), |o| o.output_bytes));
        p["cancelled"] = json!(output.map_or_else(|| a.cancel.is_cancelled(), |o| o.cancelled));
        p["timed_out"] = json!(output.is_some_and(|o| o.timed_out));
        p["ok"] = json!(output.is_some_and(ExecOutput::success));
        p["operator"] = a.start["operator"].clone();
        p["tool"] = a.start["tool"].clone();
        p["partial"] =
            json!(a.partial || output.is_none_or(|o| o.truncated || o.output_bytes != a.bytes.iter().sum::<usize>()));
        s.hub.emit(&self.session, Some(&self.task), "command.finished", p);
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.finish(None);
    }
}
