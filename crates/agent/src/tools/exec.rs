use crate::command::Classifier;
use crate::policy::{Assessment, Risk};
use crate::tool::{Tool, ToolCtx, ToolOutput, opt, s, strings};
use anyhow::{Context, Result};
use healix_platform::{ExecOutput, ExecSpec, Shell};
use serde_json::{Value, json};
use std::fmt::Write;

/// Many models know a tool that takes a whole command line, and call `exec`
/// like it. A line belongs to `shell`, a list is a program with arguments.
/// This happens before anything looks at the call, so rules, hooks and people
/// judge what will run. Whatever is not clear stays as it is and is refused.
pub fn as_meant(name: &mut String, args: &mut Value, has: impl Fn(&str) -> bool) {
    const OF_SHELL: &[&str] = &["command", "cwd", "env", "stdin", "timeout_secs", "encoding"];
    let Some(a) = args.as_object_mut().filter(|a| name == "exec" && !a.contains_key("program")) else { return };
    match a.get("command") {
        Some(Value::String(line)) if !line.trim().is_empty() => {
            if has("shell") && a.keys().all(|k| OF_SHELL.contains(&k.as_str())) {
                *name = "shell".into();
            }
        }
        Some(Value::Array(words)) if !a.contains_key("args") && words.iter().all(Value::is_string) => {
            let Some((program, rest)) = words.split_first() else { return };
            let (program, rest) = (program.clone(), rest.to_vec());
            a.remove("command");
            a.insert("program".into(), program);
            a.insert("args".into(), rest.into());
        }
        _ => {}
    }
}

fn classifier(c: &ToolCtx) -> Classifier<'_> {
    let p = &c.rt.config.policy;
    Classifier { rules: &p.commands, restricted_network: !p.allow_hosts.is_empty() }
}

/// Turn a classification into an assessment, and check path-like arguments
/// against the denied list. The latter is a convenience for the operator, not
/// a guarantee: a program can open any file its user may open.
fn assess(c: &ToolCtx, (risk, why): (Risk, String), shown: String, words: &[String], scope: String) -> Assessment {
    let mut a = Assessment::new(risk, shown).mutating(risk >= Risk::R2).because(why).scope(scope);
    for w in words {
        let w = w.split_once('=').filter(|_| w.starts_with('-')).map_or(w.as_str(), |(_, v)| v);
        if !w.is_empty() && !w.starts_with('-') && !w.contains("://") {
            a.mentions.push(c.path(w));
        }
        if w.contains(['/', '\\']) && !w.contains("://") {
            a.reads.push(c.path(w));
        }
    }
    a
}

pub fn assess_exec(a: &Value, c: &ToolCtx) -> Assessment {
    let (prog, args) = (s(a, "program"), strings(a, "args"));
    let shown = std::iter::once(prog.to_string()).chain(args.iter().map(|x| quote(x))).collect::<Vec<_>>().join(" ");
    let v = classifier(c).argv(prog, &args);
    let command = std::iter::once(prog.to_string()).chain(args.iter().cloned()).collect();
    let commands = vec![(v.0, command)];
    let x = assess(c, with_env(a, v), shown, &args, format!("exec:{prog}"));
    Assessment { commands, analyzed: !has_env(a), ..x }
}

/// Extra environment variables can change what a harmless program does.
fn with_env(a: &Value, v: (Risk, String)) -> (Risk, String) {
    if has_env(a) && v.0 < Risk::R3 {
        return (Risk::R3, "sets environment variables".into());
    }
    v
}

fn has_env(a: &Value) -> bool {
    a["env"].as_object().is_some_and(|e| !e.is_empty())
}

pub fn quote(x: &str) -> String {
    if x.is_empty() || x.contains(|c: char| c.is_whitespace() || "\"'$|&;<>()*".contains(c)) {
        format!("{x:?}")
    } else {
        x.into()
    }
}

fn pick_shell(c: &ToolCtx, a: &Value) -> Result<Shell> {
    match opt(a, "shell") {
        Some(n) => Shell::select(n),
        None => c.rt.shell.clone().context("no shell is installed; use exec"),
    }
}

/// The kind of shell that a call uses.
pub fn shell_kind(a: &Value, c: &ToolCtx) -> Option<healix_platform::shell::ShellKind> {
    pick_shell(c, a).ok().map(|s| s.kind)
}

pub fn assess_shell(a: &Value, c: &ToolCtx) -> Assessment {
    let script = s(a, "command");
    let (v, (commands, analyzed)) = match pick_shell(c, a) {
        Ok(sh) => (classifier(c).script(sh.kind, script), classifier(c).parts(sh.kind, script)),
        Err(e) => ((Risk::R3, e.to_string()), Default::default()),
    };
    let words: Vec<String> =
        script.split(|c: char| c.is_whitespace() || "'\"|;&<>()".contains(c)).map(String::from).collect();
    // Remembering one script does not cover others.
    let scope = format!("shell:{script}");
    let x = assess(c, with_env(a, v), script.replace('\n', "; "), &words, scope);
    Assessment { commands, analyzed: analyzed && !has_env(a), script: Some(script.into()), ..x }
}

fn render(o: &ExecOutput) -> ToolOutput {
    let mut t = format!("[{}]\n", o.status_line());
    if !o.stdout.is_empty() {
        t.push_str(healix_core::text::strip_ansi(&o.stdout).trim_end());
        t.push('\n');
    }
    if !o.stderr.trim().is_empty() {
        let _ = writeln!(t, "[stderr]\n{}", healix_core::text::strip_ansi(&o.stderr).trim_end());
    }
    if o.truncated {
        t.push_str("[output exceeded the capture limit; the middle was dropped]\n");
    }
    if o.background_killed {
        t.push_str("[background children were still attached and have been stopped; use process_start for long-running programs]\n");
    }
    ToolOutput::external(t).error(!o.success())
}

fn prepare(a: &Value, c: &ToolCtx, mut spec: ExecSpec) -> Result<ExecSpec> {
    let cwd = opt(a, "cwd").map_or_else(|| c.session.workspace.clone(), |d| c.path(d));
    spec.stdin = opt(a, "stdin").map(String::from);
    for (k, v) in a["env"].as_object().into_iter().flatten() {
        spec.env.push((k.clone(), v.as_str().unwrap_or("").into()));
    }
    let mut spec = c.rt.limit(spec, &cwd, a["timeout_secs"].as_u64());
    if let Some(e) = opt(a, "encoding") {
        spec.encoding = e.into();
    }
    Ok(c.rt.confine(spec, &c.session.workspace, &c.session.id)?)
}

/// Say what the sandbox had to do with a result, as far as that is known.
fn with_note(c: &ToolCtx, mut o: ToolOutput, failed: bool) -> ToolOutput {
    let note = c.rt.sandbox_note(&c.session.workspace, failed);
    if !note.is_empty() && !o.text.ends_with('\n') {
        o.text.push('\n');
    }
    o.text.push_str(&note);
    o
}

/// Run while forwarding output to the interface.
async fn run(c: &ToolCtx, spec: ExecSpec) -> Result<ToolOutput> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(64);
    let (ui, id) = (c.ui.clone(), c.call_id.clone());
    let fwd = tokio::spawn(async move {
        while let Some(chunk) = rx.recv().await {
            let chunk = healix_core::redact::redact(&healix_core::text::strip_ansi(&chunk));
            ui.event(crate::ui::AgentEvent::ToolOutput { call_id: id.clone(), chunk });
        }
    });
    let out = spec.run_streaming(&c.cancel, Some(tx)).await?;
    let _ = fwd.await;
    Ok(with_note(c, render(&out), !out.success()))
}

pub fn tools() -> Vec<Tool> {
    let cwd = json!({"type": "string", "description": "Working directory, default the workspace"});
    let env = json!({"type": "object", "additionalProperties": {"type": "string"}});
    let timeout = json!({"type": "integer", "minimum": 1, "description": "Default 120"});
    let args = json!({"type": "array", "items": {"type": "string"}});
    let enc = json!({"type": "string", "description": "Output encoding if not detected, e.g. euc-kr"});
    vec![
        Tool::new(
            "execution", "exec", "Run a program directly with an argument list. Nothing is interpreted by a shell.",
            json!({"program": {"type": "string", "minLength": 1}, "args?": args, "cwd?": cwd, "env?": env, "stdin?": {"type": "string"},
                   "timeout_secs?": timeout, "encoding?": enc}),
        )
        .core()
        .output("[exit status] then stdout and stderr")
        .assess(assess_exec)
        .run(|a, c| async move {
            let spec = prepare(&a, &c, ExecSpec::new(s(&a, "program"), strings(&a, "args")))?;
            run(&c, spec).await
        }),
        Tool::new(
            "execution", "shell", "Run a command line in a shell, for pipes and other shell features.",
            json!({"command": {"type": "string", "minLength": 1}, "shell?": {"type": "string", "enum": ["bash", "sh", "zsh", "pwsh", "powershell", "cmd"]},
                   "cwd?": cwd, "env?": env, "stdin?": {"type": "string"}, "timeout_secs?": timeout, "encoding?": enc}),
        )
        .core()
        .output("[exit status] then stdout and stderr")
        .assess(assess_shell)
        .run(|a, c| async move {
            let spec = prepare(&a, &c, pick_shell(&c, &a)?.command(s(&a, "command")))?;
            run(&c, spec).await
        }),
        Tool::new(
            "execution", "process_start", "Start a long-running program in the background and return its id.",
            json!({"program": {"type": "string", "minLength": 1}, "args?": args, "cwd?": cwd, "env?": env}),
        )
        .core()
        .output("JSON with id and pid")
        .assess(|a, c| {
            let x = assess_exec(a, c);
            Assessment { mutates: true, ..x }
        })
        .run(|a, c| async move {
            let spec = prepare(&a, &c, ExecSpec::new(s(&a, "program"), strings(&a, "args")))?;
            let label = assess_exec(&a, &c).summary;
            Ok(ToolOutput::json(&c.rt.procs.start(spec, &label, &c.session.id, c.rt.config.execution.max_background)?))
        }),
        Tool::new("execution", "process_status", "Status of one background process, or of all.", json!({"id?": {"type": "string"}}))
            .core()
            .output("JSON")
            .run(|a, c| async move {
                Ok(match opt(&a, "id") {
                    Some(id) => ToolOutput::json(&c.rt.procs.status(id)?),
                    None => ToolOutput::json(&c.rt.procs.list()),
                })
            }),
        Tool::new(
            "execution", "process_output", "Read output of a background process. Optionally wait for more.",
            json!({"id": {"type": "string"}, "since?": {"type": "integer", "minimum": 0, "description": "Offset returned by the previous call"},
                   "wait_secs?": {"type": "integer", "minimum": 0, "maximum": 100}}),
        )
        .core()
        .output("output text and the next offset")
        .run(|a, c| async move {
            let (id, since) = (s(&a, "id"), a["since"].as_u64().unwrap_or(0));
            let end = tokio::time::Instant::now() + std::time::Duration::from_secs(a["wait_secs"].as_u64().unwrap_or(0));
            loop {
                let (t, next) = c.rt.procs.output(id, since)?;
                let st = c.rt.procs.status(id)?;
                if !t.is_empty() || !st.running || tokio::time::Instant::now() >= end || c.cancel.is_cancelled() {
                    let state = if st.running { "running".into() } else { format!("exited with {:?}", st.exit_code) };
                    let text = format!("[{state}; next offset {next}]\n{}", healix_core::text::strip_ansi(&t));
                    let failed = !st.running && st.exit_code != Some(0);
                    return Ok(with_note(&c, ToolOutput::external(text), failed));
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }),
        Tool::new("execution", "process_stop", "Stop a background process that process_start created, with all its children.", json!({"id": {"type": "string"}}))
            .core()
            .output("JSON")
            // It can only stop what this agent started, so no approval is needed.
            .assess(|a, _| Assessment::new(Risk::R1, format!("stop {}", s(a, "id"))).mutating(true))
            .run(|a, c| async move { Ok(ToolOutput::json(&c.rt.procs.stop(s(&a, "id")).await?)) }),
        Tool::new(
            "execution", "terminal", "Run a program that needs a terminal, sending it the given input. Returns the screen text.",
            json!({"program": {"type": "string", "minLength": 1}, "args?": args, "input?": {"type": "string"}, "cwd?": cwd, "timeout_secs?": timeout}),
        )
        .output("[exit status] then terminal text")
        .assess(|a, c| {
            let mut x = assess_exec(a, c);
            // Input can drive the program to do anything.
            if opt(a, "input").is_some() && x.risk < Risk::R3 {
                x.risk = Risk::R3;
                x.mutates = true;
                x.analyzed = false;
                x.reason = "sends input to an interactive program".into();
            }
            x
        })
        .run(|a, c| async move {
            let argv: Vec<String> = std::iter::once(s(&a, "program").to_string()).chain(strings(&a, "args")).collect();
            let spec = prepare(&a, &c, ExecSpec::new("", [""; 0]))?;
            let (input, cancel) = (s(&a, "input").to_string(), c.cancel.clone());
            let o = tokio::task::spawn_blocking(move || {
                healix_platform::pty::run(&argv, &input, &spec, &cancel)
            })
            .await??;
            let status = if o.timed_out { "timed out".into() } else { format!("exit {:?}", o.exit_code) };
            let failed = o.exit_code != Some(0);
            Ok(with_note(&c, ToolOutput::external(format!("[{status}]\n{}", o.text)).error(failed), failed))
        }),
    ]
}
