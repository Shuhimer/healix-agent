//! Approval in advance: what people list, choose, add and withdraw. Whether a
//! call is covered is decided where it runs, in `healix_agent::grants`.
use crate::server::{Server, lock};
use anyhow::{Context, Result, bail};
use healix_agent::grants::{self, Caller, New, Op, Until};
use healix_agent::session::Session;
use healix_agent::{QuietUi, ToolCtx};
use healix_core::fmt_time;
use healix_storage::rusqlite::params;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// How long and how far, as a client sends it.
struct Terms {
    until: Until,
    reach: String,
}

impl Server {
    /// The work that runs in a session, or that can still go on.
    fn work(&self, session: &str, task: Option<&str>) -> Option<String> {
        let running = lock(&self.running).get(session).map(|r| r.task.clone());
        running.or_else(|| {
            let t = self.task(task?).ok()?;
            let ended = matches!(t["state"].as_str(), Some("completed" | "failed" | "cancelled"));
            (!ended).then(|| task.map(String::from)).flatten()
        })
    }

    fn terms(&self, p: &Value, session: &str, task: Option<&str>) -> Result<Terms> {
        let until = match (p["until"].as_str(), p["for_secs"].as_i64()) {
            (_, Some(n)) if (1..=366 * 86400).contains(&n) => {
                Until::At(fmt_time(chrono::Utc::now() + chrono::Duration::seconds(n)))
            }
            (_, Some(_)) => bail!("for_secs must be between a second and a year"),
            (Some("withdrawn"), _) => Until::Withdrawn,
            (None | Some("work"), _) => Until::Work(self.work(session, task)),
            (Some(t), _) => Until::At(t.into()),
        };
        Ok(Terms { until, reach: p["reach"].as_str().unwrap_or("session").into() })
    }

    fn grant(&self, op: &Op, c: (&str, &str), covers: &str, t: &Terms, source: &str, by: &str) -> Result<Value> {
        let (session, workspace) = c;
        let n = New { session, workspace, reach: &t.reach, covers, until: t.until.clone(), source, by };
        grants::add(&self.rt.db, &self.rt.host.hostname, op, n)
    }

    /// Somebody is there again, so requests of running work wait for an answer.
    fn answered(&self, session: &str) {
        if let Some(s) = self.opened(session)
            && let Some(t) = &s.live().turn
        {
            t.unanswered.store(false, Ordering::SeqCst);
        }
    }

    /// Tell the model at the end of its conversation. What a person decided
    /// counts even if that is not possible.
    fn tell_grants(&self, session: &str, text: &str) {
        let r = self.rt.sessions.get(session).and_then(|i| self.tell(&i, text));
        if let Err(e) = r {
            tracing::info!("not told about an approval in advance: {e:#}");
        }
    }

    fn grants_changed(&self, session: &str) {
        self.hub.emit(session, None, "grants.changed", json!({}));
    }

    /// Requests that wait already and that a new grant covers.
    pub(crate) fn settle_waiting(&self, by: &str) -> Result<()> {
        for a in self.approvals(true)? {
            let c = &a["context"];
            let (Ok(op), Ok(who)) = (
                serde_json::from_value::<Op>(c["operation"].clone()),
                serde_json::from_value::<Caller>(c["caller"].clone()),
            ) else {
                continue;
            };
            let Some(g) = grants::find(&self.rt.db, &self.rt.host.hostname, &who, &op)? else { continue };
            let id = a["id"].as_str().unwrap_or_default();
            if self.rt.db.decide_approval(id, true, by)? && grants::take(&self.rt.db, &g)? {
                let detail = json!({"approval": id, "summary": op.summary, "risk": op.risk});
                self.rt.db.audit(&format!("user:{by}"), "grant.used", &g, &detail)?;
                self.resolved_approval(id)?;
            }
        }
        Ok(())
    }

    /// Announce what became of a request, and tell the model if the work has
    /// gone on without it.
    pub(crate) fn resolved_approval(&self, id: &str) -> Result<Value> {
        let a = self.approval(id)?;
        let session = a["session"].as_str().unwrap_or("");
        self.hub.emit(session, None, "approval.resolved", a.clone());
        self.answered(session);
        if a["context"]["deferred"] == true {
            let what = a["context"]["summary"].as_str().unwrap_or("");
            let said = if a["status"] == "approved" {
                "approved one execution of what waited; make exactly that call again if it is still needed"
            } else {
                "did not approve what waited; do not make that call"
            };
            self.tell_grants(session, &format!("the operator {said}: {what}"));
        }
        Ok(a)
    }

    /// The open list of a session, as an event or an answer shows it.
    pub(crate) fn approval_list(&self, session: &str) -> Result<Value> {
        Ok(grants::open_list(&self.rt.db, session)?.map_or(Value::Null, |l| grants::shown(&l)))
    }

    pub(crate) fn grant_list(&self, session: Option<&healix_agent::SessionInfo>, all: bool) -> Result<Value> {
        let db = &self.rt.db;
        let (id, ws) =
            session.map_or((String::new(), String::new()), |i| (i.id.clone(), grants::place(Path::new(&i.workspace))));
        let mut list = grants::list(db, &id, &ws, all)?;
        for g in &mut list {
            g["session_name"] =
                json!(self.rt.sessions.get(g["session_id"].as_str().unwrap_or("")).map(|s| s.label()).ok());
        }
        let open =
            db.rows("SELECT session_id FROM grant_lists WHERE status='open' AND (?1='' OR session_id=?1)", [&id])?;
        let mut waiting = vec![];
        for l in open {
            let l = self.approval_list(l["session_id"].as_str().unwrap_or(""))?;
            if !l.is_null() {
                waiting.push(l);
            }
        }
        Ok(json!({"grants": list, "waiting": waiting}))
    }

    /// The operation that a person names, for a session or for a directory.
    fn named(&self, p: &Value) -> Result<(Op, String, String)> {
        let me = self.me.upgrade().context("shutting down")?;
        let session = if p["session"].is_string() {
            let i = self.rt.sessions.get(p["session"].as_str().unwrap_or(""))?;
            self.session(&i, &Value::Null)?
        } else {
            let dir = p["workspace"].as_str().filter(|d| !d.is_empty()).context("name a session or a workspace")?;
            Arc::new(Session {
                id: String::new(),
                workspace: Path::new(dir).into(),
                profile: healix_core::config::Profile::Interactive,
                incident: None,
                depth: 0,
                settings: Default::default(),
                pause: Default::default(),
                live: Default::default(),
            })
        };
        let ctx = ToolCtx {
            rt: me.rt.clone(),
            session: session.clone(),
            ui: Arc::new(QuietUi),
            cancel: self.stop.child_token(),
            call_id: String::new(),
        };
        let op = match p["command"].as_str() {
            Some(c) if !c.trim().is_empty() => grants::look_at(&ctx, "shell", &json!({"command": c.trim()}))?,
            _ => grants::look_at(&ctx, p["tool"].as_str().context("name a command or a tool")?, &p["arguments"])?,
        };
        Ok((op, session.id.clone(), grants::place(&session.workspace)))
    }

    /// What a grant would cover, before anybody decides on it.
    pub(crate) fn check_grant(&self, p: &Value) -> Result<Value> {
        let (op, session, workspace) = self.named(p)?;
        let mut v = op.json();
        (v["fingerprint"], v["session"], v["workspace"]) = (json!(grants::mark(&op)), json!(session), json!(workspace));
        Ok(v)
    }

    pub(crate) fn add_grant(&self, p: &Value, by: &str) -> Result<Value> {
        let (op, session, workspace) = self.named(p)?;
        if p["fingerprint"] != grants::mark(&op).as_str() {
            bail!("this is not the operation that was shown; look at it again");
        }
        let t = self.terms(p, &session, None)?;
        if session.is_empty() && t.reach != "workspace" {
            bail!("without a session the reach must be workspace");
        }
        let g = self.grant(&op, (&session, &workspace), p["covers"].as_str().unwrap_or("exact"), &t, "command", by)?;
        self.settle_waiting(by)?;
        self.grants_changed(&session);
        if !session.is_empty() {
            self.answered(&session);
            self.tell_grants(&session, &format!("the operator approved in advance:\n{}", describe(&g)));
        }
        Ok(g)
    }

    /// Withdraw one grant, or all that are listed for a session.
    pub(crate) fn withdraw_grants(&self, p: &Value, by: &str) -> Result<Value> {
        let ids: Vec<String> = match p["id"].as_str() {
            Some(id) => vec![grants::get(&self.rt.db, id)?["id"].as_str().unwrap_or("").into()],
            None if p["all"] == true => {
                let i = p["session"].as_str().map(|s| self.rt.sessions.get(s)).transpose()?;
                let v = self.grant_list(i.as_ref(), false)?;
                v["grants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|g| g["id"].as_str().map(String::from))
                    .collect()
            }
            None => bail!("name a grant"),
        };
        let mut done = vec![];
        for id in ids {
            if grants::withdraw(&self.rt.db, &id, by)? {
                let g = grants::get(&self.rt.db, &id)?;
                let session = g["session_id"].as_str().unwrap_or("").to_string();
                self.grants_changed(&session);
                if !session.is_empty() {
                    self.tell_grants(
                        &session,
                        &format!("the operator withdrew an approval in advance:\n{}", describe(&g)),
                    );
                }
                done.push(g);
            }
        }
        if done.is_empty() && p["id"].is_string() {
            bail!("this grant has already ended");
        }
        Ok(json!({"withdrawn": done}))
    }

    /// The choice of a person from the list that they saw.
    pub(crate) fn answer_list(&self, p: &Value, by: &str) -> Result<Value> {
        let db = &self.rt.db;
        let id = p["id"].as_str().unwrap_or("");
        let row = db.row("SELECT * FROM grant_lists WHERE id=?1", [id])?.with_context(|| format!("no list {id:?}"))?;
        let session = row["session_id"].as_str().unwrap_or("").to_string();
        let gone = "this list was changed or answered meanwhile; look at it again";
        let l = grants::open_list(db, &session)?.filter(|l| l["id"] == id && l["fingerprint"] == p["fingerprint"]);
        let l = l.context(gone)?;
        if p["later"] == true {
            // It stays, but whoever waits for it goes on.
            db.exec(
                "UPDATE grant_lists SET answer=?2 WHERE id=?1 AND status='open'",
                params![id, "The operator put the list off. Go on with the work: what needs approval is asked about when you call it."],
            )?;
            return Ok(json!({"grants": []}));
        }
        let info = self.rt.sessions.get(&session)?;
        let workspace = grants::place(Path::new(&info.workspace));
        let t = self.terms(p, &session, row["task_id"].as_str())?;
        let items = l["items"].as_array().cloned().unwrap_or_default();
        let mut chosen = vec![];
        for c in p["chosen"].as_array().into_iter().flatten() {
            let i = items.iter().find(|i| i["n"] == c["n"]).context("this list has no such operation")?;
            let op: Op = serde_json::from_value(i["op"].clone())?;
            let covers = c["covers"].as_str().unwrap_or("exact");
            // Everything is looked at before anything is granted.
            let once = i["once"] == true || !op.grantable() && op.similar().is_none();
            let ok = once && i["approval"].is_string()
                || !once
                    && match covers {
                        "exact" => op.grantable(),
                        "similar" => op.similar().is_some(),
                        _ => false,
                    };
            if !ok {
                bail!("{} cannot be approved like that", op.summary);
            }
            if chosen.iter().any(|(x, _, _): &(Value, Op, Option<String>)| x["n"] == i["n"]) {
                bail!("an operation was chosen twice");
            }
            chosen.push((i.clone(), op, (!once).then(|| covers.to_string())));
        }
        if t.reach == "workspace" && matches!(t.until, Until::Work(_)) && !chosen.is_empty() {
            bail!("this work is part of one session; choose a time");
        }
        if !grants::REACH.contains(&t.reach.as_str()) {
            bail!("reach must be session, subagents or workspace");
        }
        if let Until::At(at) = &t.until
            && healix_core::parse_time(at).is_none_or(|at| at <= chrono::Utc::now())
        {
            bail!("the time must be in the future");
        }
        let n = db.exec(
            "UPDATE grant_lists SET status='answered', answered_at=?3, answered_by=?4 WHERE id=?1 AND status='open' AND fingerprint=?2",
            params![id, p["fingerprint"].as_str(), healix_core::now(), by],
        )?;
        if n == 0 {
            bail!(gone);
        }
        let (mut made, mut said) = (vec![], vec![]);
        for (_, op, covers) in &chosen {
            // The others are only approved this one time, below.
            if let Some(covers) = covers {
                let g = self.grant(op, (&session, &workspace), covers, &t, "list", by)?;
                said.push(describe(&g));
                made.push(g);
            }
        }
        // What waited is decided with it.
        let waited = |i: &Value| i["approval"].as_str().map(String::from);
        for i in &items {
            let Some(a) = waited(i) else { continue };
            let yes = chosen.iter().any(|(c, _, _)| c["n"] == i["n"]);
            if db.decide_approval(&a, yes, by)? {
                self.resolved_approval(&a)?;
            }
        }
        let not: Vec<String> = items
            .iter()
            .filter(|i| waited(i).is_none() && !chosen.iter().any(|(c, _, _)| c["n"] == i["n"]))
            .filter_map(|i| i["op"]["summary"].as_str().map(|s| format!("- {s}")))
            .collect();
        let mut text = match said.is_empty() {
            true => "The operator approved nothing in advance.".to_string(),
            false => format!("The operator approved in advance:\n{}", said.join("\n")),
        };
        if !not.is_empty() {
            text.push_str(&format!(
                "\nNot approved in advance, so it is asked about when you call it:\n{}",
                not.join("\n")
            ));
        }
        let asked = self.opened(&session).is_some_and(|s| s.live().proposing.as_deref() == Some(id));
        db.exec("UPDATE grant_lists SET answer=?2 WHERE id=?1", params![id, text])?;
        if !asked && (!said.is_empty() || !not.is_empty()) {
            self.tell_grants(&session, &text);
        }
        self.settle_waiting(by)?;
        self.answered(&session);
        self.hub.emit(&session, None, "grants.answered", json!({"id": id, "granted": made.len()}));
        self.grants_changed(&session);
        Ok(json!({"grants": made}))
    }

    /// Approve what waits, and as much more as the person chose with it.
    pub(crate) fn grant_from_approval(&self, a: &Value, p: &Value, by: &str) -> Result<Value> {
        let c = &a["context"];
        let op: Op =
            serde_json::from_value(c["operation"].clone()).ok().context("this can only be approved each time")?;
        let who: Caller = serde_json::from_value(c["caller"].clone())?;
        let t = self.terms(p, &who.session, who.task.as_deref())?;
        if who.subagent && t.reach == "session" {
            bail!("a subagent asked for this; let the approval reach subagents");
        }
        if !who.attended && t.reach != "workspace" {
            bail!("nobody gave this work by hand; let the approval reach the workspace, with a time");
        }
        let covers = p["covers"].as_str().unwrap_or("exact");
        let g = self.grant(&op, (&who.session, &who.workspace), covers, &t, "approval", by)?;
        self.grants_changed(&who.session);
        Ok(g)
    }

    /// What ran because of grants, what waits for a decision, and what was not
    /// done for lack of one.
    pub(crate) fn grant_report(&self, session: &str, since: &str) -> Result<Value> {
        let db = &self.rt.db;
        let ids = match session {
            "" => vec![],
            s => {
                let mut v = self.rt.sessions.below(s)?;
                v.push(s.into());
                v
            }
        };
        let mine = |v: &Value| session.is_empty() || ids.iter().any(|i| v["session_id"] == i.as_str());
        let mut ran = db.rows(
            "SELECT e.id, e.session_id, e.tool, e.risk, e.status, e.summary, e.started_at, e.grant_id, g.source, g.granted_by, g.covers
             FROM tool_executions e JOIN grants g ON g.id=e.grant_id WHERE e.started_at>=?1 AND e.status<>'denied'
             ORDER BY e.started_at DESC LIMIT 1000",
            [since],
        )?;
        ran.retain(&mine);
        // Those that have expired meanwhile are told as such.
        let _ = db.approval_status("");
        let mut asked = db.rows(
            "SELECT id, session_id, tool, risk, status, reason, json_extract(context,'$.summary') AS summary, requested_at, decided_by
             FROM approvals WHERE requested_at>=?1 AND status IN ('pending','denied','expired') ORDER BY requested_at DESC LIMIT 1000",
            [since],
        )?;
        asked.retain(&mine);
        let (waits, not): (Vec<Value>, Vec<Value>) = asked.into_iter().partition(|a| a["status"] == "pending");
        Ok(json!({"since": since, "ran": ran, "waiting": waits, "not_done": not}))
    }
}

/// A grant in words, for the model.
fn describe(g: &Value) -> String {
    let what = match g["similar"].as_str() {
        Some(s) => format!("{s} (like {})", g["summary"].as_str().unwrap_or("")),
        None => format!("exactly {}", g["summary"].as_str().unwrap_or("")),
    };
    let until = match g["until"].as_str() {
        Some("work") => "for this work".into(),
        Some("withdrawn") | None => "until it is withdrawn".into(),
        Some(t) => format!("until {t}"),
    };
    let reach = match g["reach"].as_str() {
        Some("subagents") => ", also for subagents",
        Some("workspace") => ", for all work in this workspace",
        _ => "",
    };
    format!("- {what}, {until}{reach}")
}
