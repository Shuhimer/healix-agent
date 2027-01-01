//! Interpret live session events, replay after attachment and reconcile missed task endings.
use super::{Chat, Msg, rewind};
use crate::markdown::Markdown;
use crate::view::{self, dim, yellow};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

// Replies can overtake events and vice versa. Never advance the feed cursor here,
// since intervening messages and approval requests still need delivery.
fn apply_summary(info: &mut Value, latest: &mut i64, p: &Value, event_seq: Option<i64>) {
    match event_seq.or_else(|| p["session_seq"].as_i64()) {
        Some(n) if n > 0 && n <= *latest => return,
        Some(n) if n > 0 => *latest = n,
        // Older daemons already publish updates in order for ordinary sessions.
        None if p["kind"] != "subagent" => return,
        _ => {}
    }
    let mut next = p.clone();
    if next["context_tokens"].is_null() {
        next["context_tokens"] = info["context_tokens"].clone();
        next["context_window"] = info["context_window"].clone();
    }
    *info = next;
}

impl Chat<'_> {
    pub(super) fn refresh_session(&mut self, p: &Value, event_seq: Option<i64>) {
        if p["id"] == self.id.as_str() {
            let previous = self.summary_seq;
            apply_summary(&mut self.info, &mut self.summary_seq, p, event_seq);
            if self.summary_seq > previous {
                self.scope_observed = Instant::now();
            }
        }
    }

    /// Print what an event tells, apart from what came before.
    pub(super) fn show(&mut self, e: &healix_client::Event) {
        let was_small = self.small;
        let Some(t) = self.seen.source(e) else { return };
        let result = matches!(e.kind.as_str(), "tool.completed" | "tool.failed");
        let block = result || matches!(e.kind.as_str(), "message.user" | "message.assistant" | "input.requested");
        // Short results in a row stay together.
        if block && !(result && was_small && self.seen.small) {
            self.gap();
        }
        self.print(t);
        self.small = result && self.seen.small;
    }

    pub(super) fn replay(&mut self, e: &healix_client::Event, shown: i64) {
        self.observe(e);
        match e.kind.as_str() {
            // These are shown again from the current state if still open.
            "approval.requested" | "grants.proposed" | "usage" | "message.delta" => {}
            k if k.starts_with("client.") => {}
            // It is already there, but calls that began then may still run.
            _ if e.seq <= shown => {
                self.seen.event(e);
            }
            "message.assistant" | "context.rewound" => self.event(e),
            _ => self.show(e),
        }
    }

    // A task ending is not evidence that all of its approvals ended. A
    // deferred request can outlive the call, even across an interrupt.
    fn check_approvals(&self) {
        if self.approvals.is_empty() {
            return;
        }
        let ids: Vec<_> = self.approvals.iter().map(|a| a["id"].clone()).collect();
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            for id in ids {
                if let Ok(a) = link.get("approval.get", json!({"id": id})).await
                    && a["id"] == id
                    && a["status"].as_str().is_some_and(|s| s != "pending")
                {
                    let _ = tx.send(Msg::ClosedApproval(id));
                }
            }
        });
    }

    pub(super) fn close_approval(&mut self, id: &Value) {
        self.off_list(id);
        let first = self.approvals.front().is_some_and(|a| a["id"] == *id);
        self.approvals.retain(|a| a["id"] != *id);
        if first && self.approvals.is_empty() && self.question.is_none() {
            self.unstash();
        }
    }

    /// The end of the work may have been told while nobody was connected, and
    /// not be stored. Everything stored comes by itself, and gets a moment to.
    pub(super) fn look_again(&self) {
        self.check_approvals();
        let Some((id, _)) = self.running.clone() else { return };
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Ok(t) = link.get("task.get", json!({"id": id})).await {
                let _ = tx.send(Msg::Task(t));
            }
        });
    }
    pub(super) fn task_is(&mut self, t: Value) {
        let kind = match t["state"].as_str() {
            Some("completed") => "task.completed",
            Some("failed" | "interrupted") => "task.failed",
            Some("cancelled") => "task.progress",
            _ => return,
        };
        if self.running.as_ref().is_some_and(|(id, _)| t["id"] == id.as_str()) {
            let (at, session) = (healix_core::now(), self.id.clone());
            self.event(&healix_client::Event { seq: 0, at, kind: kind.into(), session, task: None, payload: t, v: 1 });
        }
    }

    fn observe(&mut self, e: &healix_client::Event) {
        if e.kind.starts_with("agent.")
            || e.kind.starts_with("command.")
            || e.kind.starts_with("thinking.")
            || matches!(e.kind.as_str(), "tool.started" | "tool.completed" | "tool.failed" | "shell.completed")
        {
            self.activity.event(e, &self.link.hello().server_id, self.app.lang);
        }
    }
    pub(super) fn event(&mut self, e: &healix_client::Event) {
        self.observe(e);
        let p = &e.payload;
        let id = p["id"].as_str().unwrap_or("");
        match e.kind.as_str() {
            "message.delta" => {
                let t = view::clean(p["text"].as_str().unwrap_or(""));
                if self.streamed.is_empty() && !t.is_empty() {
                    self.gap();
                }
                self.streamed.push_str(&t);
                for part in t.split_inclusive('\n') {
                    if let Some(line) = part.strip_suffix('\n') {
                        self.partial.push_str(line);
                        let line = std::mem::take(&mut self.partial);
                        self.answer_line(&line);
                    } else {
                        self.partial.push_str(part);
                    }
                }
                return;
            }
            "message.assistant" => {
                let full = view::clean(p["text"].as_str().unwrap_or(""));
                // Anything lost during a reconnect is completed from the full text.
                let rest = match full.strip_prefix(self.streamed.as_str()) {
                    Some(r) => format!("{}{r}", self.partial),
                    None if self.streamed.starts_with(full.as_str()) => self.partial.clone(),
                    None => full,
                };
                if self.streamed.is_empty() {
                    self.gap();
                }
                self.partial.clear();
                for l in rest.lines() {
                    self.answer_line(l);
                }
                self.answer_ends();
                self.streamed.clear();
                return;
            }
            "message.reset" => {
                self.partial.clear();
                self.streamed.clear();
                self.shown.close();
                self.md = Markdown::answer(self.seen.width);
            }
            "context.rewound" => {
                let t = rewind::told(self.app, p);
                self.gap();
                self.print(t);
                if p["conversation"] == true {
                    // Not known before the next request.
                    self.info["context_tokens"] = Value::Null;
                }
                return;
            }
            "agent.output" => return,
            "thinking.started" => {
                self.info["activity"] = "thinking".into();
                return;
            }
            "thinking.summary" => {
                if self.activity.hint_for_summary(e.task.as_deref()) {
                    self.print(dim(&format!("{} · Ctrl+O", self.t("activity.summary"))));
                }
                return;
            }
            "thinking.completed" => {
                if self.info["activity"] == "thinking" {
                    self.info["activity"] = "waiting_for_model".into();
                }
                if let Some(ms) = p["elapsed_ms"].as_u64() {
                    self.print(dim(&format!("{} · {ms}ms · Ctrl+O", self.t("activity.thought"))));
                }
                return;
            }
            "steps.changed" => self.steps.set(p),
            "usage" => {
                self.info["context_tokens"] = p["context_tokens"].clone();
                self.info["context_window"] = p["context_window"].clone();
            }
            "tool.started" | "tool.completed" | "tool.failed" => {
                healix_client::proto::tool_progress(&mut self.info, e.kind == "tool.started", p);
            }
            "message.user" => self.others_wrote(p["text"].as_str().unwrap_or("")),
            "grants.proposed" => return self.set_list(p),
            "grants.answered" if self.list["id"] == p["id"] => self.list = Value::Null,
            "approval.requested" => {
                self.off_list(&p["id"]);
                if self.approvals.iter().all(|a| a["id"] != p["id"]) {
                    self.terminal.notify(true, id);
                    self.approvals.push_back(p.clone());
                    if self.approvals.len() == 1 && self.mode == "interactive" {
                        self.stash();
                    }
                }
                return;
            }
            "approval.invalidated" => {
                self.close_approval(&p["id"]);
                self.print(self.app.lang.t("browser.approvalLost"));
                return;
            }
            "approval.resolved" => {
                self.close_approval(&p["id"]);
                if p["decided_by"] == "cancelled" {
                    return;
                }
                // The person who just decided knows; the call follows.
                let mine = self.decided.as_deref() == p["id"].as_str();
                if p["status"] == "approved" || p["status"] == "settled" {
                    if !mine {
                        let what = view::cell(&p["context"]["summary"]);
                        let who = view::cell(&p["decided_by"]);
                        let t = self.app.lang.tf("chat.approved_by", &[("who", &who), ("what", &what)]);
                        self.print(dim(&t));
                    }
                    return;
                }
            }
            "input.requested" => {
                self.question = Some(p.clone());
                self.stash();
            }
            "input.resolved" => {
                self.question = None;
                if self.approvals.is_empty() {
                    self.unstash();
                }
            }
            "approval.scope_ended" => self.info["auto_approve"] = Value::Null,
            "client.control" => {
                let mine = p["client"] == self.link.client_id();
                if mine {
                    self.mode = "interactive".into();
                    if !self.approvals.is_empty() {
                        self.stash();
                        self.check_approvals();
                    }
                    if self.asking > 0 {
                        (self.readonly, self.follow) = (false, false);
                    }
                } else if !p["controller"].is_null() && self.mode == "interactive" {
                    self.mode = "read_only".into();
                    if !self.approvals.is_empty() {
                        self.unstash();
                    }
                    let m = self.t("chat.lost_control");
                    self.print(yellow(&m));
                }
            }
            k if k.starts_with("session.") => self.refresh_session(p, Some(e.seq)),
            k if k.starts_with("task.") => {
                let active =
                    matches!(p["state"].as_str(), Some("running" | "waiting_for_input" | "waiting_for_approval"));
                match (&self.running, active) {
                    (None, true) => self.running = Some((id.into(), Instant::now())),
                    (Some((r, since)), false) if r == id => {
                        let elapsed = since.elapsed();
                        self.activity.ended(id);
                        if p["state"] == "completed" {
                            self.terminal.notify(false, id);
                        }
                        self.running = None;
                        self.question = None;
                        if !self.partial.is_empty() {
                            let l = std::mem::take(&mut self.partial);
                            self.answer_line(&l);
                        }
                        self.answer_ends();
                        for t in self.seen.abandon() {
                            self.gap();
                            self.print(t);
                        }
                        self.streamed.clear();
                        self.end_steps(p["state"] == "completed");
                        if p["state"] == "completed" {
                            let mut summary =
                                format!("{} ({})", view::symbol("─", "-"), view::secs(elapsed.as_secs() as i64));
                            if let Some(n) = self.activity.count(id) {
                                summary += &format!(" · {} {n}", self.t("activity.tools"));
                            }
                            if let Some(n) = self.info["changed_files"].as_u64().filter(|n| *n > 0) {
                                let count = if n >= 1000 { "1000+".into() } else { n.to_string() };
                                summary +=
                                    &format!(" · {} {count} · /changes · /diff · /review", self.t("activity.changes"));
                                // The preview is a bounded sample of completed diff tools,
                                // not a claim that every working tree change was ours.
                                for heading in self.activity.edits(id).take(3) {
                                    summary += &format!(
                                        "\n  {}",
                                        healix_core::text::fit(&healix_core::redact::redact(&view::clean(heading)), 90)
                                    );
                                }
                            }
                            self.print(dim(&summary));
                        }
                        self.cancelling = None;
                        if self.approvals.is_empty() {
                            self.unstash();
                        } else {
                            self.check_approvals();
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        self.show(e);
    }
}

#[test]
fn late_mode_replies_and_events_cannot_undo_a_newer_shift_tab() {
    let mut info = json!({"context_tokens":42});
    let mut latest = 1;
    let edits = json!({"accept_edits":true, "session_seq":2});
    let auto = json!({"auto_approve":{"uses":0}, "session_seq":3});
    apply_summary(&mut info, &mut latest, &edits, Some(2));
    apply_summary(&mut info, &mut latest, &auto, None);
    apply_summary(&mut info, &mut latest, &edits, None);
    apply_summary(&mut info, &mut latest, &edits, Some(2));
    assert_eq!(info["auto_approve"]["uses"], 0);
    apply_summary(&mut info, &mut latest, &json!({"planning":true}), Some(4));
    apply_summary(&mut info, &mut latest, &auto, None);
    assert_eq!(info["planning"], true);
    assert_eq!(info["context_tokens"], 42);
    assert!(info["auto_approve"].is_null());
}
