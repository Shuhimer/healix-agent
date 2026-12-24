//! Programs of the operator that run at certain points, configured and
//! called the way Claude Code does it.
use crate::policy::{Assessment, HookVerdict};
use crate::rules::{claude_name, matches_rule};
use crate::runtime::Runtime;
use crate::session::Session;
use crate::ui::{AgentEvent, Ui};
use healix_core::brand;
use healix_core::config::Profile;
use healix_core::settings::Hook;
use healix_platform::{ExecOutput, ExecSpec};
use healix_providers::ToolCall;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// What the hooks of one event said together.
#[derive(Default, Debug)]
pub struct Outcome {
    /// Only for `PreToolUse`.
    pub verdict: Option<HookVerdict>,
    pub block: Option<String>,
    pub context: Vec<String>,
}

/// The fields about a tool call, with the names that Claude Code uses.
pub fn tool_input(call: &ToolCall) -> Value {
    let mut input = call.arguments.clone();
    let rename: &[(&str, &str)] = match call.name.as_str() {
        "read" | "write" => &[("path", "file_path")],
        "edit" => &[("path", "file_path"), ("old", "old_string"), ("new", "new_string"), ("all", "replace_all")],
        _ => &[],
    };
    if let Some(o) = input.as_object_mut() {
        for (from, to) in rename {
            if let Some(v) = o.shift_remove(*from) {
                o.insert((*to).into(), v);
            }
        }
        if let Some(p) = o.get("program").and_then(Value::as_str) {
            let args = o.get("args").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
            let line = std::iter::once(p).chain(args).map(crate::tools::quote).collect::<Vec<_>>().join(" ");
            o.insert("command".into(), json!(line));
        }
    }
    json!({"tool_name": claude_name(&call.name), "tool_input": input, "tool_use_id": call.id})
}

/// Names separated by `|` or `,` are exact; anything else is a pattern.
fn matcher(m: Option<&str>, names: &[&str]) -> Result<bool, regex::Error> {
    let m = m.unwrap_or("").trim();
    if m.is_empty() || m == "*" {
        return Ok(true);
    }
    if m.chars().all(|c| c.is_ascii_alphanumeric() || "_-|, ".contains(c)) {
        return Ok(m.split(['|', ',']).any(|w| names.contains(&w.trim())));
    }
    let r = Regex::new(m)?;
    Ok(names.iter().any(|n| r.is_match(n)))
}

/// Read the result of one hook.
fn read(event: &str, hook: &str, r: std::io::Result<ExecOutput>, out: &mut Outcome) -> Option<String> {
    let guard = event == "PreToolUse";
    let deny = |out: &mut Outcome, why: String| {
        if !matches!(out.verdict, Some(HookVerdict::Deny(_))) {
            out.verdict = Some(HookVerdict::Deny(why));
        }
    };
    let o = match r {
        Ok(o) if !o.timed_out && !o.cancelled && o.exit_code.is_some() => o,
        r => {
            let why = r.map_or_else(|e| e.to_string(), |o| o.status_line());
            // Nobody knows what it would have said.
            if guard {
                deny(out, format!("the hook {hook} gave no answer: {why}"));
            }
            return Some(format!("hook {hook}: {why}"));
        }
    };
    if o.exit_code == Some(2) {
        let why = o.stderr.trim();
        let why = if why.is_empty() { format!("blocked by the hook {hook}") } else { why.to_string() };
        if guard {
            deny(out, why);
        } else {
            out.block.get_or_insert(why);
        }
        return None;
    }
    if !o.success() {
        return Some(format!("hook {hook}: {}; {}", o.status_line(), healix_core::text::fit(o.stderr.trim(), 300)));
    }
    let text = o.stdout.trim();
    if !text.starts_with('{') {
        if matches!(event, "SessionStart" | "UserPromptSubmit") && !text.is_empty() {
            out.context.push(text.into());
        }
        return None;
    }
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            if guard {
                deny(out, format!("the answer of the hook {hook} cannot be read: {e}"));
            }
            return Some(format!("hook {hook}: {e}"));
        }
    };
    let own = &v["hookSpecificOutput"];
    out.context.extend(own["additionalContext"].as_str().map(String::from));
    let s = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let reason = s(&own["permissionDecisionReason"])
        .or(s(&v["reason"]))
        .or(s(&v["stopReason"]))
        .unwrap_or_else(|| format!("decision of the hook {hook}"));
    if guard {
        if v["continue"] == false {
            deny(out, reason);
        } else if !own["updatedInput"].is_null() {
            deny(out, format!("the hook {hook} wants to change the call, which is not supported"));
        } else {
            match own["permissionDecision"].as_str().or(v["decision"].as_str()) {
                Some("deny" | "block") => deny(out, reason),
                Some("ask") if !matches!(out.verdict, Some(HookVerdict::Deny(_))) => {
                    out.verdict = Some(HookVerdict::Ask(reason));
                }
                Some("allow" | "approve") if out.verdict.is_none() => out.verdict = Some(HookVerdict::Allow),
                Some("allow" | "approve" | "ask") | None => {}
                Some(d) => deny(out, format!("the hook {hook} answered {d:?}, which is not supported")),
            }
        }
    } else if v["decision"] == "block" || (v["continue"] == false && event == "UserPromptSubmit") {
        out.block.get_or_insert(reason);
    }
    v["systemMessage"].as_str().map(String::from)
}

impl Runtime {
    /// Run the hooks of an event. `subject` is what matchers look at.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn hooks(
        &self,
        s: &Session,
        event: &str,
        subject: &str,
        a: Option<&Assessment>,
        input: Value,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Outcome {
        let mut out = Outcome::default();
        let Some(groups) = self.config.shared.hooks.get(event) else { return out };
        let mut run: Vec<&Hook> = vec![];
        for g in groups {
            // A mistake in a condition must not switch a guard off.
            let hit = matcher(g.matcher.as_deref(), &[claude_name(subject), subject]).unwrap_or(true);
            for h in g.hooks.iter().filter(|_| hit) {
                let wanted = match (&h.only_if, a) {
                    (Some(r), Some(a)) => matches_rule(r, subject, a, &s.workspace).unwrap_or(true),
                    _ => true,
                };
                if wanted && !run.iter().any(|x| x.command == h.command && x.args == h.args) {
                    run.push(h);
                }
            }
        }
        if run.is_empty() {
            return out;
        }
        let mode = match s.permission() {
            _ if s.planning() => "plan",
            _ if self.config.shared.dont_ask => "dontAsk",
            // Nothing that changes something runs, and nobody is asked.
            Profile::ReadOnly => "dontAsk",
            Profile::Autonomous => "auto",
            _ if self.config.policy.auto_accept_edits => "acceptEdits",
            _ => "default",
        };
        let mut all = json!({"session_id": s.id, "transcript_path": "", "cwd": s.workspace.display().to_string(),
            "permission_mode": mode, "hook_event_name": event});
        if let (Some(all), Some(input)) = (all.as_object_mut(), input.as_object()) {
            all.extend(input.clone());
        }
        let default = if event == "UserPromptSubmit" { 30 } else { 600 };
        let jobs = run.iter().map(|h| {
            let spec = match (&h.args, &self.shell) {
                (Some(args), _) => Ok(ExecSpec::new(&h.command, args)),
                (None, Some(sh)) => Ok(sh.command(&h.command)),
                (None, None) => Err(std::io::Error::other("no shell is installed")),
            };
            let stdin = all.to_string();
            async move {
                let mut spec = self.limit(spec?, &s.workspace, None);
                spec.timeout = std::time::Duration::from_secs(h.timeout.unwrap_or(default).clamp(1, 3600));
                spec.stdin = Some(stdin);
                let dir = s.workspace.display().to_string();
                spec.env.extend([("CLAUDE_PROJECT_DIR".into(), dir.clone()), (brand::env_name("PROJECT_DIR"), dir)]);
                spec.run(cancel).await
            }
        });
        for (h, r) in run.iter().zip(futures::future::join_all(jobs).await) {
            let name = healix_core::text::fit(&h.command, 80);
            if let Some(m) = read(event, &name, r, &mut out) {
                ui.event(AgentEvent::Notice { message: healix_core::redact::redact(&m) });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matchers() {
        let m = |m, n: &[&str]| matcher(Some(m), n).unwrap();
        assert!(m("", &["Bash"]) && m("*", &["Bash"]) && matcher(None, &["x"]).unwrap());
        assert!(m("Edit|Write", &["Write", "write"]) && !m("Edit|Write", &["NotebookEdit"]));
        assert!(m("mcp__.*__write.*", &["mcp__a__write_x"]) && !m("^Read$", &["Bash"]));
        assert!(matcher(Some("("), &["x"]).is_err());
    }

    #[test]
    fn calls_have_the_shape_of_claude_code() {
        let call = |n: &str, a: Value| {
            let c: ToolCall = ToolCall { id: "1".into(), name: n.into(), arguments: a, invalid: None };
            tool_input(&c)
        };
        let v = call("edit", json!({"path": "a", "old": "b", "new": "c"}));
        assert_eq!(v["tool_name"], "Edit");
        assert_eq!(v["tool_input"], json!({"file_path": "a", "old_string": "b", "new_string": "c"}));
        let v = call("exec", json!({"program": "git", "args": ["commit", "-m", "a b"]}));
        assert_eq!(
            (v["tool_name"].as_str(), v["tool_input"]["command"].as_str()),
            (Some("Bash"), Some("git commit -m \"a b\""))
        );
    }
}
