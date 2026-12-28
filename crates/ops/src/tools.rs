//! Operations as tools of the agent. The same functions serve operators; here
//! the policy judges each call first.
use crate::check::Check;
use crate::{Maker, Ops, incident, maker, notify, text};
use anyhow::{Context, Result, bail};
use healix_agent::policy::{Assessment, Risk};
use healix_agent::tool::{Tool, ToolCtx, ToolOutput, s};
use healix_agent::tools::{assess_exec, assess_shell};
use serde_json::{Value, json};
use std::sync::{Arc, Weak};

/// What a monitor would do every time it runs, as the call of a tool that does
/// the same.
fn assess_check(check: &Value, c: &ToolCtx) -> (&'static str, Assessment) {
    let parsed: Result<Check, _> = serde_json::from_value(check.clone());
    let argv = |v: &[String], cwd: &str| {
        let mut a = json!({"program": v.first().cloned().unwrap_or_default(), "args": v.get(1..).unwrap_or_default()});
        if !cwd.is_empty() {
            a["cwd"] = json!(cwd);
        }
        ("exec", from_there(assess_exec(&a, c), cwd, c))
    };
    let network = |address: &str, host: Option<String>, sends: bool| {
        let a = Assessment::new(if sends { Risk::R3 } else { Risk::R1 }, address);
        let a = if sends { a.because("sends data to another system") } else { a };
        let tool = if sends { "http_request" } else { "web_fetch" };
        (tool, a.target(host.unwrap_or_default().trim_matches(['[', ']'])))
    };
    let host = |url: &str| reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(String::from));
    match parsed {
        Ok(Check::Command { command, shell, cwd }) => {
            if shell.is_empty() {
                return argv(&command, &cwd);
            }
            let mut a = json!({"command": shell});
            if !cwd.is_empty() {
                a["cwd"] = json!(cwd);
            }
            ("shell", from_there(assess_shell(&a, c), &cwd, c))
        }
        Ok(Check::Stream { command, cwd, .. }) => argv(&command, &cwd),
        Ok(Check::File { path } | Check::Log { path }) => {
            let p = path.to_string_lossy();
            ("read", Assessment::new(Risk::R0, p.clone()).reads(c.path(&p)))
        }
        Ok(Check::Agent { cwd, .. }) => (
            "monitor_create",
            elsewhere(Assessment::new(Risk::R2, "agent prompt").because("starts the agent unattended"), &cwd, c),
        ),
        Ok(Check::Http { url, .. }) => network(&url, host(&url), false),
        Ok(Check::Websocket { url, send, .. }) => network(&url, host(&url), send.is_some()),
        Ok(Check::Tcp { address }) => network(&address, address.rsplit_once(':').map(|a| a.0.into()), false),
        Ok(k) => ("monitor_create", Assessment::new(Risk::R0, k.target())),
        // Refused when it runs; nothing to judge.
        Err(_) => ("monitor_create", Assessment::new(Risk::R1, "invalid check")),
    }
}

/// A rule that allows a command counts only where it was made for.
fn from_there(a: Assessment, cwd: &str, c: &ToolCtx) -> Assessment {
    Assessment { cwd: Some(cwd).filter(|d| !d.is_empty()).map(|d| c.path(d)), ..a }
}

/// Another directory has other rules, or none.
fn elsewhere(a: Assessment, cwd: &str, c: &ToolCtx) -> Assessment {
    if cwd.is_empty() || maker::same_dir(&c.path(cwd), &c.session.workspace) {
        return a;
    }
    Assessment { risk: a.risk.max(Risk::R3), ..a.because("starts the agent in another directory") }
}

fn assess_monitor(a: &Value, c: &ToolCtx, verb: &str) -> Assessment {
    let mut r = Assessment::new(Risk::R1, "");
    if a["check"].is_object() {
        let (tool, inner) = assess_check(&a["check"], c);
        r.risk = r.risk.max(inner.risk);
        r.summary = inner.summary.clone();
        r.reason = inner.reason.clone();
        // It also runs under the rules for the tool that does the same.
        if !matches!(tool, "monitor_create") {
            r.inner = Some(Box::new((tool.into(), inner)));
        }
    }
    if a["remediate"].is_string() || a["on_event"] == "investigate" {
        r.risk = r.risk.max(Risk::R2);
        r.reason = "leads to unattended work".into();
    }
    r.summary = format!("{verb} monitor {}: {}", s(a, "name"), r.summary);
    // Allowing one monitor says nothing about the next.
    r.scope = None;
    r.mutating(true)
}

fn assess_schedule(a: &Value, c: &ToolCtx, verb: &str) -> Assessment {
    let action = &a["action"];
    let risk = if action["type"] == "report" { Risk::R1 } else { Risk::R2 };
    let r = Assessment::new(risk, format!("{verb} {}: {action}", s(a, "name"))).because("runs unattended");
    elsewhere(r, s(action, "cwd"), c).mutating(true)
}

/// The model must not claim that something runs when nothing runs it.
fn stored(o: &Ops, v: &Value) -> ToolOutput {
    let mut out = ToolOutput::json(v);
    if !o.active.load(std::sync::atomic::Ordering::Relaxed) {
        out.text.push_str("\n\nStored. Monitors and schedules run only in the daemon; this session is not part of one. Tell the operator to run `healix daemon start` unless it is running already.");
    }
    out
}

pub(crate) fn register(ops: &Arc<Ops>) {
    let r = &ops.rt.registry;
    let weak = Arc::downgrade(ops);
    let ops = || weak.clone();
    fn up(w: &Weak<Ops>) -> Result<Arc<Ops>> {
        w.upgrade().context("operations are not available")
    }
    let string = json!({"type": "string"});
    let name = json!({"name": {"type": "string", "minLength": 1}});
    let severity = json!({"type": "string", "enum": ["P0", "P1", "P2", "P3", "P4"]});
    let check = json!({"type": "object", "description":
        "One of {type:command, command:[argv] or shell:\"script\"} fails on a non-zero exit or a line matching `filter`; {type:stream, command:[argv], silent_secs?}; \
         {type:process, process, min?}; {type:file, path}; {type:log, path}; {type:http, url, status?, contains?}; {type:tcp, address:\"host:port\"}; \
         {type:websocket, url, send?, contains?, stream?}; {type:resources, cpu?, memory?, disk?} with percentages; {type:agent, prompt} costs tokens on every run",
        "properties": {"type": string}, "required": ["type"]});
    let monitor = json!({
        "check": check, "description?": string, "interval_secs?": {"type": "integer", "minimum": 1}, "timeout_secs?": {"type": "integer", "minimum": 1},
        "filter?": {"type": "string", "description": "Regular expression of lines that matter"}, "exclude?": string,
        "failures?": {"type": "integer", "minimum": 1, "description": "Failures in a row before it is a problem"}, "severity?": severity,
        "cooldown_secs?": {"type": "integer", "minimum": 0}, "service?": string,
        "on_event?": {"type": "string", "enum": ["record", "notify", "incident", "investigate"]},
        "remediate?": {"type": "string", "description": "Name of a configured remediation action"},
        "max_runs?": {"type": "integer", "minimum": 1}, "expires_at?": string});
    let with = |base: &Value, more: &Value| {
        let mut v = base.clone();
        v.as_object_mut().expect("object").extend(more.as_object().expect("object").clone());
        v
    };
    let mut optional = json!({});
    for (k, v) in monitor.as_object().expect("object") {
        optional[format!("{}?", k.trim_end_matches('?'))] = v.clone();
    }

    let w = ops();
    r.add(
        Tool::new(
            "monitoring",
            "monitor_create",
            "Watch something from now on, also after this session. It runs without a model until something happens.",
            with(&name, &monitor),
        )
        .assess(|a, c| assess_monitor(a, c, "create"))
        .output("JSON monitor")
        .run(move |a, c| {
            let w = w.clone();
            async move {
                let o = up(&w)?;
                let v = o.create_monitor_as(&a, &c.actor(), Some(&c.session.id), Some(Maker::of(&c)))?;
                Ok(stored(&o, &v))
            }
        }),
    );
    let (w, of) = (ops(), ops());
    r.add(
        Tool::new("monitoring", "monitor_update", "Change fields of a monitor.", with(&name, &optional))
            .assess(move |a, c| {
                // Everything that it does then, and not only what changes.
                let all = of.upgrade().and_then(|o| o.changed_monitor(s(a, "name"), a, &c.actor()));
                let mut r = assess_monitor(all.as_ref().unwrap_or(a), c, "change");
                r.risk = r.risk.max(Risk::R2);
                r
            })
            .output("JSON monitor")
            .run(move |a, c| {
                let w = w.clone();
                async move {
                    let v = up(&w)?.update_monitor_as(s(&a, "name"), &a, &c.actor(), Some(Maker::of(&c)))?;
                    Ok(ToolOutput::json(&v))
                }
            }),
    );
    let w = ops();
    r.add(Tool::new("monitoring", "monitor_list", "List monitors with their health.", json!({})).output("JSON array").run(move |_, _| {
        let w = w.clone();
        async move {
            let v: Vec<Value> = up(&w)?
                .monitors()?
                .iter()
                .map(|m| json!({"name": m["name"], "type": m["type"], "target": m["target"], "health": m["health"], "summary": m["summary"], "last_run_at": m["last_run_at"]}))
                .collect();
            Ok(ToolOutput { untrusted: true, ..ToolOutput::json(&v) })
        }
    }));
    let w = ops();
    r.add(
        Tool::new("monitoring", "monitor_status", "Definition, state and last output of one monitor.", name.clone())
            .output("JSON")
            .run(move |a, _| {
                let w = w.clone();
                async move { Ok(ToolOutput { untrusted: true, ..ToolOutput::json(&up(&w)?.monitor(s(&a, "name"))?) }) }
            }),
    );
    let w = ops();
    r.add(
        Tool::new(
            "monitoring",
            "monitor_logs",
            "Recent events of a monitor, newest first.",
            with(&name, &json!({"limit?": {"type": "integer", "minimum": 1, "maximum": 500}})),
        )
        .output("JSON array")
        .run(move |a, _| {
            let w = w.clone();
            async move {
                Ok(ToolOutput {
                    untrusted: true,
                    ..ToolOutput::json(
                        &up(&w)?.monitor_events(s(&a, "name"), a["limit"].as_u64().unwrap_or(50) as usize)?,
                    )
                })
            }
        }),
    );
    let w = ops();
    r.add(
        Tool::new(
            "monitoring",
            "monitor_stop",
            "Stop a monitor. `remove` also deletes its definition.",
            with(&name, &json!({"remove?": {"type": "boolean"}})),
        )
        .assess(|a, _| {
            Assessment::new(Risk::R2, format!("stop monitor {}", s(a, "name")))
                .because("something will no longer be watched")
        })
        .run(move |a, c| {
            let w = w.clone();
            async move {
                let o = up(&w)?;
                let v = if a["remove"] == true {
                    o.remove_monitor(s(&a, "name"), &c.actor())?
                } else {
                    o.enable_monitor(s(&a, "name"), false, &c.actor())?
                };
                Ok(ToolOutput::json(&json!({"name": v["name"], "stopped": true})))
            }
        }),
    );

    let when = json!({"type": "object", "description": "One of {cron:\"0 9 * * 1-5\"}, {every_secs:3600}, {at:\"2030-01-31T09:00:00+09:00\"}"});
    let action = json!({"type": "object", "description": "{type:prompt, prompt, session?, cwd?} or {type:report, kind:daily|weekly|monthly|resources|activity} or {type:remediation, action}",
        "properties": {"type": {"type": "string", "enum": ["prompt", "report", "remediation"]}}, "required": ["type"]});
    let assess = |a: &Value, c: &ToolCtx| assess_schedule(a, c, "schedule");
    let schedule = json!({"when": when, "action": action, "timezone?": {"type": "string", "description": "IANA name; UTC by default"},
        "misfire?": {"type": "string", "enum": ["skip", "once"]}, "retries?": {"type": "integer", "minimum": 0, "maximum": 10}, "expires_at?": string});
    let w = ops();
    r.add(
        Tool::new(
            "scheduling",
            "schedule_create",
            "Run something at given times. It continues until removed unless expires_at is given.",
            with(&name, &schedule),
        )
        .assess(assess)
        .output("JSON schedule")
        .run(move |a, c| {
            let w = w.clone();
            async move {
                let o = up(&w)?;
                let v = o.create_schedule_as(&a, &c.actor(), Some(Maker::of(&c)))?;
                Ok(stored(&o, &v))
            }
        }),
    );
    let w = ops();
    r.add(
        Tool::new(
            "scheduling",
            "schedule_update",
            "Replace the definition of a schedule, or switch it on or off.",
            with(&name, &json!({"spec?": {"type": "object"}, "enabled?": {"type": "boolean"}})),
        )
        .assess(|a, c| {
            let mut r = assess_schedule(&a["spec"], c, "change schedule");
            r.risk = r.risk.max(Risk::R2);
            r.summary = format!("change schedule {}: {}", s(a, "name"), a["spec"]["action"]);
            r
        })
        .run(move |a, c| {
            let w = w.clone();
            async move {
                let (o, n, by) = (up(&w)?, s(&a, "name"), c.actor());
                let mut v = Value::Null;
                if a["spec"].is_object() {
                    v = o.update_schedule_as(n, &a["spec"], &by, Some(Maker::of(&c)))?;
                }
                if let Some(on) = a["enabled"].as_bool() {
                    v = o.enable_schedule_as(n, on, &by, Some(Maker::of(&c)))?;
                }
                if v.is_null() {
                    bail!("give spec or enabled");
                }
                Ok(ToolOutput::json(&v))
            }
        }),
    );
    let w = ops();
    r.add(
        Tool::new("scheduling", "schedule_list", "List schedules with their next and last run.", json!({}))
            .output("JSON array")
            .run(move |_, _| {
                let w = w.clone();
                async move { Ok(ToolOutput::json(&up(&w)?.schedules()?)) }
            }),
    );
    let w = ops();
    r.add(
        Tool::new("scheduling", "schedule_delete", "Delete a schedule.", name.clone())
            .assess(|a, _| Assessment::new(Risk::R2, format!("delete schedule {}", s(a, "name"))))
            .run(move |a, c| {
                let w = w.clone();
                async move { Ok(ToolOutput::json(&up(&w)?.remove_schedule(s(&a, "name"), &c.actor())?)) }
            }),
    );

    let id = json!({"id": string});
    let w = ops();
    r.add(
        Tool::new("incidents", "incident_create", "Open an incident for a problem you found. A repeated one is counted, not duplicated.",
            json!({"title": {"type": "string", "minLength": 1}, "severity": severity, "service?": string, "description?": string}))
        .assess(|a, _| Assessment::new(Risk::R1, format!("incident_create {}", s(a, "title"))).lasting())
        .output("JSON incident")
        .run(move |a, c| {
            let w = w.clone();
            async move {
                let o: incident::Open = serde_json::from_value(a)?;
                Ok(ToolOutput::json(&up(&w)?.open_incident(o, &c.actor())?))
            }
        }),
    );
    let w = ops();
    r.add(
        Tool::new("incidents", "incident_update", "Record progress: a hypothesis with its evidence, a plan, a note or a new status.",
            json!({"id": string, "status?": {"type": "string", "enum": ["investigating", "mitigating", "monitoring"]}, "hypothesis?": string,
                "confidence?": {"type": "number", "minimum": 0, "maximum": 1}, "evidence?": string, "plan?": string, "note?": string}))
        .assess(|a, _| Assessment::new(Risk::R1, format!("incident_update {}", s(a, "id"))).lasting())
        .run(move |a, c| {
            let w = w.clone();
            async move {
                up(&w)?.agent_update(s(&a, "id"), &c.actor(), &a)?;
                Ok(ToolOutput::text("Recorded."))
            }
        }),
    );
    let w = ops();
    r.add(
        Tool::new(
            "incidents",
            "incident_search",
            "Search current and past incidents. With `id`, show one with its timeline.",
            json!({"query?": string, "id?": string}),
        )
        .output("JSON")
        .run(move |a, _| {
            let w = w.clone();
            async move {
                let o = up(&w)?;
                let v = match (s(&a, "id"), s(&a, "query")) {
                    ("", "") => json!(o.incidents(false, None)?),
                    ("", q) => json!(o.search_incidents(q, 10)?),
                    (i, _) => o.incident(i)?,
                };
                Ok(ToolOutput { untrusted: true, ..ToolOutput::json(&v) })
            }
        }),
    );
    let w = ops();
    r.add(
        Tool::new("incidents", "incident_resolve", "Close an incident after verifying the recovery. Give `cause` only if the evidence proves it.",
            with(&id, &json!({"note": {"type": "string", "minLength": 1}, "cause?": string, "false_positive?": {"type": "boolean"}})))
        .assess(|a, _| Assessment::new(Risk::R1, format!("incident_resolve {}", s(a, "id"))).lasting())
        .run(move |a, c| {
            let w = w.clone();
            async move {
                let o = up(&w)?;
                // A monitor that still sees the problem knows better.
                let i = o.incident(s(&a, "id"))?;
                if a["false_positive"] != true
                    && let Some(m) = i["monitor"].as_str()
                    && let Ok(m) = o.monitor(m)
                    && m["health"] == "firing"
                {
                    bail!("monitor {} still reports the problem: {}", text(&m, "name"), text(&m, "summary"));
                }
                o.resolve(s(&a, "id"), &c.actor(), &a)?;
                Ok(ToolOutput::text("Resolved."))
            }
        }),
    );
    let w = ops();
    r.add(
        Tool::new(
            "incidents",
            "remediate",
            "Run a remediation action configured by the operator, with its precondition, verification and rollback.",
            json!({"action": {"type": "string", "minLength": 1}, "incident?": string}),
        )
        .assess(|a, _| {
            Assessment::new(Risk::R2, format!("remediate {}", s(a, "action")))
                .because("approved by the operator in the configuration")
                .scope(format!("remediate:{}", s(a, "action")))
        })
        .timeout(3600)
        .output("JSON run with its state")
        .run(move |a, c| {
            let w = w.clone();
            async move {
                let i = a["incident"].as_str().map(String::from).or(c.session.incident.clone());
                let v = up(&w)?.remediate_as(s(&a, "action"), i.as_deref(), &c.actor(), Some(&Maker::of(&c))).await?;
                let ok = v["state"] == "succeeded";
                Ok(ToolOutput { untrusted: true, ..ToolOutput::json(&v) }.error(!ok))
            }
        }),
    );
    let w = ops();
    r.add(
        Tool::new("reporting", "notify", "Send a message to the operator's notification channels.",
            json!({"title": {"type": "string", "minLength": 1, "maxLength": 200}, "body?": {"type": "string", "maxLength": 4000}, "severity?": severity}))
        .assess(|a, _| Assessment::new(Risk::R1, format!("notify: {}", s(a, "title"))).mutating(true))
        .run(move |a, c| {
            let w = w.clone();
            async move {
                let o = up(&w)?;
                if o.rt.config.notifications.channels.values().all(|c| !c.enabled) {
                    bail!("no notification channel is configured");
                }
                o.notify(notify::Message {
                    severity: crate::monitor::severity(a["severity"].as_str().unwrap_or("P3")),
                    title: ("notify.agent", vec![("title", s(&a, "title").into())]),
                    body: s(&a, "body").into(),
                    dedup: format!("agent:{}:{}", c.session.id, s(&a, "title")),
                    ..Default::default()
                });
                Ok(ToolOutput::text("Queued for delivery."))
            }
        }),
    );
    let w = ops();
    r.add(
        Tool::new("reporting", "report_generate", "Write a report from stored operational data.",
            json!({"kind": {"type": "string", "enum": crate::report::KINDS}, "incident?": string, "from?": string, "to?": string, "language?": {"type": "string", "enum": ["en", "ko"]}}))
        .assess(|_, _| Assessment::new(Risk::R1, "report_generate").lasting())
        .timeout(120)
        .output("Markdown")
        .run(move |a, _| {
            let w = w.clone();
            async move {
                let v = up(&w)?.generate(&a).await?;
                Ok(ToolOutput::external(format!("Stored as {}\n\n{}", text(&v, "id"), text(&v, "content"))))
            }
        }),
    );
}
