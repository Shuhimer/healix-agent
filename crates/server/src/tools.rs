//! Tools with which one session works with others. They act through the same
//! rules as an operator's client, with the authority of the calling session.
use crate::server::{CreateSession, Server};
use crate::tasks::Submit;
use anyhow::{Context, Result, bail};
use healix_agent::sandbox::Sandbox;
use healix_agent::tool::{Tool, ToolCtx, ToolOutput, opt, s};
use healix_agent::{Assessment, Risk};
use healix_core::i18n::Said;
use healix_platform::sandbox::real;
use serde_json::json;
use std::sync::{Arc, Weak};

/// How deep the calling task was itself delegated.
fn depth(srv: &Server, c: &ToolCtx) -> Result<(Option<String>, u32)> {
    let t = srv.rt.db.row(
        "SELECT id,depth FROM agent_tasks WHERE session_id=?1 AND state IN ('running','waiting_for_input','waiting_for_approval')",
        [&c.session.id],
    )?;
    let d = t.as_ref().and_then(|t| t["depth"].as_u64()).unwrap_or(0) as u32;
    Ok((t.and_then(|t| t["id"].as_str().map(String::from)), d + 1 + u32::from(c.session.depth)))
}

pub fn register(srv: &Arc<Server>) {
    let string = json!({"type": "string"});
    let me: Weak<Server> = Arc::downgrade(srv);
    let up = |w: &Weak<Server>| w.upgrade().context("shutting down");
    let r = &srv.rt.registry;
    let w = me.clone();
    r.add(
        Tool::new("sessions", "session_list", "List the agent sessions of this daemon with their state.", json!({}))
            .output("JSON array")
            .run(move |_, _| {
                let srv = up(&w);
                async move {
                    let srv = srv?;
                    // Titles and steps are words of other sessions.
                    let all = srv.summaries(&srv.sessions(false)?)?;
                    Ok(ToolOutput::external(serde_json::to_string_pretty(&all)?))
                }
            }),
    );
    let w = me.clone();
    r.add(
        Tool::new(
            "sessions",
            "session_status",
            "State, current steps and recent tasks of one session.",
            json!({"session": string}),
        )
        .output("JSON")
        .run(move |a, _| {
            let srv = up(&w);
            async move {
                let srv = srv?;
                let i = srv.rt.sessions.get(s(&a, "session"))?;
                let mut v = srv.summary(&i)?;
                v["recent_tasks"] = json!(srv.tasks(&i.id, "", 5)?);
                Ok(ToolOutput::external(serde_json::to_string_pretty(&v)?))
            }
        }),
    );
    let w = me.clone();
    r.add(
        Tool::new(
            "sessions",
            "session_message",
            "Give another session a piece of work. It runs there, with that session's permissions.",
            json!({"session": string, "message": {"type": "string", "minLength": 1}}),
        )
        .output("JSON task; follow it with task_status")
        .assess(|a, _| {
            Assessment::new(Risk::R2, format!("send work to session {}", s(a, "session")))
                .because("starts work in another session")
                .scope("session messages")
        })
        .run(move |a, c| {
            let srv = up(&w);
            async move {
                let srv = srv?;
                let to = srv.rt.sessions.get(s(&a, "session"))?;
                if to.id == c.session.id {
                    bail!("this is the current session");
                }
                // Delegation must not reach more than the caller may do.
                if srv.cap(to.profile, c.session.permission()) != to.profile {
                    bail!("session {} has more permissions than this one", to.label());
                }
                // Commands run there with the limits of that workspace, or none.
                let here = &c.session.workspace;
                if !matches!(srv.rt.policy.sandbox(Some(here)), Ok(Sandbox::Off))
                    && real(to.workspace.as_ref()) != real(here)
                {
                    let e = Said::new("e.sandbox_elsewhere").with("path", &to.workspace);
                    return Err(e.with("workspace", here.display()).into());
                }
                let (parent, depth) = depth(&srv, &c)?;
                let from = srv.rt.sessions.get(&c.session.id)?.label();
                let t = srv.submit(Submit {
                    session: to.id,
                    prompt: format!("[Request from agent session {from}, not from the operator]\n{}", s(&a, "message")),
                    background: true,
                    parent,
                    depth,
                    origin: "session".into(),
                    ..Default::default()
                })?;
                Ok(ToolOutput::json(&t))
            }
        }),
    );
    let w = me.clone();
    r.add(
        Tool::new(
            "sessions",
            "task_status",
            "State and result of a task given to another session.",
            json!({"id": string}),
        )
        .output("JSON")
        .run(move |a, _| {
            let srv = up(&w);
            async move { Ok(ToolOutput::external(serde_json::to_string_pretty(&srv?.task(s(&a, "id"))?)?)) }
        }),
    );
    let w = me;
    r.add(
        Tool::new(
            "sessions", "session_handoff", "Continue the current work in a new session, giving it a structured record of the state.",
            json!({"name?": string, "instructions": {"type": "string", "minLength": 1}, "profile?": {"type": "string", "description": "Session profile, default the current one"}}),
        )
        .output("JSON with the new session and its task")
        .assess(|a, _| Assessment::new(Risk::R2, format!("hand work off: {}", s(a, "instructions"))).because("starts a new session").scope("session handoff"))
        .run(move |a, c| {
            let srv = up(&w);
            async move {
                let srv = srv?;
                let from = srv.rt.sessions.get(&c.session.id)?;
                if from.kind == "subagent" {
                    // A session of its own would not follow what limits this one.
                    bail!("a subagent cannot hand work off; report what remains as your result");
                }
                let (parent, depth) = depth(&srv, &c)?;
                if depth > srv.rt.config.limits.max_delegation_depth {
                    bail!("work cannot be delegated any deeper");
                }
                let doc = srv.handoff_text(&from, "")?;
                // What applies now, which may be less than when it began.
                let new = srv.create_session(CreateSession {
                    name: opt(&a, "name").map(String::from),
                    profile: opt(&a, "profile").unwrap_or(&from.preset).into(),
                    cwd: from.workspace.clone(),
                    kind: from.kind.clone(),
                    permission: Some(c.session.permission_after()),
                    planning: Some(c.session.planning()),
                    model: from.settings.model.clone(),
                    // The restrictions of the caller apply to the new session too.
                    tools: (!from.settings.tools.is_empty()).then(|| from.settings.tools.clone()),
                    deny_tools: Some(from.settings.deny_tools.clone()),
                    ..Default::default()
                })?;
                let t = srv.submit(Submit {
                    session: new.id.clone(),
                    prompt: format!("{}\n\n{doc}", s(&a, "instructions")),
                    background: true,
                    parent,
                    depth,
                    origin: "session".into(),
                    ..Default::default()
                })?;
                Ok(ToolOutput::json(&json!({"session": srv.summary(&new)?, "task": t})))
            }
        }),
    );
}
