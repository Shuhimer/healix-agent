//! The steps of the current work, as every client shows them.
use crate::server::Server;
use anyhow::Result;
use healix_agent::steps::ENDED;
use healix_core::text;
use healix_providers::Message;
use serde_json::{Value, json};

/// More of a list are not sent. It goes along with every change.
const MOST: usize = 50;

/// An empty list, which clients take for none.
fn none() -> Value {
    json!({"list": [], "more": 0, "done": 0, "total": 0, "current": null})
}

/// One line of a text by the model.
fn line(v: &Value) -> String {
    let t = healix_core::redact::redact(&text::strip_ansi(v.as_str().unwrap_or("")));
    text::fit(t.replace(char::is_control, " ").trim(), 200)
}

impl Server {
    /// Steps that are open, and those that ended in the current work: the one
    /// that runs, or else the last one that is still part of the conversation.
    /// Nothing if all have ended and no work runs.
    pub(crate) fn steps(&self, session: &str) -> Result<Value> {
        let db = &self.rt.db;
        let any = db.count("SELECT count(*) FROM tasks WHERE session_id=?1 AND rewound IS NULL", [session])?;
        if any == 0 {
            return Ok(none());
        }
        let live = crate::tasks::LIVE;
        // A prompt that joined other work never had an attempt of its own.
        let work = db.row(
            &format!(
                "SELECT started_at, state IN ({live}) live FROM agent_tasks WHERE session_id=?1 AND attempt>0
                 AND (state IN ({live}) OR started_at<=(
                   SELECT max(created_at) FROM messages WHERE session_id=?1 AND role='user' AND rewound IS NULL
                   AND substr(json_extract(body,'$.text'),1,length(?2))<>?2))
                 ORDER BY live DESC, started_at DESC LIMIT 1"
            ),
            [session, Message::NOTICE],
        )?;
        let runs = work.as_ref().is_some_and(|w| w["live"] == 1);
        let since = work.as_ref().and_then(|w| w["started_at"].as_str()).unwrap_or("9999");
        let all = db.rows(
            &format!(
                "SELECT id,title,status FROM tasks WHERE session_id=?1 AND rewound IS NULL
                 AND (status NOT IN ({ENDED}) OR updated_at>=?2) ORDER BY created_at,rowid"
            ),
            [session, since],
        )?;
        let is = |s: &str| all.iter().filter(|t| t["status"] == s).count();
        let first = |f: &dyn Fn(&str) -> bool| all.iter().position(|t| f(t["status"].as_str().unwrap_or("")));
        let open = first(&|s| s == "in_progress")
            .or_else(|| first(&|s| s == "pending"))
            .or_else(|| first(&|s| s == "blocked"));
        if open.is_none() && !runs {
            return Ok(none());
        }
        let at = open.unwrap_or(all.len().saturating_sub(1));
        let from = at.saturating_sub(MOST / 5).min(all.len().saturating_sub(MOST));
        let list: Vec<Value> = all
            .iter()
            .skip(from)
            .take(MOST)
            .map(|t| json!({"id": t["id"], "title": line(&t["title"]), "status": t["status"]}))
            .collect();
        Ok(json!({
            "more": all.len() - list.len(), "list": list, "done": is("completed"),
            "total": all.len() - is("cancelled"), "current": open.map(|i| line(&all[i]["title"])),
        }))
    }

    /// Never a reason to stop work.
    pub(crate) fn steps_or_none(&self, session: &str) -> Value {
        self.steps(session).unwrap_or_else(|e| {
            tracing::error!("reading the steps of {session}: {e:#}");
            none()
        })
    }

    /// Tell every client the whole list, so that a lost or repeated event does
    /// no harm.
    pub(crate) fn tell_steps(&self, session: &str, task: Option<&str>) {
        self.hub.emit(session, task, "steps.changed", self.steps_or_none(session));
    }

    /// The same after work began, ended or went back, if that changed the list.
    pub(crate) fn tell_new_steps(&self, session: &str, before: &Value) {
        if self.steps_or_none(session) != *before {
            self.tell_steps(session, None);
        }
    }

    /// Of all sessions, or of one, where steps are open or work runs: how many
    /// are done, and the current one.
    pub(crate) fn step_counts(&self, session: &str) -> Result<std::collections::HashMap<String, Value>> {
        let live = crate::tasks::LIVE;
        let rows = self.rt.db.rows(
            &format!(
                "SELECT DISTINCT session_id s FROM tasks WHERE rewound IS NULL AND (?1='' OR session_id=?1)
                 AND (status NOT IN ({ENDED}) OR session_id IN (SELECT session_id FROM agent_tasks WHERE state IN ({live})))"
            ),
            [session],
        )?;
        let mut out = std::collections::HashMap::new();
        for r in rows {
            let id = r["s"].as_str().unwrap_or("").to_string();
            let v = self.steps(&id)?;
            if v["total"] != 0 {
                out.insert(id, json!({"done": v["done"], "total": v["total"], "current": v["current"]}));
            }
        }
        Ok(out)
    }
}
