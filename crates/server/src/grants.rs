//! Approval in advance: what people list, choose, add and withdraw. Whether a
//! call is covered is decided where it runs, in `healix_agent::grants`.
use crate::server::{Server, lock};
use anyhow::{Context, Result, bail};
use healix_agent::grants::{self, Caller, New, Op, Until};
use healix_agent::session::Session;
use healix_agent::{QuietUi, ToolCtx};
use healix_core::fmt_time;
use healix_core::i18n::Said;
use healix_storage::decide_in;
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
impl Terms {
    fn of<'a>(&'a self, c: (&'a str, &'a str), covers: &'a str, source: &'a str, by: &'a str) -> New<'a> {
        New { session: c.0, workspace: c.1, reach: &self.reach, covers, until: self.until.clone(), source, by }
    }
    /// Whether it would cover who asked.
    fn suits(&self, who: &Caller) -> Result<()> {
        if who.subagent && self.reach == "session" {
            bail!(Said::new("e.a_subagent_asked_for_this_so_let"));
        }
        if !who.attended && self.reach != "workspace" {
            bail!(Said::new("e.nobody_gave_this_work_by_hand_so"));
        }
        Ok(())
    }
}

impl Server {
    // Count successful one-time, interactive answers. Persist the fact that a
    // suggestion was shown even when the client ignores or declines it.
    pub(crate) fn offer_rule(&self, a: &Value, user: &str) -> Result<Option<&'static str>> {
        let Some(rule) = healix_agent::policy::suggested_rule(a) else { return Ok(None) };
        let id = a["id"].as_str().context("approval id")?;
        let sid = a["session_id"].as_str().context("approval session")?;
        self.rt.db.tx(|c| {
            let changed = c.execute(
                "UPDATE approvals SET context=json_set(context,'$.direct_rule',?1)
                WHERE id=?2 AND status IN ('approved','used') AND decided_by=?3
                AND json_extract(context,'$.direct_rule') IS NULL",
                params![rule, id, user],
            )?;
            if changed == 0 {
                return Ok(None);
            }
            let count: i64 = c.query_row(
                "SELECT count(*) FROM approvals WHERE session_id=?1 AND decided_by=?2
                AND json_extract(context,'$.direct_rule')=?3",
                params![sid, user, rule],
                |r| r.get(0),
            )?;
            Ok((count == 3).then_some(rule))
        })
    }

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
            (_, Some(_)) => bail!(Said::new("e.for_secs_must_be_between_a_second")),
            (Some("withdrawn"), _) => Until::Withdrawn,
            (None | Some("work"), _) => Until::Work(self.work(session, task)),
            (Some(t), _) => Until::At(t.into()),
        };
        Ok(Terms { until, reach: p["reach"].as_str().unwrap_or("session").into() })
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
            // The call that waits uses the grant when it starts. A stale
            // request cannot undo the grant or prevent settling later rows.
            let request = self.bind_approval(a);
            let id = request.row["id"].as_str().unwrap_or_default();
            if grants::find(&self.rt.db, &self.rt.host.hostname, &who, &op)?.is_some() {
                match self.decision_tx(&request, |c| decide_in(c, id, "settled", by)) {
                    Ok(true) => {
                        self.resolved_approval(id)?;
                    }
                    Ok(false) => {}
                    Err(e) if e.is::<Said>() => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    /// Announce what became of a request, and tell the model if the work has
    /// gone on without it.
    pub(crate) fn resolved_approval(&self, id: &str) -> Result<Value> {
        let a = self.approval(id)?;
        let session = a["session"].as_str().unwrap_or("");
        self.agent_approval(&a, false, None);
        self.hub.emit(session, None, "approval.resolved", a.clone());
        self.answered(session);
        if a["context"]["deferred"] == true {
            let what = a["context"]["summary"].as_str().unwrap_or("");
            let said = match a["status"].as_str() {
                Some("approved") => {
                    "approved one execution of what waited, for this work; make exactly that call again if it is still needed"
                }
                Some("settled") => "approved in advance what waited; make that call again if it is still needed",
                _ => "did not approve what waited; do not make that call",
            };
            self.tell_grants(session, &format!("the operator {said}: {what}"));
        }
        Ok(a)
    }

    /// Somebody has decided about the hooks that these were asked for. That is
    /// no answer to them, so the call is judged again if it comes again.
    pub(crate) fn withdraw_questions(&self, ids: &[String]) -> Result<()> {
        for id in ids {
            if !self.rt.db.withdraw_approval(id, healix_agent::runtime::HOOKS_DECIDED)? {
                continue;
            }
            let a = self.approval(id)?;
            let session = a["session"].as_str().unwrap_or("");
            self.agent_approval(&a, false, None);
            self.hub.emit(session, None, "approval.resolved", a.clone());
            let what = a["context"]["summary"].as_str().unwrap_or("");
            self.tell_grants(
                session,
                &format!(
                    "the hooks of this project were decided about, so nobody has to answer for what waited. It was neither \
                     approved nor refused; make that call again if it is still needed: {what}"
                ),
            );
        }
        Ok(())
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
    async fn named(&self, p: &Value) -> Result<(Op, String, String)> {
        let me = self.me.upgrade().context("shutting down")?;
        let session = if p["session"].is_string() {
            let i = self.rt.sessions.get(p["session"].as_str().unwrap_or(""))?;
            self.session(&i, &Value::Null)?
        } else {
            let dir = p["workspace"]
                .as_str()
                .filter(|d| !d.is_empty())
                .context(Said::new("e.name_a_session_or_a_workspace"))?;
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
            Some(c) if !c.trim().is_empty() => grants::look_at(&ctx, "shell", &json!({"command": c.trim()})).await?,
            _ => {
                grants::look_at(
                    &ctx,
                    p["tool"].as_str().context(Said::new("e.name_a_command_or_a_tool"))?,
                    &p["arguments"],
                )
                .await?
            }
        };
        Ok((op, session.id.clone(), grants::place(&session.workspace)))
    }

    /// What a grant would cover, before anybody decides on it.
    pub(crate) async fn check_grant(&self, p: &Value) -> Result<Value> {
        let (op, session, workspace) = self.named(p).await?;
        let mut v = op.json();
        (v["fingerprint"], v["session"], v["workspace"]) = (json!(grants::mark(&op)), json!(session), json!(workspace));
        Ok(v)
    }

    pub(crate) async fn add_grant(&self, p: &Value, by: &str) -> Result<Value> {
        let (op, session, workspace) = self.named(p).await?;
        if p["fingerprint"] != grants::mark(&op).as_str() {
            bail!(Said::new("e.this_is_not_the_operation_that_was"));
        }
        let t = self.terms(p, &session, None)?;
        if session.is_empty() && t.reach != "workspace" {
            bail!(Said::new("e.without_a_session_the_reach_must_be"));
        }
        let covers = p["covers"].as_str().unwrap_or("exact");
        let new = t.of((&session, &workspace), covers, "command", by);
        let g = grants::add(&self.rt.db, &self.rt.host.hostname, &op, new)?;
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
            None => bail!(Said::new("e.name_a_grant")),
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
            bail!(Said::new("e.this_grant_has_already_ended"));
        }
        Ok(json!({"withdrawn": done}))
    }

    /// The choice of a person from the list that they saw.
    pub(crate) fn answer_list(&self, p: &Value, by: &str) -> Result<Value> {
        let db = &self.rt.db;
        let id = p["id"].as_str().unwrap_or("");
        let row = db
            .row("SELECT * FROM grant_lists WHERE id=?1", [id])?
            .with_context(|| Said::new("e.no_list").with("id", format!("{:?}", id)))?;
        let session = row["session_id"].as_str().unwrap_or("").to_string();
        let gone = || Said::new("e.this_list_was_changed");
        let l = grants::open_list(db, &session)?.filter(|l| l["id"] == id && l["fingerprint"] == p["fingerprint"]);
        let l = l.with_context(gone)?;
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
            let i = items.iter().find(|i| i["n"] == c["n"]).context(Said::new("e.this_list_has_no_such_operation"))?;
            let op: Op = serde_json::from_value(i["op"].clone())?;
            let covers = c["covers"].as_str().unwrap_or("exact");
            // Everything is looked at before anything is granted.
            let once = i["once"] == true || !op.grantable() && op.similar().is_none();
            // Not even once, if the person cannot have seen all of it.
            let ok = op.whole() && once && i["approval"].is_string()
                || op.whole()
                    && !once
                    && match covers {
                        "exact" => op.grantable(),
                        "similar" => op.similar().is_some(),
                        _ => false,
                    };
            if !ok {
                bail!(Said::new("e.cannot_be_approved_like_that").with("summary", &op.summary));
            }
            if chosen.iter().any(|(x, _, _): &(Value, Op, Option<String>)| x["n"] == i["n"]) {
                bail!(Said::new("e.an_operation_was_chosen_twice"));
            }
            chosen.push((i.clone(), op, (!once).then(|| covers.to_string())));
        }
        if t.reach == "workspace" && matches!(t.until, Until::Work(_)) && !chosen.is_empty() {
            bail!(Said::new("e.this_work_is_part_of_one_session"));
        }
        if !grants::REACH.contains(&t.reach.as_str()) {
            bail!(Said::new("e.reach_must_be_session_subagents_or_workspace"));
        }
        if let Until::At(at) = &t.until
            && healix_core::parse_time(at).is_none_or(|at| at <= chrono::Utc::now())
        {
            bail!(Said::new("e.the_time_must_be_in_the_future"));
        }
        let mut refused = vec![];
        for n in p["refused"].as_array().into_iter().flatten() {
            let i = items.iter().find(|i| i["n"] == *n).context(Said::new("e.this_list_has_no_such_operation"))?;
            if chosen.iter().any(|(c, _, _)| c["n"] == *n) || refused.contains(&i) {
                bail!(Said::new("e.an_operation_was_chosen_twice"));
            }
            refused.push(i);
        }
        let single = p["item_only"] == true;
        if single && chosen.len() + refused.len() != 1 {
            bail!(Said::new("e.this_list_has_no_such_operation"));
        }
        let waited = |i: &Value| i["approval"].as_str().map(String::from);
        // Who asked for what waits, so that the grant is for them.
        let mut asked = vec![];
        for (i, op, covers) in &chosen {
            let who = match waited(i) {
                Some(a) => serde_json::from_value::<Caller>(self.approval(&a)?["context"]["caller"].clone()).ok(),
                None => None,
            };
            if let (Some(w), Some(_)) = (&who, covers) {
                t.suits(w).with_context(|| op.summary.clone()).map_err(|e| anyhow::anyhow!("{e:#}"))?;
            }
            asked.push(who);
        }
        // What waits and was not decided goes on waiting.
        let open: Vec<&Value> = items
            .iter()
            .filter(|i| {
                (single || waited(i).is_some())
                    && !refused.contains(i)
                    && !chosen.iter().any(|(c, _, _)| c["n"] == i["n"])
            })
            .collect();
        let left = json!(open).to_string();
        let host = &self.rt.host.hostname;
        // All of it, or nothing.
        let (made, decided) = db.tx(|c| {
            let n = c.execute(
                "UPDATE grant_lists SET status=?3, items=CASE ?3 WHEN 'open' THEN ?4 ELSE items END, fingerprint=?5, answered_at=?6, answered_by=?7
                 WHERE id=?1 AND status='open' AND fingerprint=?2",
                params![
                    id, p["fingerprint"].as_str(), if open.is_empty() { "answered" } else { "open" }, left,
                    grants::fingerprint_of(id, &left), healix_core::now(), by
                ],
            )?;
            if n == 0 {
                bail!(gone());
            }
            let (mut made, mut decided) = (vec![], vec![]);
            for ((i, op, covers), who) in chosen.iter().zip(&asked) {
                if let Some(covers) = covers {
                    let place = who.as_ref().map_or(&workspace, |w| &w.workspace);
                    made.push(grants::add_in(c, host, op, t.of((&session, place), covers, "list", by))?);
                }
                // Without a grant, only this one call is approved.
                decided.extend(waited(i).map(|a| (a, if covers.is_some() { "settled" } else { "approved" })));
            }
            decided.extend(refused.iter().filter_map(|i| waited(i)).map(|a| (a, "denied")));
            for (a, how) in &decided {
                // A list only owns deferred requests. If a new turn is now
                // waiting on this id, the old list cannot answer for it.
                let deferred: bool = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM approvals WHERE id=?1 AND json_extract(context,'$.deferred')=1)",
                    [a],
                    |r| r.get(0),
                )?;
                if !deferred || !decide_in(c, a, how, by)? {
                    bail!(gone());
                }
            }
            Ok((made, decided))
        })?;
        let made: Vec<Value> = made.iter().map(|id| grants::get(db, id)).collect::<Result<_>>()?;
        for (a, _) in &decided {
            self.resolved_approval(a)?;
        }
        let what = |v: Vec<&Value>| -> String {
            v.iter().filter_map(|i| i["op"]["summary"].as_str().map(|s| format!("\n- {s}"))).collect()
        };
        let mut text = match made.is_empty() {
            true => "The operator approved nothing in advance.".to_string(),
            false => format!(
                "The operator approved in advance:\n{}",
                made.iter().map(describe).collect::<Vec<_>>().join("\n")
            ),
        };
        let not = what(
            items
                .iter()
                .filter(|i| {
                    waited(i).is_none() && !refused.contains(i) && !chosen.iter().any(|(c, _, _)| c["n"] == i["n"])
                })
                .collect(),
        );
        let no = what(refused.iter().copied().filter(|i| waited(i).is_none()).collect());
        for (about, which) in [
            ("Not approved in advance, so it is asked about when you call it:", &not),
            ("The operator does not want these, so do not call them:", &no),
            ("Still waiting for a decision:", &what(open.clone())),
        ] {
            if !which.is_empty() {
                text.push_str(&format!("\n{about}{which}"));
            }
        }
        let asked = self.opened(&session).is_some_and(|s| s.live().proposing.as_deref() == Some(id));
        db.exec("UPDATE grant_lists SET answer=?2 WHERE id=?1", params![id, text])?;
        if !asked && !(made.is_empty() && not.is_empty() && no.is_empty()) {
            self.tell_grants(&session, &text);
        }
        self.settle_waiting(by)?;
        self.answered(&session);
        self.hub.emit(&session, None, "grants.answered", json!({"id": id, "granted": made.len()}));
        // The rest of it, for those who show it.
        let mut rest = self.approval_list(&session)?;
        if !rest.is_null() {
            rest["rest"] = json!(true);
            self.hub.emit(&session, None, "grants.proposed", rest);
        }
        self.grants_changed(&session);
        Ok(json!({"grants": made}))
    }

    /// Approve what waits, and as much more as the person chose with it. False
    /// if it does not wait any more.
    pub(crate) fn grant_from_approval(
        &self,
        request: &crate::rpc::control::Approval,
        p: &Value,
        by: &str,
    ) -> Result<bool> {
        let a = &request.row;
        let c = &a["context"];
        let op: Op = serde_json::from_value(c["operation"].clone())
            .ok()
            .context(Said::new("e.this_can_only_be_approved_each_time"))?;
        let who: Caller = serde_json::from_value(c["caller"].clone())?;
        let t = self.terms(p, &who.session, who.task.as_deref())?;
        t.suits(&who)?;
        let new = t.of((&who.session, &who.workspace), p["covers"].as_str().unwrap_or("exact"), "approval", by);
        let done = self.decision_tx(request, |c| {
            let waits = decide_in(c, a["id"].as_str().unwrap_or(""), "settled", by)?;
            if waits {
                grants::add_in(c, &self.rt.host.hostname, &op, new)?;
            }
            Ok(waits)
        })?;
        self.grants_changed(&who.session);
        Ok(done)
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
        // Those that have expired meanwhile are told as such. A question that was
        // withdrawn is judged again at once, unless the work had gone on.
        let _ = db.approval_status("");
        let mut asked = db.rows(
            "SELECT id, session_id, tool, risk, reason, json_extract(context,'$.summary') AS summary, requested_at, decided_by,
               CASE WHEN json_extract(context,'$.withdrawn')=1 THEN 'withdrawn' ELSE status END AS status
             FROM approvals a WHERE requested_at>=?1 AND status IN ('pending','denied','expired')
             AND (json_extract(context,'$.withdrawn') IS NULL OR json_extract(context,'$.deferred')=1 AND NOT EXISTS (
               SELECT 1 FROM tool_executions e WHERE e.session_id=a.session_id AND e.tool=a.tool AND e.status<>'denied'
               AND e.summary=json_extract(a.context,'$.summary') AND COALESCE(e.finished_at,e.started_at)>=a.decided_at))
             ORDER BY requested_at DESC LIMIT 1000",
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
