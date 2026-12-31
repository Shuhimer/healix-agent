//! Commands that begin with a slash.
use super::auto::{Action, METHOD};
use super::transcript::Source;
use super::visit::{Edit, Outcome};
use super::{Chat, FILE, HOOKS, Msg, context, copy, remember};
use crate::cli::{Op, Slash};
use crate::connect::Kind;
use crate::ops::{self, Out};
use crate::view::{self, bold, dim, green, red, yellow};
use clap::Parser;
use serde_json::{Value, json};

// No-argument lookups only. A user-defined command takes precedence.
pub(super) const LOOKUPS: &[(&str, &str, &str)] =
    &[("cost", "usage", "chat.help.usage"), ("models", "model", "chat.help.model")];

pub(super) const HELP: &[(&str, &str)] = &[
    ("/help", "chat.help.help"),
    ("/status", "chat.help.status"),
    ("/model [NAME]", "chat.help.model"),
    ("/effort [LEVEL]", "chat.help.effort"),
    ("/clear", "chat.help.clear"),
    ("/resume, /history", "chat.help.resume"),
    ("/compact [FOCUS]", "chat.help.compact"),
    ("/diff [PATH]", "chat.help.diff"),
    ("/undo [PATH]", "chat.help.undo"),
    ("/redo", "chat.help.redo"),
    ("/rewind", "chat.help.rewind"),
    ("/plan [TEXT]", "chat.help.plan"),
    ("/permissions [LEVEL]", "chat.help.permissions"),
    ("/login", "chat.help.login"),
    ("/statusline", "chat.help.statusline"),
    ("/title on|off", "chat.help.title"),
    ("/theme auto|light|dark|mono", "chat.help.theme"),
    ("/init", "chat.help.init"),
    ("/review [WHAT]", "chat.help.review"),
    ("/export [FILE]", "chat.help.export"),
    ("/copy [N]", "chat.help.copy"),
    ("/usage", "chat.help.usage"),
    ("!COMMAND", "chat.help.shell"),
    ("/sessions", "chat.help.sessions"),
    ("/session", "chat.help.session"),
    ("/new [NAME]", "chat.help.new"),
    ("/switch [HOST/]SESSION", "chat.help.switch"),
    ("/attach [HOST/]SESSION", "chat.help.switch"),
    ("/rename NAME or TITLE", "chat.help.rename"),
    ("/fork [NAME]", "chat.help.fork"),
    ("/handoff [TEXT]", "chat.help.handoff"),
    ("/now PROMPT", "chat.help.now"),
    ("/queue PROMPT", "chat.help.queue"),
    ("/branch PROMPT", "chat.help.branch"),
    ("/side PROMPT", "chat.help.side"),
    ("/background PROMPT", "chat.help.background"),
    ("/tasks", "chat.help.tasks"),
    ("/task resume ID", "chat.help.task_resume"),
    ("/steps", "chat.help.steps"),
    ("/foreground [TASK]", "chat.help.foreground"),
    ("/cancel", "chat.help.cancel"),
    ("/pause", "chat.help.pause"),
    ("/activity", "chat.help.activity"),
    ("/jobs", "chat.help.jobs"),
    ("/logs TASK", "chat.help.logs"),
    ("/clients", "chat.help.clients"),
    ("/control", "chat.help.control"),
    ("/release-control", "chat.help.release"),
    ("/workspace", "chat.help.workspace"),
    ("/context", "chat.help.context"),
    ("/compact show|edit", "chat.help.compact_edit"),
    ("/commands", "chat.help.commands"),
    ("/mcp", "chat.help.mcp"),
    ("/mcp approve|deny NAME", "chat.help.mcp_decide"),
    ("/hooks", "chat.help.hooks"),
    ("/hooks allow|forbid", "chat.help.hooks_decide"),
    ("/a2a", "chat.help.a2a"),
    ("/update", "chat.help.update"),
    ("/approvals", "chat.help.approvals"),
    ("/grants", "chat.help.grants"),
    ("/grants add COMMAND", "chat.help.grants_add"),
    ("/grants withdraw ID", "chat.help.grants_withdraw"),
    ("/monitor …", "chat.help.monitor"),
    ("/schedule …", "chat.help.schedule"),
    ("/incidents", "chat.help.incidents"),
    ("/report KIND", "chat.help.report"),
    ("/tools", "chat.help.tools"),
    ("/skills", "chat.help.skills"),
    ("/agents", "chat.help.agents"),
    ("/memory", "chat.help.files"),
    ("/memory allow|deny FILE", "chat.help.files_decide"),
    ("/memory TEXT", "chat.help.memory"),
    ("/memory add TEXT", "chat.help.memory_add"),
    ("/memory edit|delete ID", "chat.help.memory_edit"),
    ("/remotes", "chat.help.remotes"),
    ("/connect REMOTE", "chat.help.connect"),
    ("/disconnect", "chat.help.disconnect"),
    ("/config", "chat.help.config"),
    ("/doctor", "chat.help.doctor"),
    ("/dashboard", "chat.help.dashboard"),
    ("/detach", "chat.help.detach"),
    ("/exit", "chat.help.exit"),
];

impl Chat<'_> {
    pub(super) fn op(&self, op: Op) {
        let (link, tx, local) = (self.link.clone(), self.tx.clone(), !matches!(self.kind, Kind::Remote(_)));
        let (place, lang) = (json!({"session": self.id}), self.app.lang);
        tokio::spawn(async move {
            let write = |s: &str| {
                let _ = tx.send(Msg::Print(s.into()));
            };
            let show = |s: Source| {
                let _ = tx.send(Msg::Show(s));
            };
            let out = Out {
                json: false,
                standalone_command: false,
                confirm: None,
                write: &write,
                show: Some(&show),
                place,
                lang,
            };
            if let Err(e) = ops::exec(&link, op, local, &out).await {
                write(&red(&view::clean(&view::error(&e))));
            }
        });
    }

    pub(super) fn slash(&mut self, line: &str) -> Option<Outcome> {
        let (cmd, rest) = line.split_once(char::is_whitespace).map_or((line, ""), |(c, r)| (c, r.trim()));
        let me = self.id.clone();
        if rest.is_empty()
            && let Some((_, target, _)) = LOOKUPS.iter().find(|(name, _, _)| *name == cmd)
            && !self.commands.iter().any(|c| c.0 == cmd)
        {
            return self.slash(target);
        }
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        match cmd {
            "help" | "?" => self.guide(rest),
            "status" if rest.is_empty() => self.session_status(),
            "status" if rest == "daemon" => self.op(Op::Status),
            "exit" | "quit" | "q" => return self.leave(Outcome::Exit),
            "detach" => return self.leave(Outcome::Detached),
            "dashboard" => return self.leave(Outcome::Dashboard),
            "disconnect" => return self.leave(Outcome::Exit),
            "connect" if !rest.is_empty() => return self.leave(Outcome::Connect(rest.into())),
            "switch" | "attach" if !rest.is_empty() => return self.leave(Outcome::Switch(rest.into())),
            "switch" | "attach" | "sessions" => return self.slash("session list"),
            "new" => return self.leave(Outcome::New(some(rest))),
            "clear" => return self.leave(Outcome::Clear),
            "session" if rest.is_empty() => self.query("session.get", json!({"session": me}), |v, _| view::session(v)),
            "rename" => self.call("session.update", ops::rename(&me, rest), |v| {
                Some(dim(&format!("{} · {}", view::cell(&v["name"]), view::cell(&v["title"]))))
            }),
            "fork" => {
                let (link, tx) = (self.link.clone(), self.tx.clone());
                let p = json!({"session": me, "name": some(rest)});
                tokio::spawn(async move {
                    let _ = tx.send(match link.act("session.fork", p).await {
                        Ok(v) => Msg::End(Outcome::Switch(v["id"].as_str().unwrap_or("").into())),
                        Err(e) => Msg::Print(red(&view::clean(&e.text(view::screen())))),
                    });
                });
            }
            "queue" if !rest.is_empty() => self.send(rest, false, format!("/{line}")),
            "now" if !rest.is_empty() => {
                // First in line, then the way is cleared.
                let mut p = json!({"session": me, "prompt": rest, "priority": "critical"});
                self.add_pictures(&mut p, rest);
                self.add_typed(&mut p, rest);
                let (link, tx, busy) = (self.link.clone(), self.tx.clone(), self.running.is_some());
                let lang = self.app.lang;
                let delivery = self.submission(format!("/{line}"));
                tokio::spawn(async move {
                    let current = link.live();
                    if delivery.deliver(&link, p).await.is_some()
                        && busy
                        && let Some(c) = current.filter(|c| !c.is_closed())
                        && let Err(e) = c
                            .call("session.interrupt", json!({"session":me, "request_id":healix_core::new_id("req")}))
                            .await
                    {
                        // The prompt already has a receipt. Never restore or replay it here.
                        let _ = tx.send(Msg::Print(red(&copy::why(lang, &e))));
                    }
                });
            }
            "branch" if !rest.is_empty() => self.elsewhere(rest, true),
            "side" if !rest.is_empty() => self.elsewhere(rest, false),
            "handoff" => self.call("session.handoff", json!({"session": me, "prompt": rest}), |v| {
                Some(format!("→ {} ({})", view::cell(&v["session"]["name"]), view::short(&v["session"]["id"])))
            }),
            "background" | "bg" if !rest.is_empty() => {
                if self.kind == Kind::Standalone {
                    let m = self.t("chat.background_needs_daemon");
                    self.print(yellow(&m));
                }
                let lang = self.app.lang;
                let mut p = json!({"session": me, "prompt": rest, "background": true});
                self.add_pictures(&mut p, rest);
                self.add_typed(&mut p, rest);
                let (link, tx, delivery) = (self.link.clone(), self.tx.clone(), self.submission(format!("/{line}")));
                tokio::spawn(async move {
                    if let Some(v) = delivery.deliver(&link, p).await {
                        let state = lang.word("dash.state", &view::cell(&v["state"]));
                        let _ = tx.send(Msg::Print(dim(&format!("{} {state}", view::short(&v["id"])))));
                    }
                });
            }
            "foreground" | "fg" => {
                let id = some(rest).or_else(|| self.running.as_ref().map(|r| r.0.clone()));
                match id {
                    Some(id) => self.query("task.get", json!({"id": id}), |v, _| view::task(v)),
                    None => self.print(dim(&self.t("chat.note.none"))),
                }
            }
            "tasks" if rest.is_empty() => self.query("task.list", json!({"limit": 30}), |v, _| view::tasks(v)),
            "steps" if rest.is_empty() => self.print_steps(),
            "cancel" => match (rest, self.running.is_some()) {
                ("", _) => self.call("session.interrupt", json!({"session": me}), {
                    let none = self.t("chat.note.none");
                    move |v| v["task"].is_null().then(|| dim(&none))
                }),
                (id, _) => self.call("task.cancel", json!({"id": id}), |_| None),
            },
            "pause" if rest.is_empty() => self.call("session.pause", json!({"session": me}), |_| None),
            "history" => return self.leave(Outcome::History),
            "resume" if rest.is_empty() && !matches!(self.info["state"].as_str(), Some("paused" | "stopped")) => {
                return self.leave(Outcome::History);
            }
            "resume" if rest.is_empty() => {
                let lang = self.app.lang;
                let state = move |v: Value| Some(dim(&lang.word("dash.state", &view::cell(&v["state"]))));
                self.call("session.resume", json!({"session": me}), state)
            }
            "resume" => return self.leave(Outcome::Switch(rest.into())),
            "activity" => self.inspect(0, rest),
            "jobs" if self.can("command.stop") && self.activity.has(2) => self.inspect(2, ""),
            "agents" if rest.is_empty() && self.activity.has(1) => self.inspect(1, ""),
            "agents" if rest == "definitions" => return self.slash("agents-list"),
            "jobs" => return self.slash("process list"),
            "logs" if !rest.is_empty() => self.activity_log(rest),
            "clients" => self.op(Op::Clients { session: Some(me) }),
            "control" => {
                self.asking += 1;
                let take = matches!(rest, "takeover" | "--takeover" | "force");
                let hint = self.t("chat.takeover_hint");
                let (link, tx) = (self.link.clone(), self.tx.clone());
                tokio::spawn(async move {
                    let r = link.act("session.control", json!({"session": me, "takeover": take})).await;
                    let refusal = r.err().map(|e| format!("{} {hint}", view::clean(&e.text(view::screen()))));
                    let _ = tx.send(Msg::Control(refusal));
                });
            }
            "release-control" | "release" => {
                self.mode = "read_only".into();
                (self.readonly, self.asking) = (true, 0);
                self.call("session.release", json!({"session": me}), |_| None);
            }
            "workspace" if rest.is_empty() => return self.slash(&format!("workspace status {me}")),
            "login" if matches!(self.kind, Kind::Remote(_)) => {
                let m = self.t("login.remote");
                self.print(yellow(&m));
            }
            "login" => {
                if self.need("providers.reload") {
                    return self.leave(Outcome::Login);
                }
            }
            "model" if rest.is_empty() && self.can("models") => return self.leave(Outcome::Model),
            "model" if rest.is_empty() => {
                let all: Vec<String> = self
                    .app
                    .config
                    .providers
                    .iter()
                    .flat_map(|(p, c)| c.models.iter().map(move |m| format!("{p}/{m}")))
                    .collect();
                self.print(format!("{}\n{}", bold(&view::cell(&self.info["model"])), dim(&all.join("\n"))));
            }
            "model" => self.update(json!({"session": me, "model": rest})),
            "effort" => {
                if !self.need("session.effort") {
                    return None;
                }
                match rest {
                    "" => return self.leave(Outcome::Effort),
                    "low" | "medium" | "high" | "xhigh" | "default" => {
                        self.call("session.update", json!({"session":me,"effort":rest}), |v| {
                            Some(dim(&view::tf(
                                "effort.current",
                                &[("level", v["effort"].as_str().unwrap_or("default"))],
                            )))
                        })
                    }
                    _ => self.print(yellow(&self.t("effort.invalid"))),
                }
            }
            "plan" => self.plan(rest),
            "permissions" | "permission" if rest == "plan" => self.plan(""),
            "permissions" | "permission" if rest == "shortcut" => self.auto_request = Some(Action::Prepare),
            "permissions" | "permission" if rest == "auto-approve" => self.auto_request = Some(Action::Review),
            "permissions" | "permission" if rest == "normal" => self.auto_request = Some(Action::Off),
            "permissions" | "permission" if rest.is_empty() => {
                if self.can(METHOD) {
                    self.auto_request = Some(Action::Inspect);
                }
                let t = format!("{} — {}", self.level(), self.t("chat.permissions"));
                self.print(t);
            }
            "permissions" | "permission" if matches!(rest, "accept_edits" | "accept-edits") => {
                if self.need("accept_edits") {
                    self.set_mode("interactive", true);
                }
            }
            "permissions" | "permission" => self.update(json!({"session": me, "permission": rest.replace('-', "_")})),
            "context" => {
                let lang = self.app.lang;
                self.query("session.context", json!({"session": me}), move |v, w| context::show(lang, w + 1, v))
            }
            "compact" if rest == "show" => return self.slash(&format!("session summary {me}")),
            "compact" if rest == "edit" => {
                if self.running.is_none() {
                    return Some(Outcome::Edit(Edit::Summary));
                }
                let m = self.t("chat.busy");
                self.print(yellow(&m));
            }
            "compact" => {
                let nothing = self.t("chat.note.nothing_to_shorten");
                self.call("session.compact", json!({"session": me, "focus": rest}), move |v| {
                    (v["compacted"] != true).then(|| dim(&nothing))
                })
            }
            "grants" | "grant" if rest.is_empty() => self.grants(),
            "grants" => self.words("grant", &format!("grant {rest}")),
            "approvals" if rest.is_empty() => return self.slash("approval list"),
            "incidents" if rest.is_empty() => return self.slash("incident list"),
            "monitor" | "monitors" if rest.is_empty() => return self.slash("monitor list"),
            "schedule" | "schedules" if rest.is_empty() => return self.slash("schedule list"),
            "report" if rest.is_empty() => return self.slash("report list"),
            "agents" | "agents-list" if rest.is_empty() => {
                if self.need("instructions") {
                    let lang = self.app.lang;
                    self.query("agent.definitions", json!({"session": me}), move |v, _| ops::definitions(lang, v));
                }
            }
            "memory" if matches!(rest, "" | "files") => {
                if self.need("instructions") {
                    let (seen, lang) = (self.proposed.clone(), self.app.lang);
                    let note = move |v: &Value| drop(remember(&seen, v));
                    self.query_and("instruction.list", json!({"session": me}), note, move |v, _| ops::files(lang, v));
                }
            }
            "memory" => match rest.split_once(char::is_whitespace).map(|(c, r)| (c, r.trim())) {
                Some(("add", text)) => self.call("memory.save", json!({"session": me, "content": text}), |v| {
                    Some(dim(&format!("{} {}", view::cell(&v["id"]), view::cell(&v["title"]))))
                }),
                Some(("edit", id)) => return Some(Outcome::Edit(Edit::Memory(id.into()))),
                Some(("delete" | "search" | "show", _)) => self.words(cmd, line),
                Some((c @ ("allow" | "deny"), path)) => self.outside(c == "allow", path),
                _ => self.words(cmd, &format!("memory search {rest}")),
            },
            "undo" | "redo" | "diff" if rest.is_empty() => {
                if self.need("undo") {
                    let me = json!({"session": me});
                    let head = self.t(if cmd == "undo" { "chat.undone" } else { "chat.redone" });
                    let show = move |v: Value| Some(format!("{}\n{}", green(&head), ops::undone(&v)));
                    match cmd {
                        "undo" => self.call("session.undo", me, show),
                        "redo" => self.call("session.redo", me, show),
                        _ => self.query("session.changes", me, |v, _| ops::changes(v, 400)),
                    }
                }
            }
            "diff" => {
                if self.need("session.undo_file") {
                    self.op(Op::Session {
                        cmd: crate::cli::SessionCmd::Changes { session: me, latest: true, file: Some(rest.into()) },
                    });
                }
            }
            "undo" => {
                if self.need("session.undo_file") {
                    if self.may_rewind() {
                        return Some(Outcome::UndoFile(rest.into()));
                    }
                    let m = self.t(if self.mode == "interactive" { "chat.busy" } else { "chat.need_control" });
                    self.print(yellow(&m));
                }
            }
            "rewind" if rest.is_empty() => {
                if self.may_rewind() {
                    return Some(Outcome::Rewind);
                }
                if self.need("rewind") {
                    let m = self.t(if self.mode == "interactive" { "chat.busy" } else { "chat.need_control" });
                    self.print(yellow(&m));
                }
            }
            "title" | "theme" => self.appearance(cmd, rest),
            "statusline" | "footer" => return Some(Outcome::StatusLine(rest.into())),
            "export" => self.export(rest),
            "copy" => self.copy_answer(rest),
            "update" => return self.leave(Outcome::Update),
            "a2a" if rest.is_empty() => {
                let v = crate::local::a2a_list(self.app).0;
                self.print(Source::laid(v.to_string().len(), move |_| crate::local::a2a_table(&v)));
            }
            "mcp" => self.mcp(rest, line),
            "hooks" => self.hooks(rest, line),
            "skills" => self.query("skill.list", json!({"session": me}), |v, _| {
                view::list(
                    &v["skills"],
                    &[
                        ("name", "NAME"),
                        ("version", "VERSION"),
                        ("enabled", "ON"),
                        ("max_risk", "RISK"),
                        ("source", "SOURCE"),
                        ("description", "DESCRIPTION"),
                    ],
                )
            }),
            "remotes" => {
                let v = crate::local::remote_rows(self.app);
                self.print(Source::laid(v.to_string().len(), move |_| crate::local::remote_table(&v)));
            }
            "config" => {
                let t = serde_json::to_string_pretty(&self.app.effective()).unwrap_or_default();
                self.print(format!("{}\n{t}", dim(&self.app.paths.config_file().display().to_string())));
            }
            "doctor" => {
                let (app, tx) = (self.app.clone(), self.tx.clone());
                tokio::spawn(async move {
                    let r = crate::doctor::check(&app, false).await;
                    let _ = tx.send(Msg::Print(crate::doctor::text(&r)));
                });
            }
            _ => self.words(cmd, line),
        }
        None
    }

    /// Whether a file outside the project may be read, as the person saw it.
    fn outside(&mut self, allow: bool, path: &str) {
        if !self.need("instructions") {
            return;
        }
        let seen = self.proposed.lock().unwrap_or_else(|e| e.into_inner()).get(&format!("{FILE}{path}")).cloned();
        let Some(fingerprint) = seen else {
            let m = self.t("files.look_first");
            return self.print(yellow(&m));
        };
        let done = self.t(if allow { "files.allowed" } else { "files.denied" });
        let p = json!({"session": self.id, "fingerprint": fingerprint, "allow": allow});
        self.call("instruction.decide", p, move |_| Some(dim(&done)));
    }

    fn mcp(&mut self, rest: &str, line: &str) {
        if !self.need("mcp") {
            return;
        }
        let me = json!({"session": self.id});
        match rest.split_once(char::is_whitespace).map_or((rest, ""), |(c, n)| (c, n.trim())) {
            ("", _) | ("list", "") => {
                let seen = self.proposed.clone();
                let note = move |v: &Value| {
                    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
                    for s in v.as_array().into_iter().flatten().filter(|s| !s["fingerprint"].is_null()) {
                        seen.insert(s["server"].as_str().unwrap_or("").into(), s["fingerprint"].clone());
                    }
                };
                self.query_and("mcp.list", me, note, |v, _| ops::mcp_list(v));
            }
            (c @ ("approve" | "deny"), name) if !name.is_empty() => {
                let seen = self.proposed.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned();
                let Some(fingerprint) = seen else {
                    let m = self.t("chat.mcp_look_first");
                    return self.print(yellow(&m));
                };
                let allow = c == "approve";
                let done = self.t(if allow { "chat.mcp_approved" } else { "chat.mcp_denied" });
                let p = json!({"session": self.id, "name": name, "fingerprint": fingerprint, "allow": allow});
                self.call("mcp.decide", p, move |_| Some(dim(&done)));
            }
            ("add" | "remove", _) => {
                let m = self.app.lang.tf("chat.mcp_outside", &[("program", healix_core::brand::BIN_NAME)]);
                self.print(yellow(&m));
            }
            _ => self.words("mcp", line),
        }
    }

    fn hooks(&mut self, rest: &str, line: &str) {
        if !self.need("hooks") {
            return;
        }
        let l = self.app.lang;
        match rest {
            "" | "list" => {
                let seen = self.proposed.clone();
                let note = move |v: &Value| {
                    seen.lock().unwrap_or_else(|e| e.into_inner()).insert(HOOKS.into(), v["project"].clone());
                };
                self.query_and("hooks.list", json!({"session": self.id}), note, move |v, _| ops::hooks_list(l, v));
            }
            "allow" | "forbid" => {
                let seen = self.proposed.lock().unwrap_or_else(|e| e.into_inner()).get(HOOKS).cloned();
                let allow = rest == "allow";
                // A no needs no look.
                let Some(seen) = seen.or((!allow).then(|| json!({}))) else {
                    return self.print(yellow(&l.t("hooks.look_first")));
                };
                if seen.is_null() && allow {
                    return self.print(yellow(&l.t("hooks.none")));
                }
                let done = l.t(if allow { "hooks.allowed" } else { "hooks.refused" });
                let p = json!({"session": self.id, "fingerprint": seen["fingerprint"], "allow": allow});
                self.call("hooks.decide", p, move |_| Some(dim(&done)));
            }
            _ => self.words("hooks", line),
        }
    }

    /// A command as on the command line.
    pub(super) fn words(&mut self, cmd: &str, line: &str) {
        let words =
            healix_agent::command::split_posix(line).ok().and_then(|(mut v, _)| (v.len() == 1).then(|| v.remove(0)));
        let words = words.unwrap_or_else(|| line.split_whitespace().map(String::from).collect());
        let parsed = crate::help::localized(<Slash as clap::CommandFactory>::command())
            .try_get_matches_from(words)
            .and_then(|mut m| <Slash as clap::FromArgMatches>::from_arg_matches_mut(&mut m));
        match parsed {
            Ok(s) => self.op(s.op),
            Err(e) => {
                let unknown =
                    Slash::try_parse_from([cmd]).is_err_and(|e| e.kind() == clap::error::ErrorKind::InvalidSubcommand);
                if unknown && self.custom(cmd, line[cmd.len()..].trim()) {
                    return;
                }
                let t = if unknown {
                    let mut msg = self.app.lang.tf("chat.unknown_command", &[("command", cmd)]);
                    if let Some(hint) = suggest(cmd) {
                        msg += &format!(" · {} /{hint}", self.t("activity.try"));
                    }
                    msg
                } else {
                    crate::help::refusal(&e).unwrap_or_else(|| e.to_string())
                };
                self.print(yellow(t.trim_end()));
            }
        }
    }

    fn update(&self, p: Value) {
        let (link, tx) = (self.link.clone(), self.tx.clone());
        tokio::spawn(async move {
            let _ = match link.act("session.update", p).await {
                Ok(v) => {
                    let _ = tx.send(Msg::Print(dim(&format!(
                        "{} · {}",
                        view::cell(&v["model"]),
                        view::cell(&v["permission"])
                    ))));
                    tx.send(Msg::Refresh(v))
                }
                Err(e) => tx.send(Msg::Print(red(&view::clean(&e.text(view::screen()))))),
            };
        });
    }
}

pub(super) fn suggest(cmd: &str) -> Option<&'static str> {
    if let Some((_, target, _)) = LOOKUPS.iter().find(|(name, _, _)| *name == cmd) {
        return Some(target);
    }
    if !cmd.is_ascii() || cmd.len() < 3 || cmd.len() > 40 {
        return None;
    }
    HELP.iter().filter_map(|(name, _)| name.trim_start_matches('/').split([' ', ',']).next()).find(|name| {
        let a = cmd.as_bytes();
        let b = name.as_bytes();
        if a.len().abs_diff(b.len()) > 1 {
            return false;
        }
        let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        match a.len().cmp(&b.len()) {
            std::cmp::Ordering::Equal => {
                i < a.len()
                    && (a[i + 1..] == b[i + 1..]
                        || i + 1 < a.len() && a[i] == b[i + 1] && b[i] == a[i + 1] && a[i + 2..] == b[i + 2..])
            }
            std::cmp::Ordering::Greater => a[i + 1..] == b[i..],
            std::cmp::Ordering::Less => a[i..] == b[i + 1..],
        }
    })
}
#[test]
fn suggestions_are_not_aliases() {
    assert_eq!(suggest("cost"), Some("usage"));
    assert_eq!(suggest("modle"), Some("model"));
    assert_eq!(suggest("nosuch"), None);
}
