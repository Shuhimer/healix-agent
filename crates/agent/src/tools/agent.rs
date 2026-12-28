use crate::policy::{Assessment, Risk};
use crate::steps::THIS;
use crate::subagent::Who;
use crate::tool::{Tool, ToolCtx, ToolOutput, opt, s};
use crate::ui::AgentEvent;
use crate::{memory, runtime};
use anyhow::{Context, bail};
use healix_core::{new_id, now, redact::redact};
use healix_storage::rusqlite::params;
use serde_json::json;
use std::time::Duration;

/// Fails if `id`, taken for that of a process, is a subagent of this session.
/// Of others it says nothing, so that nobody learns of them.
pub(super) fn no_process(c: &ToolCtx, id: &str) -> anyhow::Result<()> {
    if c.rt.subagents.own(&c.rt, &c.session, id).is_ok() {
        bail!("{id:?} is a subagent, not a process. Use agent_status for it, or agent_cancel to stop it.");
    }
    Ok(())
}

pub fn tools() -> Vec<Tool> {
    let string = json!({"type": "string"});
    let id = json!({"id": {"type": "string"}});
    vec![
        Tool::new(
            "tasks", "task_create",
            "Note one step of the current work. The operator sees the steps as a list. For work of three or more parts, \
             before you begin and in the order of the work; not for small tasks. The title is a few words in the \
             operator's language.",
            json!({"title": {"type": "string", "minLength": 1}, "description?": string}),
        )
        .core()
        .in_order()
        .output("JSON with the id of the step")
        .run(|a, c| async move {
            let id = new_id("task");
            c.rt.db.exec(
                "INSERT INTO tasks(id,session_id,title,description,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?5)",
                params![id, c.session.id, redact(s(&a, "title")), redact(s(&a, "description")), now()],
            )?;
            c.ui.event(AgentEvent::StepsChanged);
            Ok(ToolOutput::json(&json!({"id": id, "status": "pending"})))
        }),
        Tool::new(
            "tasks", "task_update",
            "Change the status or result of a step. Set `in_progress` when you begin it and `completed` as soon as it is \
             done, so that exactly one step is in progress while you work. Set `cancelled` when it is no longer needed.",
            json!({"id": string, "status?": {"type": "string", "enum": ["pending", "in_progress", "completed", "failed", "blocked", "cancelled"]}, "result?": string}),
        )
        .core()
        .in_order()
        .run(|a, c| async move {
            let n = c.rt.db.exec(
                &format!("UPDATE tasks SET status=coalesce(?3,status), result=coalesce(?4,result), updated_at=?5 WHERE {THIS}"),
                params![s(&a, "id"), c.session.id, opt(&a, "status"), opt(&a, "result").map(redact), now()],
            )?;
            if n == 0 {
                bail!("no step {:?} in this session", s(&a, "id"));
            }
            c.ui.event(AgentEvent::StepsChanged);
            Ok(ToolOutput::text("Updated."))
        }),
        Tool::new("tasks", "task_get", "Show one step.", id.clone()).output("JSON").run(|a, c| async move {
            let t = c.rt.db.row(
                &format!("SELECT id,session_id,title,description,status,result,created_at,updated_at FROM tasks WHERE {THIS}"),
                params![s(&a, "id"), c.session.id],
            )?;
            Ok(ToolOutput::json(&t.context("no such step")?))
        }),
        Tool::new("tasks", "task_list", "List the steps of this session with their ids.", json!({})).core().output("JSON array").run(|_, c| async move {
            Ok(ToolOutput::json(&c.rt.db.rows("SELECT id,title,status,result FROM tasks WHERE session_id=?1 AND rewound IS NULL ORDER BY created_at,rowid", [&c.session.id])?))
        }),
        Tool::new(
            "agents", "agent_spawn",
            "Start a subagent on an independent task. It has its own context, so give it everything it needs to know. Without wait you are told its result when it has finished; do not keep asking. Set read_only if it must not change anything, as in a review.",
            json!({"task": {"type": "string", "minLength": 1}, "agent?": {"type": "string", "description": "Name of one from the list of subagents in your instructions, if one fits"}, "role?": {"type": "string", "description": "Otherwise a short name of its job, e.g. database analysis"}, "read_only?": {"type": "boolean", "description": "It cannot change files or systems, whatever its task says"}, "wait?": {"type": "boolean", "description": "Wait for the result"}}),
        )
        .output("JSON status, including the result if waited for")
        .timeout(3600)
        // The child's own actions are authorized one by one.
        .assess(|a, _| {
            Assessment::new(Risk::R0, crate::tool::summarize("agent_spawn", a)).target(opt(a, "agent").or(opt(a, "role")).unwrap_or("general"))
        })
        .run(|a, c| async move {
            let role = opt(&a, "role").unwrap_or("general");
            let who = Who { agent: opt(&a, "agent"), role, read_only: a["read_only"] == true };
            let (mut st, notes) = c.rt.subagents.spawn(&c.rt, &c.session, c.ui.clone(), who, s(&a, "task"), &c.cancel).await?;
            let mut failed = false;
            if a["wait"] == true {
                st = c.rt.subagents.wait(&st.id, Duration::from_secs(3500), &c.cancel).await?;
                failed = st.state == "failed";
            }
            let ended = st.state != "running";
            c.rt.subagents.told(&c.session, std::slice::from_ref(&st));
            let mut v = json!(st);
            if !notes.is_empty() {
                v["notes"] = json!(notes);
            }
            // What it says is the work of a model on data from anywhere.
            Ok(ToolOutput { untrusted: ended, ..ToolOutput::json(&v).error(failed) })
        }),
        Tool::new(
            "agents", "agent_status", "Status and result of one subagent of this session, or of all.",
            json!({"id?": string, "wait_secs?": {"type": "integer", "minimum": 0, "maximum": 600}}),
        )
        .output("JSON")
        .timeout(620)
        .run(|a, c| async move {
            let (all, one) = match opt(&a, "id") {
                Some(id) => {
                    c.rt.subagents.own(&c.rt, &c.session, id)?;
                    let w = Duration::from_secs(a["wait_secs"].as_u64().unwrap_or(0));
                    (vec![c.rt.subagents.wait(id, w, &c.cancel).await?], true)
                }
                None => (c.rt.subagents.below(&c.rt, &c.session)?, false),
            };
            c.rt.subagents.told(&c.session, &all);
            let untrusted = all.iter().any(|a| a.state != "running");
            let out = if one { ToolOutput::json(&all[0]) } else { ToolOutput::json(&all) };
            Ok(ToolOutput { untrusted, ..out })
        }),
        Tool::new("agents", "agent_message", "Send a subagent further instructions.", json!({"id": string, "message": {"type": "string", "minLength": 1}}))
            .output("JSON status")
            .run(|a, c| async move { Ok(ToolOutput::json(&c.rt.subagents.message(&c.rt, &c.session, c.ui.clone(), s(&a, "id"), s(&a, "message"))?)) }),
        Tool::new("agents", "agent_cancel", "Cancel a subagent.", id.clone())
            .run(|a, c| async move {
                c.rt.subagents.own(&c.rt, &c.session, s(&a, "id"))?;
                c.rt.subagents.give_up(&c.session, s(&a, "id"))?;
                Ok(ToolOutput::text("Cancelled."))
            }),
        Tool::new(
            "discovery", "tool_search", "Find and load tools that are not loaded yet, by name or purpose.",
            json!({"query": {"type": "string", "minLength": 1}}),
        )
        .core()
        .output("loaded tools with their schemas")
        .run(|a, c| async move {
            let mut found = vec![];
            // Several exact names may be requested at once.
            for q in s(&a, "query").split(',') {
                if let Err(e) = c.rt.mcp.wait_for(&c.rt, &c.session, q, &c.cancel).await {
                    return crate::mcp::failed_call(e);
                }
                let q=q.trim().strip_suffix('*').filter(|p|p.starts_with("mcp__") && p.ends_with("__")).unwrap_or(q);
                let hits = c.rt.registry.search(q, 6, &c.session.workspace);
                let exact = hits.first().filter(|t| t.name == q.trim().to_lowercase()).cloned();
                found.extend(exact.map_or(hits, |t| vec![t]));
            }
            found.retain(|t| c.rt.policy.tool_available(&t.name));
            if found.is_empty() {
                return Ok(ToolOutput::text("No matching tools."));
            }
            // Their descriptions and schemas are the words of a server.
            let untrusted = found.iter().any(|t| t.name.starts_with("mcp__"));
            let mut live = c.session.live();
            let mut out = String::from("Loaded, callable from now on:\n");
            for t in found {
                live.activated.insert(t.name.clone());
                out.push_str(&format!("- {}: {}\n  {}\n", t.name, t.description, t.schema));
            }
            Ok(ToolOutput { untrusted, ..ToolOutput::text(out) })
        }),
        Tool::new(
            "memory", crate::context::RECALL,
            "Find or read the original text of this conversation, also of parts that were compacted. With `query`, passages \
             that contain all of its words, newest first. With `from`, complete messages from that number on.",
            json!({"query?": {"type": "string", "minLength": 1}, "from?": {"type": "integer", "minimum": 0},
                   "count?": {"type": "integer", "minimum": 1, "maximum": 20}}),
        )
        .core()
        .output("messages with their numbers")
        .run(|a, c| async move {
            let count = a["count"].as_u64().map(|n| n as usize);
            let all = c.rt.sessions.history(&c.session.id)?;
            Ok(ToolOutput::external(crate::context::recall(&all, opt(&a, "query"), a["from"].as_i64(), count)?))
        }),
        Tool::new(
            "interaction", "ask_user", "Ask the operator a question when their decision is required to continue.",
            json!({"question": {"type": "string", "minLength": 1}, "options?": {"type": "array", "items": string}}),
        )
        .core()
        // There is one open question in a session. A second would replace it.
        .in_order()
        .timeout(3600)
        .output("the answer")
        .run(|a, c| async move {
            let options = crate::tool::strings(&a, "options");
            let r = tokio::select! {
                r = c.ui.ask(s(&a, "question"), &options) => r,
                _ = c.cancel.cancelled() => bail!("cancelled"),
            };
            Ok(match r {
                Some(t) => ToolOutput::text(format!("The operator answered: {t}")),
                None => ToolOutput::text("No operator is available. Decide conservatively, or report the open question and stop.").error(true),
            })
        }),
        Tool::new(
            "interaction", "approval_request",
            "Request approval in advance for one exact tool call that will need it. Returns immediately; make the call once it is approved.",
            json!({"tool": string, "arguments": {"type": "object"}, "reason": string}),
        )
        .output("JSON with the approval id")
        .run(|a, c| async move {
            let t = c.rt.registry.get(s(&a, "tool"), &c.session.workspace).with_context(|| format!("no tool {:?}", s(&a, "tool")))?;
            t.validate(&a["arguments"]).map_err(anyhow::Error::msg)?;
            let x = t.assessment(&a["arguments"], &c);
            if x.risk >= Risk::R5 {
                bail!("this action is forbidden and cannot be approved: {}", x.reason);
            }
            let fp = runtime::fingerprint(&t.name, &a["arguments"], &c.session.workspace);
            let ttl = Duration::from_secs(c.rt.config.policy.approval_timeout_secs);
            let id = c.rt.db.request_approval(
                &c.session.id, c.session.incident.as_deref(), &t.name, &a["arguments"], &x.risk.to_string(), &fp, &healix_core::redact::redact(&x.reason), ttl,
            )?;
            let op = crate::grants::Op::of(&c, &t, &a["arguments"], &x, x.risk, &x.reason).await;
            let context = json!({"files": op.files(), "summary": healix_core::redact::redact(&x.summary), "caller": crate::grants::Caller::of(&c.session),
                "why": crate::grants::in_words(s(&a, "reason"))});
            c.rt.db.exec("UPDATE approvals SET context=?2 WHERE id=?1", [&id, &context.to_string()])?;
            c.ui.event(crate::ui::AgentEvent::ApprovalPending {
                id: id.clone(), tool: t.name.clone(), summary: x.summary, risk: x.risk.to_string(), reason: op.reason,
            });
            Ok(ToolOutput::json(&json!({"approval_id": id, "status": "pending", "expires_in_secs": ttl.as_secs()})))
        }),
        Tool::new("skills", "skill_load", "Load the instructions of a skill, with the skills and tools it needs.", json!({"name": string}))
            .core()
            .assess(|a, _| Assessment::new(Risk::R0, crate::tool::summarize("skill_load", a)).target(s(a, "name")))
            .output("instructions")
            .run(|a, c| async move {
                let mut out = String::new();
                for k in c.rt.skills.load(&c.session.workspace, s(&a, "name"))? {
                    c.session.live().activated.extend(k.tools.iter().filter(|t| c.rt.registry.get(t, &c.session.workspace).is_some()).cloned());
                    out.push_str(&format!("# Skill {} (version {})\n{}\n\n", k.name, k.version, k.body));
                }
                out.push_str("A skill is guidance. It does not grant permissions.");
                Ok(ToolOutput::text(out))
            }),
        Tool::new(
            "memory", "memory_search", "Search long-term operational memory.",
            json!({"query": string, "limit?": {"type": "integer", "minimum": 1, "maximum": 50}}),
        )
        .output("JSON array")
        // Memories may quote external data, so they carry no authority.
        .run(|a, c| async move {
            let v = memory::search(&c.rt.db, s(&a, "query"), a["limit"].as_u64().unwrap_or(8) as usize, &memory::scopes(&c.session).1)?;
            Ok(ToolOutput::external(serde_json::to_string_pretty(&v)?))
        }),
        Tool::new(
            "memory", "memory_save", "Remember a lasting fact about the environment or its operation. Never store credentials or transient state.",
            json!({"title": {"type": "string", "minLength": 1}, "content": {"type": "string", "minLength": 1},
                   "kind?": {"type": "string", "enum": ["fact", "procedure", "preference", "lesson"]}, "tags?": string}),
        )
        .assess(|a, _| Assessment::new(Risk::R1, format!("remember {}", s(a, "title"))).mutating(true))
        .run(|a, c| async move {
            let id = memory::save(&c.rt.db, opt(&a, "kind").unwrap_or("fact"), s(&a, "title"), s(&a, "content"), s(&a, "tags"), &c.session.id,&memory::scopes(&c.session).0)?;
            Ok(ToolOutput::json(&json!({"id": id})))
        }),
        Tool::new("memory", "memory_update", "Correct a memory.", json!({"id": string, "content": {"type": "string", "minLength": 1}}))
            .assess(|a, _| Assessment::new(Risk::R1, format!("update memory {}", s(a, "id"))).mutating(true))
            .run(|a, c| async move {
                memory::update_in(&c.rt.db, s(&a, "id"), s(&a, "content"), &memory::scopes(&c.session).1)?;
                Ok(ToolOutput::text("Updated."))
            }),
    ]
}
