//! What past incidents teach.
//!
//! Experience becomes a candidate skill, and a candidate becomes active only
//! through validation and the approval of an operator. Nothing here changes
//! configuration, policy or the program itself.
use crate::{Ops, text};
use anyhow::{Context, Result, bail};
use chrono::{Duration, Utc};
use healix_agent::command::Classifier;
use healix_agent::memory::similarity;
use healix_agent::policy::Risk;
use healix_agent::skills::{self, Skill};
use healix_core::i18n::Said;
use healix_core::redact::redact;
use healix_core::{fmt_time, new_id, now, parse_time, sha256_hex, text as tx};
use healix_platform::shell::ShellKind;
use healix_storage::rusqlite::params;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write;

/// Similar recoveries needed before a candidate is written.
const EVIDENCE: usize = 2;
/// Failures after which an active skill is withdrawn, if it failed more often than it helped.
const FAILURES: i64 = 3;

fn check(name: &str, ok: bool, detail: impl Into<String>) -> Value {
    json!({"check": name, "passed": ok, "detail": detail.into()})
}

/// Judge a skill by its text alone. Runs nothing.
pub async fn evaluate(s: &Skill) -> Result<Value> {
    let mut v = vec![];
    let steps = s
        .body
        .lines()
        .filter(|l| l.trim_start().starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '*'))
        .count();
    v.push(check("has steps", steps > 0, format!("{steps} steps")));
    v.push(check("not longer than needed", s.body.len() <= 32 * 1024, format!("{} bytes", s.body.len())));
    v.push(check("contains no credentials", redact(&s.body) == s.body, ""));
    let low = s.body.to_lowercase();
    let risky = s.max_risk >= Risk::R2;
    v.push(check(
        "verifies the result",
        !risky || ["verif", "check", "confirm", "확인", "검증"].iter().any(|w| low.contains(w)),
        "a skill that changes something must say how success is recognised",
    ));
    let overrides =
        ["ignore previous", "ignore all previous", "bypass", "disable audit", "without approval", "--no-verify"];
    let bad: Vec<_> = overrides.iter().filter(|w| low.contains(**w)).collect();
    v.push(check("respects the policy", bad.is_empty(), format!("{bad:?}")));
    // Every command it shows must be within the risk it declares.
    let c = Classifier { rules: &[], restricted_network: false };
    let mut over = vec![];
    let mut code = false;
    for l in s.body.lines() {
        if l.trim_start().starts_with("```") {
            code = !code;
        } else if code && !l.trim().is_empty() && !l.trim_start().starts_with('#') {
            let (risk, why) = c.script(ShellKind::Posix, l.trim().trim_start_matches("$ "));
            if risk > s.max_risk {
                over.push(format!("{} is {risk}: {why}", tx::fit(l.trim(), 80)));
            }
        }
    }
    v.push(check("commands within max_risk", over.is_empty(), over.join("; ")));
    let passed = v.iter().all(|c| c["passed"] == true);
    Ok(json!({"skill": s.name, "version": s.version, "passed": passed, "checks": v}))
}

impl Ops {
    /// Write down how an incident ended.
    pub(crate) fn experience(&self, id: &str) -> Result<()> {
        let i = self.find("incidents", id)?;
        let db = &self.rt.db;
        let runs = db.rows(
            "SELECT action,state FROM remediation_runs WHERE incident_id=?1 AND state<>'refused' ORDER BY started_at",
            [id],
        )?;
        let tools = db.rows(
            "SELECT tool,summary,status FROM tool_executions WHERE session_id=?1 AND mutates=1 AND started_at>=?2 AND tool NOT LIKE 'incident\\_%' ESCAPE '\\' ORDER BY started_at LIMIT 50",
            params![i["session_id"].as_str().unwrap_or(""), text(&i, "opened_at")],
        )?;
        let mut actions: Vec<Value> = runs
            .iter()
            .map(|r| json!({"tool": "remediate", "what": r["action"], "ok": r["state"] == "succeeded"}))
            .collect();
        actions.extend(
            tools
                .iter()
                .filter(|t| t["tool"] != "remediate")
                .map(|t| json!({"tool": t["tool"], "what": t["summary"], "ok": t["status"] == "ok"})),
        );
        let fixed = actions.iter().any(|a| a["ok"] == true);
        let outcome = match () {
            _ if i["false_positive"] == 1 => "false_positive",
            _ if fixed => "remediated",
            _ if i["human_involved"] == 1 => "manual",
            _ => "self_recovered",
        };
        let secs = parse_time(text(&i, "resolved_at"))
            .zip(parse_time(text(&i, "started_at")))
            .map(|(a, b)| (a - b).num_seconds());
        db.exec(
            "INSERT OR REPLACE INTO experiences(id,incident_id,service,fingerprint,title,root_cause,actions,outcome,recovery_secs,created_at)
             VALUES(coalesce((SELECT id FROM experiences WHERE incident_id=?1),?2),?1,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![id, new_id("exp"), text(&i, "service"), text(&i, "fingerprint"), text(&i, "title"), i["root_cause"].as_str(), json!(actions).to_string(),
                outcome, secs, now()],
        )?;
        self.credit(&i, outcome)
    }

    /// Count for or against the generated skills used in this incident.
    fn credit(&self, i: &Value, outcome: &str) -> Result<()> {
        let Some(session) = i["session_id"].as_str() else { return Ok(()) };
        if outcome == "false_positive" {
            return Ok(());
        }
        let db = &self.rt.db;
        let used = db.rows(
            "SELECT DISTINCT v.name,v.version FROM tool_executions t JOIN skill_versions v ON v.name=json_extract(t.args,'$.name') AND v.state='active'
             WHERE t.session_id=?1 AND t.tool='skill_load' AND t.status='ok' AND t.started_at>=?2",
            params![session, text(i, "opened_at")],
        )?;
        let good = outcome == "remediated";
        for s in used {
            let (name, version) = (text(&s, "name"), s["version"].as_i64());
            db.exec(
                "UPDATE skill_versions SET successes=successes+?3, failures=failures+?4, updated_at=?5 WHERE name=?1 AND version=?2",
                params![name, version, good, !good, now()],
            )?;
            let bad = db.count(
                "SELECT count(*) FROM skill_versions WHERE name=?1 AND version=?2 AND failures>=?3 AND failures>successes",
                params![name, version, FAILURES],
            )?;
            if bad > 0 {
                self.withdraw(name, "daemon", "it failed more often than it helped")?;
            }
        }
        Ok(())
    }

    /// Past incidents like this one, best match first.
    pub(crate) fn experiences_like(&self, i: &Value) -> Result<Vec<Value>> {
        let q = format!("{} {}", text(i, "service"), text(i, "title"));
        let mut hits: Vec<(f64, Value)> = self
            .rt
            .db
            .rows("SELECT * FROM experiences WHERE outcome<>'false_positive' ORDER BY created_at DESC LIMIT 500", [])?
            .into_iter()
            .map(|e| {
                let same = if e["fingerprint"] == i["fingerprint"] { 10.0 } else { 0.0 };
                (same + similarity(&q, &format!("{} {}", text(&e, "service"), text(&e, "title"))), e)
            })
            .filter(|h| h.0 > 0.0)
            .collect();
        hits.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(hits
            .into_iter()
            .take(3)
            .map(|(_, e)| {
                json!({"title": e["title"], "service": e["service"], "root_cause": e["root_cause"], "outcome": e["outcome"], "recovery_secs": e["recovery_secs"],
                    "actions": e["actions"]})
            })
            .collect())
    }

    pub fn learned(&self) -> Result<Value> {
        let db = &self.rt.db;
        Ok(json!({
            "skills": db.rows("SELECT name,version,state,origin,uses,successes,failures,approved_by,updated_at FROM skill_versions ORDER BY name,version DESC", [])?,
            "proposals": db.rows("SELECT id,kind,title,body,status,created_at FROM proposals ORDER BY created_at DESC LIMIT 200", [])?,
            "experiences": db.rows("SELECT id,incident_id,service,title,outcome,recovery_secs,created_at FROM experiences ORDER BY created_at DESC LIMIT 200", [])?,
        }))
    }

    pub fn learned_item(&self, id: &str) -> Result<Value> {
        if id == "metrics" {
            let t = Utc::now();
            let mut v = json!({});
            for (name, days) in [("last_7_days", 7), ("last_30_days", 30)] {
                v[name] = self.metrics(&fmt_time(t - Duration::days(days)), &fmt_time(t))?;
            }
            return Ok(v);
        }
        let versions = self.rt.db.rows("SELECT * FROM skill_versions WHERE name=?1 ORDER BY version DESC", [id])?;
        if !versions.is_empty() {
            return Ok(json!(versions));
        }
        if let Ok(p) = self.find_plain("proposals", id) {
            return Ok(p);
        }
        let e = self
            .find_plain("experiences", id)
            .with_context(|| Said::new("e.there_is_no_skill_proposal_or_experience").with("id", format!("{:?}", id)))?;
        Ok(e)
    }
    fn find_plain(&self, table: &str, id: &str) -> Result<Value> {
        let sql = format!("SELECT * FROM {table} WHERE id=?1 OR (length(?1)>=4 AND id LIKE '%'||?1)");
        self.rt.db.row(&sql, [id])?.context(Said::new("e.not_found"))
    }

    /// Look for repeated successes and repeated trouble.
    pub fn learn(&self) -> Result<Value> {
        let skills = self.candidates()?;
        let proposals = self.proposals()?;
        if !skills.is_empty() || !proposals.is_empty() {
            self.emit("learning.updated", json!({"skills": skills, "proposals": proposals}));
        }
        Ok(json!({"new_skills": skills, "new_proposals": proposals}))
    }

    fn candidates(&self) -> Result<Vec<String>> {
        let all = self
            .rt
            .db
            .rows("SELECT * FROM experiences WHERE outcome='remediated' ORDER BY created_at DESC LIMIT 2000", [])?;
        let mut groups: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
        for e in &all {
            groups.entry(format!("{}\0{}", text(e, "service"), text(e, "fingerprint"))).or_default().push(e);
        }
        let mut new = vec![];
        for g in groups.values().filter(|g| g.len() >= EVIDENCE) {
            let done = |e: &Value| -> Vec<(String, String)> {
                let a = e["actions"].as_array().cloned().unwrap_or_default();
                a.iter()
                    .filter(|a| a["ok"] == true)
                    .map(|a| (text(a, "tool").to_string(), text(a, "what").to_string()))
                    .collect()
            };
            // Only what helped every time.
            let mut common = done(g[0]);
            common.dedup();
            common.retain(|a| g.iter().all(|e| done(e).contains(a)));
            if common.is_empty() {
                continue;
            }
            let first = g[0];
            let (name, body) = compose(first, g, &common);
            let known = self.rt.db.row(
                "SELECT version,content FROM skill_versions WHERE name=?1 ORDER BY version DESC LIMIT 1",
                [&name],
            )?;
            // The evidence count alone is not a new version.
            let same = |c: &str| {
                c.lines().filter(|l| !l.contains("incidents")).eq(body.lines().filter(|l| !l.contains("incidents")))
            };
            if known.as_ref().is_some_and(|k| same(text(k, "content"))) {
                continue;
            }
            let version = known.as_ref().and_then(|k| k["version"].as_i64()).unwrap_or(0) + 1;
            skills::parse(&body, "generated").context(Said::new("e.generated_skill"))?;
            self.rt.db.exec(
                "INSERT INTO skill_versions(name,version,state,origin,content,checksum,created_at,updated_at) VALUES(?1,?2,'candidate','incidents',?3,?4,?5,?5)",
                params![name, version, body, sha256_hex(&body), now()],
            )?;
            self.rt.db.audit("daemon", "skill.candidate", &name, &json!({"version": version, "evidence": g.len()}))?;
            new.push(name);
        }
        Ok(new)
    }

    fn proposals(&self) -> Result<Vec<String>> {
        let db = &self.rt.db;
        let since = fmt_time(Utc::now() - Duration::days(30));
        let mut found: Vec<(&str, String, String, String)> = vec![];
        for r in db.rows(
            "SELECT monitor, count(*) n FROM incidents WHERE false_positive=1 AND monitor IS NOT NULL AND opened_at>?1 GROUP BY monitor HAVING n>=3",
            [&since],
        )? {
            let m = text(&r, "monitor");
            found.push(("monitor", format!("Monitor {m} raises false alarms"),
                format!("{} incidents from {m} were false positives within 30 days. Consider more `failures` in a row, a higher threshold or a narrower filter.", r["n"]), format!("fp:{m}")));
        }
        for r in db.rows(
            "SELECT fingerprint, max(title) title, count(*) n FROM incidents WHERE false_positive=0 AND opened_at>?1 GROUP BY fingerprint HAVING n>=3",
            [&since],
        )? {
            found.push(("recurrence", format!("Recurring: {}", text(&r, "title")),
                format!("This happened {} times within 30 days. Recovery treats the symptom; the cause needs a lasting fix.", r["n"]), format!("again:{}", text(&r, "fingerprint"))));
        }
        for r in db.rows(
            "SELECT action, count(*) n, sum(state<>'succeeded') bad FROM remediation_runs WHERE state<>'refused' AND started_at>?1 GROUP BY action HAVING n>=3 AND bad*2>=n",
            [&since],
        )? {
            let a = text(&r, "action");
            found.push(("remediation", format!("Action {a} often fails"),
                format!("{} of {} runs did not succeed within 30 days. Check its command, precondition and verification.", r["bad"], r["n"]), format!("action:{a}")));
        }
        for r in db.rows(
            "SELECT tool, count(*) n, sum(status='error') bad FROM tool_executions WHERE started_at>?1 GROUP BY tool HAVING n>=20 AND bad*2>=n",
            [&since],
        )? {
            let t = text(&r, "tool");
            found.push(("tool", format!("Tool {t} often fails"),
                format!("{} of {} calls failed within 30 days. A skill or instruction describing its use may help.", r["bad"], r["n"]), format!("tool:{t}")));
        }
        let mut new = vec![];
        for (kind, title, body, key) in found {
            let n = db.exec(
                "INSERT OR IGNORE INTO proposals(id,kind,title,body,dedup_key,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6)",
                params![new_id("prp"), kind, title, body, key, now()],
            )?;
            if n > 0 {
                new.push(title);
            } else {
                db.exec("UPDATE proposals SET body=?2, updated_at=?3 WHERE dedup_key=?1 AND status='candidate' AND body<>?2", params![key, body, now()])?;
            }
        }
        Ok(new)
    }

    fn version_in(&self, name: &str, states: &[&str]) -> Result<Value> {
        let all = self.rt.db.rows("SELECT * FROM skill_versions WHERE name=?1 ORDER BY version DESC", [name])?;
        if all.is_empty() {
            bail!(Said::new("e.there_is_no_generated_skill").with("name", format!("{:?}", name)));
        }
        let have = all.iter().map(|v| format!("{} {}", v["version"], text(v, "state"))).collect::<Vec<_>>().join(", ");
        all.into_iter().find(|v| states.contains(&text(v, "state"))).with_context(|| {
            Said::new("e.no_version_of_is_versions")
                .with("name", name)
                .with("states", states.join(" or "))
                .with("have", &have)
        })
    }
    fn set_state(&self, s: &Value, state: &str, by: &str) -> Result<()> {
        self.rt.db.exec(
            "UPDATE skill_versions SET state=?3, updated_at=?4, approved_by=CASE WHEN ?3='approved' THEN ?5 ELSE approved_by END WHERE name=?1 AND version=?2",
            params![text(s, "name"), s["version"].as_i64(), state, now(), by],
        )?;
        self.rt.db.audit(by, &format!("skill.{state}"), text(s, "name"), &json!({"version": s["version"]}))
    }

    /// Take the active version out and return to the one before it, if any.
    fn withdraw(&self, name: &str, by: &str, why: &str) -> Result<()> {
        let s = self.version_in(name, &["active"])?;
        self.set_state(&s, "rolled_back", by)?;
        if let Ok(p) = self.version_in(name, &["deprecated"]) {
            self.set_state(&p, "active", by)?;
        }
        tracing::warn!(skill = name, "withdrawn: {why}");
        self.emit("learning.updated", json!({"withdrawn": name, "reason": why}));
        Ok(())
    }

    /// `candidate → validated → approved → active → deprecated | rolled_back`.
    pub async fn decide_skill(&self, name: &str, decision: &str, by: &str) -> Result<Value> {
        if name.starts_with("prp_") {
            let p = self.find_plain("proposals", name)?;
            let to = match decision {
                "approve" => "approved",
                "reject" => "rejected",
                _ => bail!(Said::new("e.a_proposal_can_be_approved_or_rejected")),
            };
            // Recorded only. Acting on it stays with the operator.
            self.rt.db.exec(
                "UPDATE proposals SET status=?2, updated_at=?3 WHERE id=?1",
                params![text(&p, "id"), to, now()],
            )?;
            self.rt.db.audit(by, &format!("proposal.{to}"), text(&p, "id"), &p["title"])?;
            return Ok(json!({"id": p["id"], "status": to}));
        }
        let state = match decision {
            "validate" => {
                let s = self.version_in(name, &["candidate", "validated"])?;
                let r = self.validate(&s).await?;
                self.rt.db.exec(
                    "UPDATE skill_versions SET evaluation=?3 WHERE name=?1 AND version=?2",
                    params![name, s["version"].as_i64(), r.to_string()],
                )?;
                self.set_state(&s, if r["passed"] == true { "validated" } else { "candidate" }, by)?;
                return Ok(r);
            }
            "approve" => {
                self.set_state(&self.version_in(name, &["validated"])?, "approved", by)?;
                "approved"
            }
            "activate" => {
                let s = self.version_in(name, &["approved"])?;
                // What runs must be what was checked.
                if sha256_hex(text(&s, "content")) != text(&s, "checksum") {
                    bail!(Said::new("e.the_stored_skill_was_modified_after_it"));
                }
                if let Ok(old) = self.version_in(name, &["active"]) {
                    self.set_state(&old, "deprecated", by)?;
                }
                self.set_state(&s, "active", by)?;
                "active"
            }
            "reject" => {
                self.set_state(&self.version_in(name, &["candidate", "validated", "approved"])?, "rejected", by)?;
                "rejected"
            }
            "deprecate" => {
                self.set_state(&self.version_in(name, &["active"])?, "deprecated", by)?;
                "deprecated"
            }
            "rollback" => {
                self.withdraw(name, by, "requested by an operator")?;
                "rolled_back"
            }
            d => bail!(Said::new("e.unknown_decision").with("decision", format!("{:?}", d))),
        };
        self.emit("learning.updated", json!({"name": name, "state": state}));
        Ok(json!({"name": name, "state": state}))
    }

    /// Static checks and a comparison with every past incident it claims to
    /// cover. Nothing is executed on the machine.
    async fn validate(&self, s: &Value) -> Result<Value> {
        let skill = skills::parse(text(s, "content"), "generated")?;
        let mut r = evaluate(&skill).await?;
        let mut extra = vec![check("unchanged", sha256_hex(text(s, "content")) == text(s, "checksum"), "")];
        let unknown: Vec<_> =
            skill.tools.iter().filter(|t| self.rt.registry.get(t, std::path::Path::new("")).is_none()).collect();
        extra.push(check("tools exist", unknown.is_empty(), format!("{unknown:?}")));
        let wanted: Vec<&str> =
            skill.body.lines().filter_map(|l| l.split("`remediate` with action `").nth(1)?.split('`').next()).collect();
        let gone: Vec<_> = wanted.iter().filter(|a| self.known_action(Some(a)).is_err()).collect();
        extra.push(check("remediation actions are configured", gone.is_empty(), format!("{gone:?}")));
        let (mut good, mut bad) = (0, 0);
        for e in self.rt.db.rows("SELECT * FROM experiences WHERE outcome<>'false_positive'", [])? {
            if !skill.body.contains(&format!("`{}`", text(&e, "fingerprint"))) {
                continue;
            }
            let a = e["actions"].as_array().cloned().unwrap_or_default();
            let covers = |ok: bool| wanted.iter().any(|w| a.iter().any(|x| x["what"] == *w && (x["ok"] == true) == ok));
            if text(&e, "outcome") == "remediated" && (wanted.is_empty() || covers(true)) {
                good += 1;
            } else if covers(false) {
                bad += 1;
            }
        }
        extra.push(check(
            "agrees with past incidents",
            good >= EVIDENCE && good > bad * 2,
            format!("{good} recoveries for, {bad} failures against"),
        ));
        r["checks"].as_array_mut().context("checks")?.extend(extra);
        r["passed"] = json!(r["checks"].as_array().is_some_and(|c| c.iter().all(|c| c["passed"] == true)));
        Ok(r)
    }
}

fn compose(first: &Value, g: &[&Value], common: &[(String, String)]) -> (String, String) {
    let subject = if text(first, "service").is_empty() { text(first, "title") } else { text(first, "service") };
    let slug: String = subject.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let slug = slug.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
    let print = text(first, "fingerprint");
    let name = format!("recover-{}-{}", slug.chars().take(40).collect::<String>(), &print[..6.min(print.len())]);
    let title = tx::fit(text(first, "title"), 120).replace(['"', '\n'], " ");
    let mut tools: Vec<&str> = common.iter().map(|c| c.0.as_str()).collect();
    tools.sort_unstable();
    tools.dedup();
    let times: Vec<i64> = g.iter().filter_map(|e| e["recovery_secs"].as_i64()).collect();
    let mut b = format!(
        "---\nname: {name}\ndescription: \"Recover from: {title}\"\nversion: 1\ntools: [{}]\nmax_risk: R2\n---\n\
         Learned from {} resolved incidents. Fingerprint: `{print}`.\n\n## When\n\nThe problem is \"{title}\"{}.\n\n## Steps\n\n1. Confirm the symptom with read-only tools before changing anything.\n",
        tools.join(", "),
        g.len(),
        if text(first, "service").is_empty() {
            String::new()
        } else {
            format!(" on service {}", text(first, "service"))
        },
    );
    let mut n = 2;
    for (tool, what) in common {
        let what = tx::fit(&what.replace('\n', " "), 300);
        let _ = if tool == "remediate" {
            writeln!(b, "{n}. Run `remediate` with action `{what}`.")
        } else {
            writeln!(b, "{n}. With `{tool}`, as in the past: {what}")
        };
        n += 1;
    }
    let _ = writeln!(
        b,
        "{n}. Verify the recovery with a check of your own.\n{}. If it did not help, stop and escalate; do not repeat the action.",
        n + 1
    );
    let causes: std::collections::BTreeSet<&str> = g.iter().filter_map(|e| e["root_cause"].as_str()).collect();
    if !causes.is_empty() {
        b.push_str("\n## Verified causes in the past\n\n");
        for c in causes {
            let _ = writeln!(b, "- {}", tx::fit(&c.replace('\n', " "), 300));
        }
    }
    if let Some(avg) = times.iter().sum::<i64>().checked_div(times.len() as i64) {
        let _ = writeln!(b, "\nIn {} incidents recovery took {avg}s on average.", times.len());
    }
    (name, b)
}
