//! The protocol: connections, authorization, exactly-once changes, methods.
mod admission;
pub(crate) mod auto;
pub(crate) mod control;
mod subscribe;
use crate::server::{AttachMode, ConnInfo, CreateSession, Gates, Lease, Mode, Server, lock, name_of};
use crate::tasks::Submit;
use anyhow::{Context, Result, bail};
use healix_agent::aside::{self, aside};
use healix_agent::undo::{Discard, Order, What};
use healix_client::proto::{self, Filter, Hello, Role, RpcError, code};
use healix_core::config::{Priority, Profile};
use healix_core::i18n::{Problem, Said};
use healix_core::{brand, now, text};
use healix_platform::ipc::{Peer, Stream};
use healix_storage::rusqlite::params;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Optional features a client may look for before using them.
pub const CAPABILITIES: &[&str] = &[
    "sessions",
    "request.status",
    "session.auto_approve",
    "session.auto_shortcut",
    "session.require_model",
    "session.effort",
    "session.recovery",
    "session.auto_history",
    "session.guarded_update",
    "tasks",
    "task.result",
    "tasks.join",
    "tasks.busy_actions",
    "tasks.limits",
    "task.stop_command",
    "summary",
    "events.resume",
    "event.batch",
    "snapshot",
    "snapshot.task_pages",
    "live_sessions",
    "session_pages",
    "agents",
    "agent.list_scoped",
    "agent.output",
    "agent.cancel_guarded",
    "approvals",
    "processes",
    "workspaces",
    "worktrees",
    "handoff",
    "resources",
    "providers",
    "monitors",
    "monitor.investigation_cwd",
    "schedules",
    "incidents",
    "reports",
    "logs",
    "commands",
    "undo",
    "session.undo_file",
    "shell",
    "command.stop",
    "command.background",
    "process.stop_guarded",
    "mcp",
    "mcp.oauth",
    "hooks",
    "models",
    "files",
    "accept_edits",
    "instructions",
    "providers.reload",
    "rewind",
    "plan",
    "images",
    "grants",
    "grant_item",
    "session.export_pages",
    "daemon.retire",
];

/// About how much one page of an export has. More than one line of the
/// protocol may have is no page at all, whatever it costs a slow connection.
const EXPORT_PAGE: usize = 4 * 1024 * 1024;
/// What is written at once. A client has to take so much within a minute.
const PART: usize = 64 * 1024;
const LATE: &str = "the files of this directory did not answer in time";
/// Requests one connection may have in progress.
const MAX_INFLIGHT: usize = 64;
const HELLO_LIMIT: Duration = Duration::from_secs(10);
/// A connection on which nothing arrives for this long is considered dead.
/// Clients send a ping every 15 seconds, or a long request bit by bit.
const IDLE_LIMIT: Duration = Duration::from_secs(120);

#[derive(PartialEq)]
enum Access {
    Read,
    Write,
}

/// Every method and what it needs. A method that is not listed does not exist.
fn access(method: &str) -> Option<Access> {
    use Access::*;
    Some(match method {
        "ping" | "daemon.info" | "daemon.health" | "daemon.snapshot" | "daemon.logs" | "session.list"
        | "session.get" | "session.history" | "session.export" | "session.attach" | "session.detach"
        | "session.context" | "session.summary" | "session.profiles" | "client.list" | "event.subscribe"
        | "event.unsubscribe" | "event.query" | "task.list" | "task.page" | "task.get" | "task.wait" | "task.logs"
        | "agent.list" | "agent.get" | "approval.list" | "approval.get" | "workspace.list" | "workspace.get"
        | "workspace.status" | "process.list" | "process.output" | "provider.list" | "resource.snapshot"
        | "tool.list" | "skill.list" | "memory.search" | "memory.get" | "policy.status" | "monitor.list"
        | "monitor.get" | "monitor.logs" | "schedule.list" | "schedule.runs" | "incident.list" | "incident.get"
        | "report.list" | "report.get" | "notification.list" | "learning.list" | "learning.get" | "audit.list"
        | "session.changes" | "session.points" | "command.list" | "command.expand" | "mcp.list" | "hooks.list"
        | "model.list" | "file.find" | "grant.list" | "grant.check" | "grant.report" | "instruction.list"
        | "agent.definitions" | "task.result" => Read,
        "session.check" | "session.auto_history" | "command.active" | "session.file_changes" => Read,
        "request.status"
        | "daemon.stop"
        | "daemon.retire"
        | "session.create"
        | "session.auto_approve"
        | "session.update"
        | "session.pause"
        | "session.resume"
        | "session.stop"
        | "session.restart"
        | "session.recover"
        | "session.fork"
        | "session.handoff"
        | "session.archive"
        | "session.restore"
        | "session.delete"
        | "session.compact"
        | "session.summarize"
        | "session.interrupt"
        | "session.control"
        | "session.release"
        | "task.submit"
        | "task.stop_command"
        | "task.cancel"
        | "task.pause"
        | "task.resume"
        | "task.retry"
        | "task.priority"
        | "agent.cancel"
        | "agent.cancel_guarded"
        | "approval.resolve"
        | "grant.add"
        | "grant.withdraw"
        | "grant.answer"
        | "question.answer"
        | "plan.answer"
        | "workspace.add"
        | "workspace.remove"
        | "command.stop"
        | "command.background"
        | "process.stop_guarded"
        | "process.stop"
        | "memory.save"
        | "memory.update"
        | "memory.delete"
        | "policy.pause"
        | "policy.resume"
        | "policy.remediation"
        | "monitor.create"
        | "monitor.update"
        | "monitor.enable"
        | "monitor.disable"
        | "monitor.remove"
        | "monitor.run"
        | "schedule.create"
        | "schedule.update"
        | "schedule.remove"
        | "schedule.enable"
        | "schedule.disable"
        | "schedule.run"
        | "incident.create"
        | "incident.acknowledge"
        | "incident.resolve"
        | "incident.note"
        | "incident.investigate"
        | "report.generate"
        | "notification.test"
        | "learning.decide"
        | "learning.run"
        | "session.undo"
        | "session.undo_file"
        | "session.leave_files"
        | "session.redo"
        | "session.rewind"
        | "session.shell"
        | "mcp.decide"
        | "hooks.decide"
        | "mcp.test"
        | "mcp.oauth.login"
        | "mcp.oauth.complete"
        | "mcp.oauth.logout"
        | "instruction.decide"
        | "provider.reload" => Write,
        _ => return None,
    })
}

/// How often the whole database is looked at, if somebody asks for its health,
/// and how soon again after something was wrong.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
const CHECK_AGAIN: Duration = Duration::from_secs(300);

/// What came of that. Without `at` nothing is known yet.
#[derive(Default)]
pub(crate) struct Checked {
    problems: Vec<String>,
    at: Option<(Instant, String)>,
    running: bool,
}

impl Checked {
    /// Whether the next look is due.
    fn due(&self) -> bool {
        let again = if self.problems.is_empty() { CHECK_EVERY } else { CHECK_AGAIN };
        !self.running && self.at.as_ref().is_none_or(|(t, _)| t.elapsed() > again)
    }

    /// Not to be able to look is a problem as well.
    fn look(checked: &Mutex<Self>, check: impl FnOnce() -> Result<Vec<String>>) {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(check));
        let problems = match r {
            Ok(r) => r.unwrap_or_else(|e| vec![format!("{e:#}")]),
            Err(_) => vec!["the check itself failed; see the log".into()],
        };
        if !problems.is_empty() {
            tracing::error!("the database is damaged: {}", problems.join("; "));
        }
        *lock(checked) = Self { problems, at: Some((Instant::now(), now())), running: false };
    }

    /// `ok` is null as long as nobody knows.
    fn health(&self, safe_mode: bool) -> Value {
        let (state, ok) = match (&self.at, self.problems.is_empty()) {
            (None, _) => ("unchecked", if safe_mode { json!(false) } else { Value::Null }),
            (_, true) => ("ok", json!(!safe_mode)),
            _ => ("damaged", json!(false)),
        };
        json!({"ok": ok, "database_state": state, "database": self.problems,
            "database_checked_at": self.at.as_ref().map(|(_, t)| t), "safe_mode": safe_mode})
    }
}

/// Whether a change may simply be done again if the daemon ended before it had
/// stored the answer: it sets something to what the request says, or finds by
/// an id made from the request that it was done. In doubt it may not.
fn repeatable(method: &str) -> bool {
    // A second task.resume could spend another turn budget after a crash.
    matches!(
        method,
        "session.create"
            | "session.update"
            | "session.pause"
            | "session.resume"
            | "session.stop"
            | "session.restart"
            | "session.archive"
            | "session.restore"
            | "session.summarize"
            | "session.interrupt"
            | "session.control"
            | "session.release"
            | "task.submit"
            | "task.cancel"
            | "task.pause"
            | "task.retry"
            | "task.priority"
            | "agent.cancel"
            | "agent.cancel_guarded"
            | "process.stop"
            | "policy.pause"
            | "policy.resume"
            | "policy.remediation"
            | "monitor.enable"
            | "monitor.disable"
            | "schedule.enable"
            | "schedule.disable"
            | "incident.acknowledge"
            | "mcp.decide"
            | "hooks.decide"
            | "instruction.decide"
            | "mcp.test"
            | "provider.reload"
    )
}

/// The line that answers a request. Never longer than a line may be: the
/// client would hang up, and ask again.
fn reply(id: &Value, method: &str, r: Result<Value, RpcError>) -> String {
    let line = proto::response(id, r);
    if line.len() < proto::MAX_FRAME {
        return line;
    }
    proto::response(id, Err(too_large(method, line.len())))
}

fn too_large(method: &str, size: usize) -> RpcError {
    let mb = |n: usize| format!("{:.1}", n as f64 / 1e6);
    let said = Said::new("e.the_answer_is_too_large")
        .with("method", method)
        .with("mb", mb(size))
        .with("most", mb(proto::MAX_FRAME));
    let mut e = RpcError::said(code::FAILED, said);
    e.data["reason"] = json!("too_large");
    e
}

pub(crate) struct Conn {
    pub no: u64,
    client: String,
    pub name: String,
    pub user: String,
    /// Of the account that the daemon runs as, as far as the system tells.
    pub own: bool,
    role: Role,
    out: mpsc::Sender<String>,
    subs: Mutex<HashMap<String, CancellationToken>>,
    /// What was asked about the surroundings of the client.
    pub asked: Mutex<Option<crate::retire::Asked>>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Keeps two requests with the same id from running side by side. What is noted
/// for that goes with the last one, also if a handler panics.
struct Turn<'a> {
    gates: &'a Gates,
    id: &'a str,
    gate: Arc<tokio::sync::Mutex<()>>,
}

impl<'a> Turn<'a> {
    fn new(gates: &'a Gates, id: &'a str) -> Self {
        Self { gates, id, gate: lock(gates).entry(id.into()).or_default().clone() }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut all = lock(self.gates);
        // One is noted, one is this.
        if Arc::strong_count(&self.gate) <= 2 {
            all.remove(self.id);
        }
    }
}

/// The answer of a handler, also if there is none because it panicked. The
/// client would wait for ever.
async fn answered(
    method: &str,
    work: impl Future<Output = Result<Value, RpcError>> + Send + 'static,
) -> Result<Value, RpcError> {
    tokio::spawn(work).await.unwrap_or_else(|e| {
        tracing::error!(method, "a request ended without an answer: {e}");
        let change = access(method) == Some(Access::Write);
        let key = if change { "e.whether_it_took_effect_is_unknown" } else { "e.the_request_ended_without_an_answer" };
        let mut e = RpcError::said(code::FAILED, Said::new(key).with("method", method));
        e.data["reason"] = json!(if change { "unknown_outcome" } else { "no_answer" });
        Err(e)
    })
}

impl Server {
    /// Role an account may take. The daemon's own account and root operate it.
    fn role_of(&self, peer: &Peer) -> Option<Role> {
        if peer.pid.is_some_and(|p| p != std::process::id() && healix_platform::sys::is_agent_child(p)) {
            return Some(Role::Observer);
        }
        let Some(uid) = peer.uid else { return Some(Role::Operator) };
        let c = &self.rt.config.daemon;
        let listed = |l: &[String]| l.iter().any(|u| healix_platform::sys::uid_of(u) == Some(uid));
        if uid == 0 || healix_platform::sys::same_user(uid) || listed(&c.operators) {
            Some(Role::Operator)
        } else if listed(&c.observers) {
            Some(Role::Observer)
        } else {
            None
        }
    }

    /// Serve one connection until it ends.
    pub async fn serve(self: Arc<Self>, stream: Stream, peer: Peer) {
        // Before anything is read: the program that connected may end and leave
        // the connection to another. Looking at processes can take a moment.
        let me = self.clone();
        let who = peer.clone();
        let allowed = tokio::task::spawn_blocking(move || me.role_of(&who)).await.unwrap_or(None);
        let (r, mut w) = tokio::io::split(stream);
        let mut r = BufReader::new(r);
        let Ok(Ok(Some(line))) = tokio::time::timeout(HELLO_LIMIT, proto::read_frame(&mut r)).await else { return };
        let (out, mut rx) = mpsc::channel::<String>(256);
        let closed = self.stop.child_token();
        let gone = closed.clone();
        let writer = tokio::spawn(async move {
            while let Some(mut line) = rx.recv().await {
                line.push('\n');
                // A client that reads nothing must not hold on to memory. One
                // on a slow line reads bit by bit.
                let mut parts = line.as_bytes().chunks(PART);
                let taken = loop {
                    let Some(part) = parts.next() else { break true };
                    let send = async {
                        w.write_all(part).await?;
                        w.flush().await
                    };
                    if !matches!(tokio::time::timeout(Duration::from_secs(60), send).await, Ok(Ok(()))) {
                        break false;
                    }
                };
                if !taken {
                    break;
                }
            }
            gone.cancel();
            let _ = w.shutdown().await;
        });
        let req: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        let greeting = self.greet(&req, &peer, allowed, out.clone());
        let answer = greeting.as_ref().map(|(_, h)| json!(h)).map_err(Clone::clone);
        let _ = out.send(proto::response(&req["id"], answer)).await;
        let Ok((conn, _)) = greeting else {
            drop(out);
            let _ = writer.await;
            return;
        };
        drop(out);
        let conn = Arc::new(conn);
        let slots = Arc::new(tokio::sync::Semaphore::new(MAX_INFLIGHT));
        loop {
            let line = tokio::select! {
                l = proto::read_frame_within(&mut r, IDLE_LIMIT) => match l {
                    Ok(Some(l)) => l,
                    _ => break,
                },
                _ = closed.cancelled() => break,
            };
            let until = Instant::now() + Duration::from_millis(1400);
            let Ok(slot) = slots.clone().acquire_owned().await else { break };
            let (me, conn) = (self.clone(), conn.clone());
            // Independent of the connection: an accepted change is completed.
            tokio::spawn(async move {
                let _slot = slot;
                let Ok(mut req) = serde_json::from_str::<Value>(&line) else {
                    let e = RpcError::new(code::PARSE, "not valid JSON");
                    let _ = conn.out.send(proto::response(&Value::Null, Err(e))).await;
                    return;
                };
                drop(line);
                let method = req["method"].as_str().unwrap_or("").to_string();
                let (name, out) = (method.clone(), conn.out.clone());
                let p = req.get_mut("params").map(Value::take).unwrap_or_default();
                let r = answered(&method, async move { me.handle(&conn, &name, &p, until).await }).await;
                let _ = out.send(reply(&req["id"], &method, r)).await;
            });
        }
        for t in lock(&conn.subs).values() {
            t.cancel();
        }
        self.leave(&conn);
        closed.cancel();
        // Lets a last answer, e.g. to `daemon.stop`, reach the client.
        drop(conn);
        let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    }

    fn greet(
        &self,
        req: &Value,
        peer: &Peer,
        allowed: Option<Role>,
        out: mpsc::Sender<String>,
    ) -> Result<(Conn, Hello), RpcError> {
        let p = &req["params"];
        if req["method"] != "hello" {
            return Err(RpcError::new(code::INVALID, "the first request must be hello"));
        }
        let (min, max) = (p["protocol_min"].as_u64().unwrap_or(0) as u32, p["protocol"].as_u64().unwrap_or(0) as u32);
        if min > proto::PROTOCOL || max < proto::PROTOCOL_MIN {
            let m = format!(
                "protocol versions do not match: this side supports {} to {}, the other {min} to {max}; update the older program",
                proto::PROTOCOL_MIN,
                proto::PROTOCOL
            );
            return Err(RpcError::new(code::INCOMPATIBLE, m));
        }
        let allowed =
            allowed.ok_or_else(|| RpcError::said(code::DENIED, Said::new("e.this_account_may_not_use_this_daemon")))?;
        let wanted: Role = serde_json::from_value(p["role"].clone()).unwrap_or(Role::Observer);
        let role = if allowed == Role::Observer { allowed } else { wanted };
        let max_clients = self.rt.config.limits.max_clients;
        let clean =
            |v: &Value| text::fit(&text::strip_ansi(v.as_str().unwrap_or("")).replace(char::is_control, " "), 80);
        let client = clean(&p["client"]["id"]);
        let user = peer.uid.map_or_else(healix_platform::sys::username, healix_platform::sys::user_name);
        let conn = Conn {
            no: NEXT.fetch_add(1, Ordering::Relaxed),
            client: if client.is_empty() { healix_core::new_id("cli") } else { client },
            name: clean(&p["client"]["name"]),
            user: user.clone(),
            own: peer.uid.map_or(cfg!(windows) && peer.pid.is_some(), healix_platform::sys::same_user),
            role,
            out,
            subs: Default::default(),
            asked: Default::default(),
        };
        let mut conns = lock(&self.conns);
        if self.rt.gate.is_closed() {
            return Err(RpcError::said(code::BUSY, Said::new("e.the_daemon_is_being_replaced")));
        }
        if conns.len() >= max_clients {
            return Err(RpcError::said(
                code::BUSY,
                Said::new("e.clients_are_already_connected").with("max_clients", max_clients),
            ));
        }
        conns.insert(
            conn.no,
            ConnInfo {
                client: conn.client.clone(),
                name: conn.name.clone(),
                user: user.clone(),
                role,
                since: now(),
                attached: HashMap::new(),
            },
        );
        for l in lock(&self.leases).values_mut().filter(|l| l.client == conn.client) {
            l.gone_since = None;
        }
        let hello = Hello { role, client_id: conn.client.clone(), ..self.hello() };
        Ok((conn, hello))
    }

    fn hello(&self) -> Hello {
        Hello {
            protocol: proto::PROTOCOL,
            server_id: self.server_id.clone(),
            instance_id: self.instance_id.clone(),
            version: brand::version().into(),
            role: Role::Operator,
            capabilities: CAPABILITIES.iter().map(|s| s.to_string()).collect(),
            hostname: self.rt.host.hostname.clone(),
            os: self.rt.host.os.into(),
            arch: self.rt.host.arch.into(),
            user: healix_platform::sys::username(),
            pid: std::process::id(),
            started_at: self.started_at.clone(),
            client_id: String::new(),
        }
    }

    fn leave(&self, conn: &Conn) {
        let Some(info) = lock(&self.conns).remove(&conn.no) else { return };
        for (id, l) in lock(&self.leases).iter_mut() {
            if l.consent.belongs_to(conn.no) {
                self.clear_auto(id, l);
            }
        }
        let still = lock(&self.conns).values().any(|c| c.client == conn.client);
        if !still {
            for l in lock(&self.leases).values_mut().filter(|l| l.client == conn.client) {
                l.gone_since = Some(Instant::now());
            }
        }
        for s in info.attached.keys() {
            self.hub.emit(s, None, "client.detached", json!({"client": conn.client, "name": conn.name}));
        }
    }

    async fn handle(
        self: &Arc<Self>,
        conn: &Arc<Conn>,
        method: &str,
        p: &Value,
        until: Instant,
    ) -> Result<Value, RpcError> {
        let Some(a) = access(method) else {
            return Err(RpcError::said(
                code::NO_METHOD,
                Said::new("e.unknown_method").with("method", format!("{:?}", method)),
            ));
        };
        if a == Access::Read {
            return self.call(conn, method, p).await.map_err(RpcError::from);
        }
        if conn.role != Role::Operator {
            return Err(RpcError::said(code::DENIED, Said::new("e.an_observer_may_not_use").with("method", method)));
        }
        let Some(id) = p["request_id"].as_str().filter(|s| (8..=100).contains(&s.len())) else {
            return Err(RpcError::new(code::INVALID, "a change needs a request_id"));
        };
        if method == "request.status" {
            return self.receipt(id);
        }
        let Some(pass) = self.rt.gate.enter().await else {
            return Err(RpcError::said(code::BUSY, Said::new("e.the_daemon_is_being_replaced")));
        };
        if method == "daemon.retire" {
            // The answer is only true now, so there is nothing to keep of it.
            return self.retire(conn, &pass, p).await.map_err(RpcError::from);
        }
        // Authorization URLs and callbacks are single-use capabilities. Keep
        // them out of the durable request journal. The CLI never retries them.
        if method.starts_with("mcp.oauth.") || method == "session.auto_approve" {
            return self.call(conn, method, p).await.map_err(RpcError::from);
        }
        let turn = Turn::new(&self.inflight, id);
        let _one = tokio::time::timeout_at(until.into(), turn.gate.lock()).await.map_err(|_| admission::pending(id))?;
        self.once(conn, method, id, p, until).await
    }

    /// Do what a request asks unless that has been done, or may have been. The
    /// caller holds the gate of its id.
    async fn once(
        self: &Arc<Self>,
        conn: &Arc<Conn>,
        method: &str,
        id: &str,
        p: &Value,
        until: Instant,
    ) -> Result<Value, RpcError> {
        let known = self
            .rt
            .db
            .row("SELECT method, response FROM client_requests WHERE request_id=?1", [id])
            .map_err(|e| admission::storage_error(e, id, "lookup"))?;
        if let Some(k) = known {
            if k["method"] != method {
                return Err(RpcError::new(code::INVALID, "request_id was used for something else"));
            }
            if !k["response"]["started"].is_null() {
                // The daemon died over it, or could not store the answer.
                let said = Said::new("e.whether_it_took_effect_is_unknown").with("method", method);
                let mut e = RpcError::said(code::FAILED, said);
                e.data["reason"] = json!("unknown_outcome");
                return Err(e);
            }
            return match serde_json::from_value::<RpcError>(k["response"]["error"].clone()) {
                Ok(e) => Err(e),
                Err(_) => Ok(k["response"]["result"].clone()),
            };
        }
        // Pin the request before waiting for the durable journal marker.
        let approval = (method == "approval.resolve").then(|| self.awaiting_approval(conn, p)).transpose()?;
        self.admit_request(method, id, until).await?;
        let r = match approval {
            Some(request) => self.resolve_approval(conn, p, request),
            None => self.call(conn, method, p).await,
        }
        .map_err(|e| admission::storage_error(e, id, "execution"));
        let stored = match &r {
            Ok(v) => json!({"result": v}),
            Err(e) => json!({"error": e}),
        };
        let target = ["id", "session", "name"].iter().find_map(|k| p[*k].as_str()).unwrap_or("");
        let what = json!({"client": conn.name, "ok": r.is_ok()});
        let audit = (format!("client:{}", conn.user), target.to_owned(), what);
        // It is done, whatever becomes of its record.
        let (key, action) = (id.to_owned(), method.to_owned());
        if let Err(e) = self
            .rt
            .db
            .finish_write(move |db| {
                db.tx(|c| {
                    c.execute(
                        "INSERT INTO client_requests VALUES(?1,?2,?3,?4) ON CONFLICT DO UPDATE SET response=?3",
                        params![key, action, stored.to_string(), now()],
                    )?;
                    healix_storage::audit_in(c, &audit.0, &action, &audit.1, &audit.2)
                })
            })
            .await
        {
            tracing::error!(method, "keeping the answer to a request failed: {e:#}");
        }
        r
    }

    /// Who logged in to or out of a server. What a provider or a client sent
    /// for it is a secret and does not get here. It has happened, whatever
    /// becomes of its record.
    fn audit_login(&self, conn: &Conn, method: &str, server: &str, session: Option<String>, outcome: &str) {
        let known = self.rt.external.current().mcp.contains_key(server);
        let what = json!({"session": session, "outcome": outcome});
        let user = format!("user:{}", conn.user);
        if let Err(e) = self.rt.db.audit(&user, method, if known { server } else { "" }, &what) {
            tracing::error!(method, "keeping the record of a login failed: {e:#}");
        }
    }

    /// What was wrong with the database when it was looked at last, and when
    /// that was. Looking reads all of it, so it is done rarely and apart.
    async fn health(&self) -> Value {
        let me = self.me.upgrade();
        {
            let mut c = lock(&self.checked);
            if c.due()
                && let Some(me) = me
            {
                c.running = true;
                tokio::task::spawn_blocking(move || Checked::look(&me.checked, || me.rt.db.integrity_apart()));
            }
        }
        // The first time it is worth a moment. A large one takes longer.
        for _ in 0..100 {
            if lock(&self.checked).at.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        lock(&self.checked).health(self.safe_mode)
    }

    /// Everything a dashboard shows first, in one answer. Later changes come
    /// as events after `seq`.
    fn snapshot(&self, p: &Value) -> Result<Value> {
        let seq = self.hub.tip()?;
        let sessions = self.summaries(&self.sessions(p["archived"] == true)?)?;
        let limit = p["tasks"].as_u64().unwrap_or(500).min(10_000) as usize;
        let mut v = json!({
            "seq": seq, "at": now(), "info": self.info()?, "sessions": sessions,
            "agents": self.rt.subagents.list(), "approvals": self.approvals(true)?,
            "providers": self.rt.router.stats(), "resources": self.resources(), "usage": self.usage()?,
        });
        self.ops_snapshot(&mut v)?;
        if p["task_summaries"] == true {
            self.task_page(&mut v, &Value::Null, limit)?;
        } else {
            v["tasks"] = Value::Array(self.tasks("", "", limit)?);
        }
        Ok(v)
    }

    fn info(&self) -> Result<Value> {
        let mut v = json!(self.hello());
        v["mode"] = json!(if self.mode == Mode::Daemon { "daemon" } else { "standalone" });
        v["safe_mode"] = json!(self.safe_mode);
        v["paused"] = json!(self.rt.policy.paused());
        v["schema"] = json!(self.rt.db.schema_version()?);
        v["storage"] = self.rt.db.storage_stats();
        let (pending, oldest) = self.outcome_stats();
        v["storage"]["pending_outcomes"] = json!(pending);
        v["storage"]["oldest_pending_ms"] = json!(oldest);
        v["storage"]["pressure"] = json!(self.ops.get().map_or("unknown", |o| o.pressure()));
        v["storage"]["recovery_required"] = json!(self.recovery_required()?);
        v["model"] = json!(self.rt.router.resolve("default").ok().map(|m| m.to_string()));
        v["clients"] = json!(lock(&self.conns).len());
        v["running_tasks"] = json!(lock(&self.running).len());
        v["uptime_secs"] =
            json!(healix_core::parse_time(&self.started_at).map(|t| (chrono::Utc::now() - t).num_seconds()));
        Ok(v)
    }

    /// Tokens per day and model for the last 30 days.
    fn usage(&self) -> Result<Vec<Value>> {
        let mut rows=self.rt.db.rows(
            "SELECT day, model, sum(requests) requests, sum(input) input, sum(output) output, sum(cached) cached,
             sum(metered) metered, sum(fresh) fresh, sum(cache_read) cache_read, sum(cache_write) cache_write, sum(generated) generated,
             sum(reported) reported, CAST(total(reported_picousd) AS INTEGER) reported_picousd
             FROM usage_daily GROUP BY day, model ORDER BY day DESC, model LIMIT 300",
            [],
        )?;
        for row in &mut rows {
            let mut cost = healix_core::cost::Cost::default();
            cost.add(&self.rt.config.prices, row);
            row["cost"] = json!(cost);
        }
        Ok(rows)
    }

    /// A fork is a new conversation, only subagent work belongs to the parent.
    pub(crate) fn session_cost(&self, id: &str) -> Result<healix_core::cost::Cost> {
        let mut cost = healix_core::cost::Cost::default();
        for row in self.rt.db.rows(
            "WITH RECURSIVE family(id) AS (
             VALUES(?1) UNION SELECT s.id FROM sessions s JOIN family f ON f.id=s.parent_id WHERE s.kind='subagent')
             SELECT model,sum(requests) requests,sum(metered) metered,sum(fresh) fresh,sum(cache_read) cache_read,
             sum(cache_write) cache_write,sum(generated) generated,sum(reported) reported,
             CAST(total(reported_picousd) AS INTEGER) reported_picousd FROM usage_daily
             WHERE session_id IN (SELECT id FROM family) GROUP BY model",
            [id],
        )? {
            cost.add(&self.rt.config.prices, &row);
        }
        Ok(cost)
    }

    async fn call(self: &Arc<Self>, conn: &Arc<Conn>, method: &str, p: &Value) -> Result<Value> {
        let s = |k: &str| p[k].as_str().unwrap_or("");
        let limit = |d: u64, max: u64| p["limit"].as_u64().unwrap_or(d).min(max) as usize;
        let session = || self.rt.sessions.get(if s("session").is_empty() { s("id") } else { s("session") });
        // A directory that is named here is read with this process's rights.
        let place = || -> Result<std::path::PathBuf> {
            match s("workspace") {
                "" => Ok(session()?.workspace.into()),
                _ if conn.role != Role::Operator => {
                    Err(RpcError::said(code::DENIED, Said::new("e.only_an_operator_may_name_a_directory")).into())
                }
                d => Ok(d.into()),
            }
        };
        Ok(match method {
            "ping" => json!({"at": now()}),
            "daemon.info" => self.info()?,
            "daemon.health" => {
                let mut v = self.health().await;
                v["paused"] = json!(self.rt.policy.paused());
                v["resources"] = json!(self.resources());
                v
            }
            "daemon.snapshot" => self.snapshot(p)?,
            "daemon.logs" => json!({"lines": self.log_tail(limit(200, 5000))?}),
            "daemon.stop" => {
                if self.mode != Mode::Daemon {
                    bail!(Said::new("e.this_is_not_a_daemon"));
                }
                self.stop_soon();
                json!({"stopping": true, "pid": std::process::id()})
            }

            "session.list" if p["live"] == true => {
                self.live_page(&conn.client, p["cursor"].as_str().unwrap_or(""), limit(100, 100).max(1))?
            }
            "session.list" if p["page"] == true => self.history_page(p, limit(100, 100).max(1))?,
            "session.list" => json!(self.summaries(&self.sessions(p["all"] == true)?)?),
            "session.profiles" => json!(self.rt.config.session_presets()),
            "session.check" => self.check_transcript(&session()?.id, None)?,
            "session.recover" => {
                let i = session()?;
                self.check_control(conn, &i.id)?;
                let _held = self.hold(&i.id).await?;
                self.check_control(conn, &i.id)?;
                self.check_transcript(&i.id, Some(&conn.user))?
            }
            "session.get" => {
                let i = session()?;
                let mut v = self.summary(&i)?;
                v["settings"] = healix_core::redact::redact_json(&json!(i.settings));
                v["objective"] = json!(i.objective);
                v["summary"] = json!(i.summary);
                v["steps"] = healix_core::redact::redact_json(&json!(self.rt.db.rows(
                    "SELECT id,title,status,result FROM tasks WHERE session_id=?1 AND rewound IS NULL ORDER BY created_at,rowid",
                    [&i.id]
                )?));
                v["recent_tasks"] = json!(self.tasks(&i.id, "", 20)?);
                v["attached"] = json!(self.clients(&i.id));
                v
            }
            "session.create" => self.summary(&self.create_session(serde_json::from_value(p.clone())?)?)?,
            "session.auto_history" => self.auto_history(&session()?.id)?,
            "session.auto_approve" => self.auto_approve(conn, p).await?,
            "session.update" => self.update_session(conn, p)?,
            "session.history" => {
                let i = session()?;
                let before = p["before"].as_i64().unwrap_or(i64::MAX);
                let h = self.rt.sessions.history_page(&i.id, before, limit(100, 1000))?;
                let v: Vec<Value> = h
                    .into_iter()
                    .map(|(q, m)| {
                        let mut m = json!(m);
                        // Provider metadata may contain private reasoning.
                        m.as_object_mut().map(|o| o.remove("meta"));
                        json!({"seq": q, "message": m})
                    })
                    .collect();
                json!(v)
            }
            "session.export" => {
                let id = session()?.id;
                let v = if p["pages"] == true {
                    self.rt.sessions.export_page(&id, &p["cursor"], EXPORT_PAGE)?
                } else {
                    self.rt.sessions.export(&id)?
                };
                // Before the work of making it presentable.
                let size = v.to_string().len();
                if size > proto::MAX_FRAME {
                    return Err(too_large(method, size).into());
                }
                healix_core::redact::redact_json(&v)
            }
            "session.context" => {
                let i = session()?;
                let a = lock(&self.activity).get(&i.id).cloned().unwrap_or_default();
                let active = self.rt.sessions.active(&i.id)?;
                let kind = if i.kind == "subagent" { "subagent" } else { crate::tasks::kind(&i.preset) };
                let images = self.rt.router.capabilities(i.settings.model.as_deref(), kind).is_ok_and(|c| c.images);
                let estimate = healix_agent::context::tokens(&healix_agent::context::assemble(&i, &active), images);
                let open = self.opened(&i.id);
                // Without a model there is no window to compare with.
                let (rt, info) = (self.rt.clone(), i.clone());
                let look = aside(aside::LIMIT, "list", std::path::Path::new(&i.workspace), move || {
                    let files =
                        healix_agent::instructions::overview(&rt, &info.id, std::path::Path::new(&info.workspace));
                    (healix_agent::context::usage(&rt, &info, open.as_deref(), kind).ok(), files.ok())
                });
                let (usage, files) = look.await.unwrap_or_default();
                json!({"cost": self.session_cost(&i.id)?, "instructions": files, "messages": active.len(), "compacted": !i.summary.is_empty(), "estimated_tokens": estimate,
                    "last_request_tokens": a.context_tokens, "last_request_cached": a.context_cached, "context_window": a.context_window, "usage": usage,
                    "input_tokens": i.input_tokens, "output_tokens": i.output_tokens, "cached_tokens": i.cached_tokens})
            }
            "session.attach" => {
                let v = self.attach(conn, p)?;
                if v["mode"] == "interactive" {
                    // It goes on by itself if a disk does not answer soon.
                    let _ = tokio::time::timeout(Duration::from_secs(3), self.settle_later(&session()?.id)).await;
                }
                v
            }
            "session.detach" => {
                let i = session()?;
                let was = lock(&self.conns).get_mut(&conn.no).and_then(|c| c.attached.remove(&i.id));
                self.release(conn, &i.id);
                if was.is_some() {
                    self.hub.emit(&i.id, None, "client.detached", json!({"client": conn.client, "name": conn.name}));
                }
                json!({"running": lock(&self.running).get(&i.id).map(|r| r.task.clone())})
            }
            "session.control" => {
                let i = session()?;
                if !self.take_control(conn, &i.id, p["takeover"] == true)? {
                    let l = lock(&self.leases).get(&i.id).map(|l| l.name.clone()).unwrap_or_default();
                    self.hub.emit(&i.id, None, "client.requested", json!({"client": conn.client, "name": conn.name}));
                    let mut e =
                        RpcError::said(code::CONTROLLED, Said::new("e.the_session_is_controlled_by").with("name", &l));
                    e.data["controller"] = json!(l);
                    return Err(e.into());
                }
                if let Some(c) = lock(&self.conns).get_mut(&conn.no) {
                    c.attached.insert(i.id.clone(), AttachMode::Interactive);
                }
                json!({"controller": conn.name})
            }
            "session.release" => {
                let i = session()?;
                self.release(conn, &i.id);
                if let Some(c) = lock(&self.conns).get_mut(&conn.no).and_then(|c| c.attached.get_mut(&i.id)) {
                    *c = AttachMode::ReadOnly;
                }
                json!({})
            }
            "session.interrupt" => {
                let i = session()?;
                if p.get("expected_task").is_some() {
                    self.busy_target(conn, &i.id, p)?;
                    let task = self
                        .interrupt_session(&i.id, &conn.user, Some(s("expected_task")))
                        .ok_or_else(|| Said::new("e.busy_task_changed"))?;
                    return Ok(json!({"task":task,"shells":0}));
                }
                self.check_control(conn, &i.id)?;
                let mut shells = 0;
                for (_, c) in lock(&self.shells).iter().filter(|(s, _)| *s == i.id) {
                    c.cancel();
                    shells += 1;
                }
                json!({"task": self.interrupt_session(&i.id, &conn.user, None), "shells": shells})
            }
            "session.pause" => {
                let i = session()?;
                self.revoke_auto(&i.id);
                self.adopt(&i.id)?;
                let task = {
                    let _control = lock(&self.task_control);
                    self.set_state(&i.id, "paused")?;
                    lock(&self.running).get(&i.id).map(|r| r.task.clone())
                };
                if let Some(t) = task {
                    self.pause_task(&t)?;
                }
                self.summary(&self.rt.sessions.get(&i.id)?)?
            }
            "session.resume" | "session.restart" => {
                let i = session()?;
                self.revoke_auto(&i.id);
                self.adopt(&i.id)?;
                self.require_readable(&i.id)?;
                if i.status == "archived" {
                    bail!(Said::new("e.the_session_is_archived_restore_it_first"));
                }
                if method == "session.restart" {
                    self.forget_choices(&i.id)?;
                }
                if matches!(i.state.as_str(), "paused" | "stopped" | "failed") {
                    self.set_state(&i.id, "idle")?;
                }
                for t in self.tasks(&i.id, "paused", 100)? {
                    self.resume_task(t["id"].as_str().unwrap_or(""))?;
                }
                self.wake.notify_one();
                self.summary(&self.rt.sessions.get(&i.id)?)?
            }
            "session.stop" => {
                let i = session()?;
                self.revoke_auto(&i.id);
                self.adopt(&i.id)?;
                self.set_state(&i.id, "stopped")?;
                self.interrupt_session(&i.id, &conn.user, None);
                self.stop_processes(&i.id).await;
                self.rt.mcp.leave(&self.rt, &i.id).await;
                if let Some(s) = self.opened(&i.id) {
                    self.session_ended(&s, "other", "stop");
                }
                self.summary(&self.rt.sessions.get(&i.id)?)?
            }
            "session.archive" | "session.restore" => {
                let i = session()?;
                self.revoke_auto(&i.id);
                let archive = method == "session.archive";
                if archive {
                    self.require_quiet(&i.id)?;
                }
                self.rt.sessions.archive(&i.id, archive)?;
                if archive {
                    self.rt.mcp.leave(&self.rt, &i.id).await;
                }
                if let Some(s) = self.opened(&i.id).filter(|_| archive) {
                    self.session_ended(&s, "other", "archive");
                }
                self.changed(&i.id, "session.updated")?;
                self.summary(&self.rt.sessions.get(&i.id)?)?
            }
            "session.delete" => {
                let i = session()?;
                self.revoke_auto(&i.id);
                if p["confirm"] != i.id.as_str() {
                    bail!(Said::new("e.deleting_needs_confirm_set_to_the_full"));
                }
                self.require_quiet(&i.id)?;
                self.stop_processes(&i.id).await;
                let open = lock(&self.open).remove(&i.id);
                self.rt.sessions.delete(&i.id)?;
                self.rt.mcp.leave(&self.rt, &i.id).await;
                healix_agent::grants::forget(&self.rt.db, &i.id, &conn.user)?;
                if let Some(s) = open {
                    self.session_ended(&s, "other", "delete");
                }
                lock(&self.planning).remove(&i.id);
                self.hub.emit("", None, "session.deleted", json!({"id": i.id, "name": i.label()}));
                json!({"deleted": i.id, "workspace_kept": i.workspace})
            }
            "session.fork" => {
                let i = session()?;
                if p.get("expected_task").is_some() {
                    self.busy_target(conn, &i.id, p)?;
                }
                self.require_readable(&i.id)?;
                let new = self.rt.sessions.branch(
                    &i.id,
                    p["name"].as_str(),
                    p["history"] != false,
                    lock(&self.running).contains_key(&i.id),
                )?;
                self.adopt(&new.id)?;
                let v = self.summary(&new)?;
                self.hub.emit(&new.id, None, "session.created", v.clone());
                v
            }
            "session.handoff" => {
                let from = session()?;
                self.require_readable(&from.id)?;
                let doc = self.handoff_text(&from, s("note"))?;
                if p["preview"] == true {
                    return Ok(json!({"handoff": doc}));
                }
                let to = if s("to").is_empty() {
                    let (permission, planning) = self.mode_now(&from)?;
                    let mut c: CreateSession = CreateSession {
                        name: p["name"].as_str().map(String::from),
                        profile: if s("profile").is_empty() { from.preset.clone() } else { s("profile").into() },
                        cwd: from.workspace.clone(),
                        permission: Some(permission),
                        planning: Some(planning),
                        ..Default::default()
                    };
                    c.model = from.settings.model.clone();
                    self.create_session(c)?
                } else {
                    self.rt.sessions.get(s("to"))?
                };
                if to.id == from.id {
                    bail!(Said::new("e.a_session_cannot_hand_off_to_itself"));
                }
                self.adopt(&to.id)?;
                self.require_readable(&to.id)?;
                let prompt = s("prompt");
                let task = if prompt.is_empty() {
                    self.rt.sessions.append(&to.id, &healix_providers::Message::user(&doc))?;
                    self.hub.emit(&to.id, None, "message.user", json!({"text": doc, "origin": "handoff"}));
                    Value::Null
                } else {
                    self.submit(Submit {
                        session: to.id.clone(),
                        prompt: format!("{prompt}\n\n{doc}"),
                        title: text::fit(prompt, 80),
                        background: true,
                        origin: "handoff".into(),
                        request_id: p["request_id"].as_str().map(String::from),
                        ..Default::default()
                    })?
                };
                json!({"session": self.summary(&self.rt.sessions.get(&to.id)?)?, "task": task, "handoff": doc})
            }
            "session.compact" => {
                let i = session()?;
                self.adopt(&i.id)?;
                self.require_readable(&i.id)?;
                self.check_control(conn, &i.id)?;
                self.require_quiet(&i.id)?;
                let open = self.session(&i, &Value::Null)?;
                // The model of the conversation has all of it in its cache.
                let kind = crate::tasks::kind(&i.preset);
                let r = healix_agent::context::compact(&self.rt, &open, kind, Some(s("focus")), &self.stop).await?;
                if let Some((before, after)) = r {
                    self.hub.emit(&i.id, None, "context.compacted", json!({"before": before, "after": after}));
                }
                json!({"compacted": r.is_some(), "before": r.map(|r| r.0), "after": r.map(|r| r.1)})
            }

            "session.summary" => json!({"summary": session()?.summary}),
            // A person's own version of what the model remembers.
            "session.summarize" => {
                let i = session()?;
                self.adopt(&i.id)?;
                self.require_readable(&i.id)?;
                self.check_control(conn, &i.id)?;
                self.require_quiet(&i.id)?;
                let text =
                    healix_core::redact::redact(p["text"].as_str().context(Said::new("e.text_is_missing"))?.trim());
                let caps = self.rt.router.capabilities(i.settings.model.as_deref(), "default")?;
                let (size, most) = (healix_core::text::estimate_tokens(&text), caps.context_window / 2);
                if size > most {
                    bail!(Said::new("e.the_summary_has_about_tokens_at_most").with("size", size).with("most", most));
                }
                self.rt.sessions.set_summary(&i.id, &text)?;
                self.rt.db.audit(&format!("user:{}", conn.user), "session.summary", &i.id, &json!({"tokens": size}))?;
                json!({"tokens": size})
            }

            "client.list" => json!(self.clients(&if s("session").is_empty() { String::new() } else { session()?.id })),
            "event.subscribe" => self.subscribe(conn, p)?,
            "event.unsubscribe" => {
                if let Some(t) = lock(&conn.subs).remove(s("sub")) {
                    t.cancel();
                }
                json!({})
            }
            "event.query" => {
                let mut f: Filter = serde_json::from_value(p["filter"].clone()).unwrap_or_default();
                if !f.session.is_empty() {
                    f.session = self.rt.sessions.get(&f.session)?.id;
                }
                let before = p["before"].as_i64().map_or_else(|| self.hub.tip(), |b| Ok(b - 1))?;
                json!(self.hub.latest(&f, before, p["since"].as_str(), limit(200, 5000))?)
            }

            "task.page" => {
                let mut v = json!({});
                self.task_page(&mut v, &p["cursor"], limit(1000, 10_000))?;
                v
            }
            "task.list" => {
                let sid = if s("session").is_empty() { String::new() } else { session()?.id };
                json!(self.tasks(&sid, s("state"), limit(200, 10_000))?)
            }
            "task.result" => json!(self.result_page(p)?),
            "task.get" => {
                let mut t = self.task(s("id"))?;
                let id = t["id"].as_str().unwrap_or_default().to_string();
                t["children"] =
                    json!(self.rt.db.rows("SELECT id,title,state FROM agent_tasks WHERE parent_id=?1", [&id])?);
                t["tools"] = json!(self.rt.db.rows(
                    "SELECT payload FROM session_events WHERE task_id=?1 AND kind IN ('tool.started','tool.completed','tool.failed') ORDER BY seq DESC LIMIT 30",
                    [&id],
                )?.into_iter().rev().map(|r| r["payload"].clone()).collect::<Vec<_>>());
                t
            }
            "task.logs" => {
                let t = self.task(s("id"))?;
                let f = Filter {
                    task: t["id"].as_str().unwrap_or("").into(),
                    exclude: vec!["message.delta".into(), "usage".into(), "task.progress".into()],
                    ..Default::default()
                };
                let seq = self.hub.tip()?;
                json!({"task": t, "seq": seq, "events": self.hub.latest(&f, seq, p["since"].as_str(), limit(500, 5000))?})
            }
            "task.wait" => {
                let end = Instant::now() + Duration::from_secs(p["timeout_secs"].as_u64().unwrap_or(30).min(60));
                let mut tip = self.hub.watch();
                loop {
                    let t = self.task(s("id"))?;
                    let state = t["state"].as_str().unwrap_or("");
                    if crate::tasks::finished(state)
                        || state == "paused"
                        || Instant::now() >= end
                        || self.stop.is_cancelled()
                    {
                        return Ok(t);
                    }
                    let _ = tokio::time::timeout(Duration::from_millis(500), tip.changed()).await;
                }
            }
            "task.submit" => {
                let mut p = p.clone();
                // Session and first prompt in one request, so that a repeated
                // request does not leave a second session behind.
                match p.as_object_mut().and_then(|o| o.remove("new_session")) {
                    None | Some(Value::Null) => {}
                    Some(n @ Value::Object(_)) => {
                        let mut n: CreateSession = serde_json::from_value(n).context("new_session")?;
                        n.request_id = p["request_id"].as_str().map(String::from);
                        p["session"] = json!(self.create_session(n)?.id);
                    }
                    Some(_) => bail!(Said::new("e.new_session_must_be_an_object")),
                }
                let mut t: Submit = serde_json::from_value(p)?;
                t.session = self.rt.sessions.get(&t.session)?.id;
                // Queued work may come from anybody who operates the daemon;
                // a conversation belongs to its controller.
                if !t.background {
                    self.check_control(conn, &t.session)?;
                }
                self.submit_from(t, Some(conn.no))?
            }
            "task.stop_command" => {
                // The web bridge fixes this name in its hello. Client names can
                // restrict access here, never grant it.
                if !conn.own || conn.name == "web" {
                    return Err(RpcError::said(code::DENIED, Said::new("e.interrupted_command_unknown")).into());
                }
                self.stop_interrupted(s("id"), s("command"), |sid| self.check_control(conn, sid))?
            }
            "task.cancel" => self.cancel_task(s("id"), &conn.user)?,
            "task.pause" => self.pause_task(s("id"))?,
            "task.resume" => {
                self.resume_reviewed(s("id"), p["reviewed_attempt"].as_u64(), |sid| self.check_control(conn, sid))?
            }
            "task.retry" => self.retry_task(s("id"), p["request_id"].as_str().map(String::from))?,
            "task.priority" => {
                self.set_priority(s("id"), serde_json::from_value::<Priority>(p["priority"].clone())?)?
            }

            "agent.list" if p.get("session").is_some() => {
                let root = self.rt.sessions.get(s("session"))?;
                json!(self.attached_agents(&root.id, self.hub.tip()?)?)
            }
            "agent.list" => json!(self.rt.subagents.list()),
            "agent.get" => {
                let id = self.rt.subagents.find(s("id"))?;
                let a = self.rt.subagents.list().into_iter().find(|a| a.id == id);
                let a = a.context(Said::new("e.no_such_subagent"))?;
                let mut v = json!(a);
                v["tools"] = json!(self.rt.db.rows(
                    "SELECT tool,summary,status,duration_ms,started_at FROM tool_executions WHERE session_id=?1 ORDER BY started_at DESC LIMIT 50",
                    [&a.session],
                )?);
                v
            }
            "agent.cancel" => {
                let id = self.rt.subagents.find(s("id"))?;
                let root = self.rt.subagents.owner(&id)?;
                self.check_control(conn, &root)?;
                self.rt.subagents.cancel_owned(&root, &id, None)?;
                json!({})
            }
            "agent.cancel_guarded" => {
                let root = s("session");
                let id = s("id");
                self.check_control(conn, root)?;
                let leases = lock(&self.leases);
                if s("server_id") != self.server_id
                    || s("run_id").is_empty()
                    || !leases
                        .get(root)
                        .is_some_and(|l| l.client == conn.client && l.user == conn.user && l.gone_since.is_none())
                {
                    bail!(Said::new("e.busy_task_changed"));
                }
                self.rt.subagents.cancel_owned(root, id, Some(s("run_id")))?;
                json!({})
            }

            "approval.list" => json!(self.approvals(p["all"] != true)?),
            "approval.get" => self.approval(s("id"))?,
            "grant.list" => {
                let i = if s("session").is_empty() { None } else { Some(session()?) };
                self.grant_list(i.as_ref(), p["all"] == true)?
            }
            "grant.check" => {
                place()?;
                self.check_grant(p).await?
            }
            "grant.add" => self.add_grant(p, &conn.user).await?,
            "grant.withdraw" => self.withdraw_grants(p, &conn.user)?,
            "grant.answer" => self.answer_list(p, &conn.user)?,
            "grant.report" => {
                let i = if s("session").is_empty() { String::new() } else { session()?.id };
                self.grant_report(&i, s("since"))?
            }
            "question.answer" => {
                let i = session()?;
                self.check_control(conn, &i.id)?;
                self.answer(&i.id, s("question"), p["text"].as_str().map(String::from))?;
                json!({})
            }

            "plan.answer" => {
                let i = session()?;
                self.check_control(conn, &i.id)?;
                self.answer_plan(&i, p, &conn.user)?;
                self.summary(&self.rt.sessions.get(&i.id)?)?
            }

            "workspace.list" => json!(self.workspaces()?),
            "workspace.get" => {
                let mut w = self.workspace(s("name"))?;
                w["status"] = self.workspace_status(w["path"].as_str().unwrap_or(""));
                w
            }
            "workspace.status" => self.workspace_status(&session()?.workspace),
            "workspace.add" => self.add_workspace(
                s("name"),
                s("path"),
                if s("policy").is_empty() { "coordinated" } else { s("policy") },
            )?,
            "workspace.remove" => {
                self.remove_workspace(s("name"))?;
                json!({"files_kept": true})
            }

            "command.active" => {
                let i = session()?;
                let mut v = lock(&self.commands).list(&i.id);
                v["background"]=Value::Array(self.rt.procs.list().into_iter().filter(|p|p.owner==i.id).map(|p|{
                    json!({"id":p.id,"session_id":p.owner,"host_id":self.server_id,"instance_id":self.instance_id,
                           "summary":text::fit(&healix_core::redact::redact(&text::strip_ansi(&p.command)),500),
                           "bytes":p.output_bytes,"runtime_secs":p.runtime_secs,"exit_code":p.exit_code,
                           "running":p.running,"cancellable":false})
                }).collect());
                v
            }
            "command.background" => {
                let i = session()?;
                self.check_control(conn, &i.id)?;
                let unavailable = || Said::new("e.background_unavailable");
                // Do not hold either a lease or the output map over a policy
                // or database read. Check the exact attempt again at commit.
                let ticket = lock(&self.commands).candidate(&i.id, p);
                if let Some((tool, h)) = ticket {
                    let open = self.opened(&i.id).ok_or_else(unavailable)?;
                    if !self.rt.tool_allowed(&open, "process_start")
                        || !self.rt.tool_allowed(&open, &tool)
                        || open.planning()
                        || open.live().auto.active()
                        || !self.rt.policy.may_background(&tool, &h.assessment, open.permission(), &open.workspace)
                        || self
                            .rt
                            .db
                            .count("SELECT count(*) FROM approvals WHERE session_id=?1 AND status='pending'", [&i.id])?
                            > 0
                        || lock(&self.questions).contains_key(&i.id)
                    {
                        bail!(unavailable());
                    }
                } else if lock(&self.commands).receipt(&i.id, p).is_none() {
                    bail!(unavailable());
                }
                let leases = lock(&self.leases);
                if self.stop.is_cancelled()
                    || self.under_pressure.load(std::sync::atomic::Ordering::Relaxed)
                    || !leases
                        .get(&i.id)
                        .is_some_and(|l| l.client == conn.client && l.user == conn.user && l.gone_since.is_none())
                {
                    bail!(Said::new("e.busy_task_changed"));
                }
                let id = lock(&self.commands).promote(self, &i.id, p).ok_or_else(unavailable)?;
                json!({"id":id, "instance_id": self.instance_id})
            }
            "command.stop" => {
                let i = session()?;
                self.check_control(conn, &i.id)?;
                let leases = lock(&self.leases);
                if !leases
                    .get(&i.id)
                    .is_some_and(|l| l.client == conn.client && l.user == conn.user && l.gone_since.is_none())
                    || !lock(&self.commands).stop(&i.id, p)
                {
                    bail!(Said::new("e.busy_task_changed"));
                }
                json!({"requested":true})
            }
            "process.list" => json!(self.processes()?),
            "process.output" => {
                let info = self.rt.procs.status(s("id"))?;
                if p.get("session").is_some() && session()?.id != info.owner
                    || p.get("instance_id").is_some() && p["instance_id"] != self.instance_id
                {
                    bail!(Said::new("e.no_background_process").with("id", s("id")));
                }
                let (t, next, partial) = self.rt.procs.display_output(s("id"), p["since"].as_u64().unwrap_or(0))?;
                json!({"text": text::progress(&t), "next": next, "partial":partial,"running":info.running,
                       "bytes":info.output_bytes,"exit_code":info.exit_code,"instance_id":self.instance_id})
            }
            "process.stop_guarded" => {
                let i = session()?;
                self.check_control(conn, &i.id)?;
                {
                    let leases = lock(&self.leases);
                    if p["host_id"] != self.server_id
                        || p["instance_id"] != self.instance_id
                        || !leases
                            .get(&i.id)
                            .is_some_and(|l| l.client == conn.client && l.user == conn.user && l.gone_since.is_none())
                        || !self.rt.procs.request_stop(&i.id, s("id"))
                    {
                        bail!(Said::new("e.busy_task_changed"));
                    }
                }
                let info = self.rt.procs.stop(s("id")).await?;
                json!({"id":info.id, "running":info.running, "exit_code":info.exit_code})
            }
            "process.stop" => json!(self.rt.procs.stop(s("id")).await?),
            "model.list" => {
                // Asking the services uses this process's keys.
                if p["online"] == true && conn.role != Role::Operator {
                    return Err(
                        RpcError::said(code::DENIED, Said::new("e.only_an_operator_may_ask_the_services")).into()
                    );
                }
                let (models, problems) = self.rt.router.models(p["online"] == true).await;
                json!({"models": models, "problems": problems})
            }
            // Reads the settings again, but takes only providers and models from
            // them. Everything else needs a restart.
            "provider.reload" => {
                let new = healix_core::Config::load(&self.rt.paths.config_file())?;
                if let Some(p) = new.validate().first() {
                    bail!(Said::new("e.the_settings_cannot_be_used").with("problem", p));
                }
                let problems = self.rt.router.reload(&new);
                self.rt.db.audit(&format!("user:{}", conn.user), method, "", &json!({"problems": problems}))?;
                json!({"providers": new.providers.keys().collect::<Vec<_>>(), "problems": problems})
            }
            "provider.list" => json!(self.rt.router.stats()),
            "resource.snapshot" => self.resources(),
            "tool.list" => {
                let all = match session() {
                    Ok(i) => self.rt.registry.all(std::path::Path::new(&i.workspace)),
                    Err(_) => self.rt.registry.every(),
                };
                json!(all.iter().map(|t| t.describe()).collect::<Vec<_>>())
            }
            "command.list" => {
                let (commands, problems) = healix_agent::custom::discover(&self.rt, &place()?);
                let (problems, say) = Problem::listed(&problems);
                json!({"commands": commands, "problems": problems, "problems_say": say})
            }
            // Names only, for completing `@name` in a prompt.
            "file.find" => {
                let (dir, query) = (place()?, s("query").to_string());
                let files = tokio::task::spawn_blocking(move || healix_agent::find::find(&dir, &query, 50)).await?;
                json!({"files": files})
            }
            "command.expand" => {
                json!({"prompt": healix_agent::custom::expand(&self.rt, &place()?, s("name"), s("arguments"))?})
            }
            "mcp.oauth.login" => {
                let id = session().ok().map(|i| i.id);
                let r = self.rt.mcp.login(&self.rt, conn.no, s("name"), s("session"), p["client_id"].as_str()).await;
                self.audit_login(conn, method, s("name"), id, if r.is_ok() { "started" } else { "failed" });
                let address = r?;
                json!({"address":address})
            }
            "mcp.oauth.complete" => {
                let id = session().ok().map(|i| i.id);
                let r = self.rt.mcp.complete(&self.rt, conn.no, s("name"), s("session"), s("callback")).await;
                self.audit_login(conn, method, s("name"), id, if r.is_ok() { "authorized" } else { "failed" });
                r?;
                json!({"authorized":true})
            }
            "mcp.oauth.logout" => {
                let r = self.rt.mcp.logout(&self.rt, s("name")).await;
                let id = r.as_ref().ok().cloned().flatten();
                self.audit_login(conn, method, s("name"), id, if r.is_ok() { "logged_out" } else { "failed" });
                r?;
                json!({"authorized":false})
            }
            "mcp.list" => json!(self.rt.mcp.status(&self.rt, &place()?).await),
            "mcp.test" => json!({"tools": self.rt.mcp.test(&self.rt, &place()?, s("name")).await?}),
            // Whether a server that a project proposes may be used.
            "mcp.decide" => {
                let yes = p["allow"].as_bool().context(Said::new("e.allow_must_be_true_or_false"))?;
                let dir = place()?;
                healix_agent::mcp::answer(&self.rt, &dir, s("name"), s("fingerprint"), yes)?;
                let what = json!({"workspace": dir, "fingerprint": s("fingerprint"), "allow": yes});
                self.rt.db.audit(&format!("user:{}", conn.user), "mcp.decide", s("name"), &what)?;
                json!({"name": s("name"), "allow": yes})
            }
            "hooks.list" => healix_agent::project_hooks::status(&self.rt, &place()?).await,
            // Whether the hooks in the settings of a project may run.
            "hooks.decide" => {
                let yes = p["allow"].as_bool().context(Said::new("e.allow_must_be_true_or_false"))?;
                let (rt, dir, user) = (self.rt.clone(), place()?, conn.user.clone());
                let ws = dir.clone();
                let fingerprint = s("fingerprint").to_string();
                let answer = move || {
                    healix_agent::project_hooks::answer(&rt, &dir, &fingerprint, yes, &user)?;
                    healix_agent::grants::without_reason(&rt.db)
                };
                let over =
                    aside(healix_agent::project_hooks::WAITING, "decide hooks", &ws, answer).await.context(LATE)??;
                self.withdraw_questions(&over)?;
                json!({"allow": yes})
            }

            // Files with instructions, and why others are not taken in.
            "instruction.list" => {
                let (rt, dir, id) = (self.rt.clone(), place()?, s("session").to_string());
                let ws = dir.clone();
                let look = move || healix_agent::instructions::overview(&rt, &id, &dir);
                json!(aside(aside::LIMIT, "list", &ws, look).await.context(LATE)??)
            }
            // Whether one outside the project may be taken in there.
            "instruction.decide" => {
                let yes = p["allow"].as_bool().context(Said::new("e.allow_must_be_true_or_false"))?;
                let dir = place()?;
                let (rt, ws) = (self.rt.clone(), dir.clone());
                let (id, print) = (s("session").to_string(), s("fingerprint").to_string());
                let by = format!("user:{}", conn.user);
                let answer = move || healix_agent::instructions::answer(&rt, &by, &id, &ws, &print, yes);
                let file = aside(aside::LIMIT, "decide", &dir, answer).await.context(LATE)??;
                json!({"path": file, "allow": yes})
            }
            "agent.definitions" => {
                let (agents, left) = healix_agent::agents::known(&self.rt, &place()?).await?;
                json!({"agents": agents, "left": left})
            }

            "session.changes" => json!(healix_agent::undo::changes(&self.rt, &session()?.id)?),
            "session.file_changes" => {
                let i = session()?;
                let last = self.rt.db.tx(|c| healix_agent::rewind::newest(c, &i.id))?;
                let mut files =
                    healix_agent::undo::file_changes(&self.rt, std::path::Path::new(&i.workspace), &i.id, last).await?;
                if conn.role != Role::Operator || !self.can_undo_file(&i)? || self.check_control(conn, &i.id).is_err() {
                    for file in &mut files {
                        file["can_undo"] = Value::Bool(false);
                    }
                }
                Value::Array(files)
            }
            "session.undo" | "session.undo_file" | "session.redo" | "session.rewind" => {
                let i = session()?;
                self.adopt(&i.id)?;
                self.require_readable(&i.id)?;
                self.check_control(conn, &i.id)?;
                // A task that waits for the files must not hide why it waits.
                if healix_agent::undo::unfinished(&self.rt.db, &i.id)?.is_none() {
                    self.require_quiet(&i.id)?;
                }
                let mut files = true;
                let mut last = None;
                let discard = match &p["discard"] {
                    Value::Null | Value::Bool(false) => Discard::No,
                    Value::Bool(true) => Discard::All,
                    v => Discard::Only(
                        serde_json::from_value(v.clone()).context(Said::new("e.discard_is_a_list_of_files_or"))?,
                    ),
                };
                let mut order = Order { what: What::Undo, discard, conversation: false, by: conn.user.clone() };
                match method {
                    "session.undo_file" => {
                        if order.discard != Discard::No {
                            bail!(Said::new("undo.unavailable"));
                        }
                        order.what = What::File(p["file_id"].as_i64().context(Said::new("undo.unavailable"))?);
                        last = Some(p["last"].as_i64().context(Said::new("undo.unavailable"))?);
                    }
                    "session.redo" => order.what = What::Redo,
                    "session.rewind" => {
                        order.what = What::Since(p["point"].as_i64().context(Said::new("e.point_is_missing"))?);
                        last =
                            Some(p["last"].as_i64().context(Said::new("e.last_is_missing_the_newest_message_that"))?);
                        (order.conversation, files) = (p["conversation"] == true, p["files"] == true);
                        if !order.conversation && !files {
                            bail!(Said::new("e.say_what_goes_back_conversation_files_or"));
                        }
                    }
                    _ => {}
                }
                if files && self.workspace_policy(&i.workspace)? == "read_only" {
                    return Err(RpcError::said(code::DENIED, Said::new("e.this_workspace_is_read_only")).into());
                }
                let _reserved = self.reserve(&i.id).await?;
                // Something may have been sent before that.
                self.require_quiet(&i.id)?;
                self.check_control(conn, &i.id)?;
                if matches!(order.what, What::File(_)) && !self.can_undo_file(&self.rt.sessions.get(&i.id)?)? {
                    return Err(RpcError::said(code::DENIED, Said::new("undo.unavailable")).into());
                }
                self.go_back(&i, &order, files, last).await?
            }
            "session.leave_files" => {
                let i = session()?;
                self.adopt(&i.id)?;
                self.check_control(conn, &i.id)?;
                self.leave_files(&i.id, &conn.user).await?
            }
            "session.points" => {
                let id = session()?.id;
                // First: what comes in between makes the list outdated.
                let last = self.rt.db.tx(|c| healix_agent::rewind::newest(c, &id))?;
                json!({"points": healix_agent::rewind::points(&self.rt, &id)?, "last": last})
            }
            "session.shell" => {
                let i = session()?;
                self.adopt(&i.id)?;
                self.require_readable(&i.id)?;
                self.check_control(conn, &i.id)?;
                let command = s("command").trim();
                if command.is_empty() {
                    bail!(Said::new("e.the_command_is_empty"));
                }
                let open = self.session(&i, &Value::Null)?;
                let stop = self.stop.child_token();
                lock(&self.shells).push((i.id.clone(), stop.clone()));
                let watch = crate::commands::CommandUi {
                    server: self.me.clone(),
                    session: i.id.clone(),
                    task: healix_core::new_id("shell"),
                    attempt: healix_core::new_id("cmd"),
                    operator: true,
                    task_attempt: 0,
                };
                let task_id = watch.task.clone();
                let attempt_id = watch.attempt.clone();
                let r = self.rt.operator_shell_live(&open, command, &conn.user, &stop, Arc::new(watch)).await;
                stop.cancel();
                lock(&self.shells).retain(|(_, c)| !c.is_cancelled());
                let out = r?;
                let shown = healix_core::redact::redact(command);
                let text = healix_core::text::progress(&out.program_preview(16 * 1024).0);
                let body = healix_agent::prompt::untrusted("shell", &out.text);
                self.tell(&i, &format!("the operator ran `{shown}` in the workspace. Its output:\n{body}\n"))?;
                let v = json!({"command": shown, "text": text, "ok": !out.is_error, "by": conn.user, "task_id":task_id,"attempt_id":attempt_id});
                self.hub.emit(&i.id, None, "shell.completed", v.clone());
                v
            }
            "skill.list" => {
                let dir = session().map(|s| s.workspace).unwrap_or_default();
                let (skills, problems) = self.rt.skills.discover(std::path::Path::new(&dir));
                let (problems, say) = Problem::listed(&problems);
                json!({"skills": skills, "problems": problems, "problems_say": say})
            }
            "memory.search" => {
                let scopes = match session() {
                    Ok(i) => healix_agent::memory::scopes(&*self.session(&i, &Value::Null)?).1,
                    Err(_) => vec![],
                };
                json!(healix_agent::memory::search(&self.rt.db, s("query"), limit(20, 200), &scopes)?)
            }
            "memory.get" => healix_agent::memory::get(&self.rt.db, s("id"))?,
            "memory.save" => {
                let scope = match session() {
                    Ok(i) => healix_agent::memory::scopes(&*self.session(&i, &Value::Null)?).0,
                    Err(_) => "shared".into(),
                };
                let content = s("content").trim();
                if content.is_empty() {
                    bail!(Said::new("e.the_memory_is_empty"));
                }
                let title = match s("title") {
                    "" => healix_core::text::fit(content.lines().next().unwrap_or(""), 80),
                    t => t.into(),
                };
                let id =
                    healix_agent::memory::save(&self.rt.db, "fact", &title, content, s("tags"), "operator", &scope)?;
                healix_agent::memory::get(&self.rt.db, &id)?
            }
            "memory.update" => {
                let m = healix_agent::memory::get(&self.rt.db, s("id"))?;
                let content = s("content").trim();
                if content.is_empty() {
                    bail!(Said::new("e.the_memory_is_empty_delete_it_instead"));
                }
                healix_agent::memory::update(&self.rt.db, m["id"].as_str().unwrap_or(""), content)?;
                healix_agent::memory::get(&self.rt.db, m["id"].as_str().unwrap_or(""))?
            }
            "memory.delete" => {
                let m = healix_agent::memory::get(&self.rt.db, s("id"))?;
                json!({"deleted": healix_agent::memory::delete(&self.rt.db, m["id"].as_str().unwrap_or(""))?})
            }
            "policy.status" => json!({"paused": self.rt.policy.paused(),
                "remediation_disabled": self.rt.db.get(healix_agent::policy::KV_REMEDIATION_OFF)?.is_some(),
                "profile": self.rt.config.policy.profile, "daemon_profile": self.rt.config.policy.daemon_profile}),
            "policy.pause" => {
                {
                    let _one = lock(&self.modes);
                    self.rt.db.set(healix_agent::policy::KV_PAUSED, &conn.user)?;
                    for (id, l) in lock(&self.leases).iter_mut() {
                        self.clear_auto(id, l);
                    }
                }
                self.hub.emit("", None, "policy.changed", json!({"paused": true, "by": conn.user}));
                json!({"paused": true})
            }
            "policy.resume" => {
                self.rt.db.unset(healix_agent::policy::KV_PAUSED)?;
                self.hub.emit("", None, "policy.changed", json!({"paused": false, "by": conn.user}));
                json!({"paused": false})
            }
            "policy.remediation" => {
                let on = p["enabled"].as_bool().context("enabled")?;
                let k = healix_agent::policy::KV_REMEDIATION_OFF;
                if on {
                    self.rt.db.unset(k)?
                } else {
                    self.rt.db.set(k, &conn.user)?
                }
                json!({"enabled": on})
            }
            "audit.list" => {
                json!(self.rt.db.rows("SELECT * FROM audit ORDER BY seq DESC LIMIT ?1", [limit(100, 5000) as i64])?)
            }
            _ => self.ops_call(method, p, &conn.user).await?,
        })
    }

    fn require_quiet(&self, session: &str) -> Result<()> {
        if let Some(t) = self.tasks(session, "active", 1)?.first() {
            bail!(
                Said::new("e.task_is_cancel_it_or_wait_first")
                    .with("id", t["id"].as_str().unwrap_or(""))
                    .with("state", t["state"].as_str().unwrap_or("active"))
            );
        }
        Ok(())
    }

    /// Let the model know what a person did, with its next request.
    pub(crate) fn tell(&self, i: &healix_agent::SessionInfo, text: &str) -> Result<()> {
        let open = self.session(i, &Value::Null)?;
        // Held so that no turn starts in between: a message between a call
        // and its result would break the conversation.
        let running = lock(&self.running);
        if running.contains_key(&i.id) {
            open.live().inbox.push(text.into());
        } else {
            // Calls of a turn that failed can still be without results.
            self.rt.sessions.repair(&i.id)?;
            self.rt.sessions.append(&i.id, &healix_providers::Message::notice(text))?;
        }
        Ok(())
    }

    /// Whether a change of the mode could permit more than applies now. That
    /// takes control of the session. Anybody who may work with it can lower
    /// what it may do, because stopping something must not have to wait.
    fn permits_more(&self, i: &healix_agent::SessionInfo, p: &Value) -> Result<bool> {
        let leaves = p["planning"] == false || p["accept_edits"] == false && p["permission"].is_null();
        if p["accept_edits"] == true || i.planning && leaves {
            return Ok(true);
        }
        let now = if i.planning { Profile::ReadOnly } else { i.profile };
        Ok(match &p["permission"] {
            Value::Null => false,
            want => {
                let want: Profile = serde_json::from_value(want.clone()).context("permission")?;
                self.cap(want, now) != want
            }
        })
    }

    fn allowed_profile(&self, i: &healix_agent::SessionInfo, p: &Value) -> Result<Profile> {
        let want: Profile = serde_json::from_value(p["permission"].clone()).context("permission")?;
        let c = &self.rt.config.policy;
        let ceiling = if i.kind == "chat" { c.profile } else { c.daemon_profile };
        if self.cap(want, ceiling) != want {
            bail!(Said::new("e.the_operator_s_policy_permits_at_most").with("ceiling", name_of(ceiling)));
        }
        Ok(want)
    }

    // A picker changes one setting of an idle chat. Ordinary updates
    // retain their existing behavior, including emergency restrictions.
    fn check_picker(&self, conn: &Conn, i: &healix_agent::SessionInfo, p: &Value) -> Result<()> {
        let stale = || Said::new("e.session_choice_changed");
        let mut keys: Vec<_> = p
            .as_object()
            .context(stale())?
            .keys()
            .map(String::as_str)
            .filter(|k| !matches!(*k, "request_id" | "session" | "expected_mode"))
            .collect();
        keys.sort_unstable();
        let valid = match keys.as_slice() {
            ["effort"] => p["effort"].is_string() && p["expected_mode"].get("effort").is_some(),
            ["model"] => p["model"].as_str().is_some_and(|m| !m.is_empty()),
            ["planning"] => p["planning"] == true,
            ["accept_edits", "permission"] => {
                p["permission"].is_string()
                    && p["accept_edits"].is_boolean()
                    && (p["accept_edits"] == false || p["permission"] == "interactive")
            }
            _ => false,
        };
        if !valid || i.kind != "chat" || i.status != "active" || p["session"] != i.id {
            bail!(stale());
        }
        self.require_quiet(&i.id)?;
        let now = self.summary(i)?;
        let mut expected = json!({
            "model": now["model"], "permission": now["permission"],
            "accept_edits": now["accept_edits"], "planning": now["planning"],
            "auto_approve": now["auto_approve"].is_object()
        });
        // A previous browser can still update a model or permission.
        if p["expected_mode"].get("effort").is_some() {
            expected["effort"] = now["effort"].clone();
        }
        if p["expected_mode"] != expected {
            bail!(stale());
        }
        let conns = lock(&self.conns);
        if conns.get(&conn.no).and_then(|c| c.attached.get(&i.id)) != Some(&AttachMode::Interactive)
            || !lock(&self.leases)
                .get(&i.id)
                .is_some_and(|l| l.client == conn.client && l.user == conn.user && l.gone_since.is_none())
        {
            bail!(stale());
        }
        Ok(())
    }

    fn update_session(&self, conn: &Conn, p: &Value) -> Result<Value> {
        let level = !p["permission"].is_null() || p["accept_edits"].is_boolean();
        if level && p["planning"] == true {
            bail!(Said::new("e.choose_planning_or_a_permission_not_both"));
        }
        // One change of the mode after the other, and none beside an answer
        // to a plan.
        let _one = lock(&self.modes);
        let i = self.rt.sessions.get(p["session"].as_str().unwrap_or(""))?;
        if p.get("expected_mode").is_some() {
            self.check_picker(conn, &i, p)?;
            // Reject a disallowed choice before touching existing consent.
            if !p["permission"].is_null() {
                self.allowed_profile(&i, p)?;
            }
        }
        // Before anything of the request is done.
        let raises = !p["permission"].is_null() && p["permission"] != "read_only" || p["accept_edits"] == true;
        if raises && i.only_reads() {
            bail!(Said::new("e.the_subagent_only_reads"));
        }
        if self.permits_more(&i, p)? {
            self.check_control(conn, &i.id)?;
        }
        let effort = if !p["effort"].is_null() {
            self.check_control(conn, &i.id)?;
            let level = p["effort"].as_str().context(Said::new("effort.invalid"))?;
            Some(crate::server::effort(Some(level))?)
        } else {
            None
        };
        let db = &self.rt.db;
        if let Some(n) = p["name"].as_str() {
            self.rt.sessions.rename(&i.id, (!n.is_empty()).then_some(n))?;
        }
        if let Some(t) = p["title"].as_str() {
            let t = healix_core::redact::redact(&text::strip_ansi(t).replace(char::is_control, " "));
            self.rt.sessions.set_title(&i.id, &text::fit(t.trim(), 100))?;
        }
        if let Some(d) = p["description"].as_str() {
            db.exec("UPDATE sessions SET description=?2 WHERE id=?1", [&i.id, d])?;
        }
        if p["labels"].is_array() {
            db.exec("UPDATE sessions SET labels=?2 WHERE id=?1", [&i.id, &p["labels"].to_string()])?;
        }
        let mut st = i.settings.clone();
        if let Some(effort) = effort {
            st.effort = effort;
        }
        if let Some(m) = p["model"].as_str() {
            if !m.is_empty() {
                self.rt.router.parse(m).map_err(|e| anyhow::anyhow!("{e}"))?;
            }
            st.model = (!m.is_empty()).then(|| m.to_string());
        }
        if !p["priority"].is_null() {
            st.priority = serde_json::from_value(p["priority"].clone()).context("priority")?;
        }
        if let Some(t) = p["instructions"].as_str() {
            st.instructions = t.into();
        }
        if !p["token_budget"].is_null() {
            st.token_budget = p["token_budget"].as_u64().filter(|n| *n > 0);
        }
        if let Some(n) = p["notify"].as_bool() {
            st.notify = n;
        }
        if st != i.settings || level || p["planning"].is_boolean() {
            self.revoke_auto(&i.id);
        }
        if st != i.settings {
            self.rt.sessions.update_settings(&i.id, &st)?;
        }
        if !p["permission"].is_null() {
            let want = self.allowed_profile(&i, p)?;
            db.exec("UPDATE sessions SET profile=?2 WHERE id=?1", [&i.id, &name_of(want)])?;
        }
        if p["planning"] == true {
            self.begin_planning(&i)?;
        }
        if level {
            // Applies at once, also to a task that runs.
            let new = self.rt.sessions.get(&i.id)?;
            let fixed = self.workspace_policy(&new.workspace)? == "read_only";
            let open = self.opened(&i.id);
            if let Some(s) = &open {
                let mut live = s.live();
                live.permission = Some(if fixed { Profile::ReadOnly } else { new.profile });
                live.accept_edits = false;
            }
            if p["accept_edits"] == true {
                self.adopt(&i.id)?;
                let open = open.map_or_else(|| self.open_session(&new, &Value::Null), Ok)?;
                open.live().accept_edits = true;
            }
        }
        if i.planning && (level || p["planning"] == false) {
            // Another mode ends planning; without one it is as before. Only
            // now, so that nothing runs with a level that nobody chose.
            // What was accepted before is remembered by the open session, and
            // so ends with this process.
            let before = || self.opened(&i.id).is_some_and(|o| o.live().accept_edits);
            let edits = if level { p["accept_edits"] == true } else { before() };
            self.end_planning(&i.id, edits)?;
            self.close_plan(&i.id);
        }
        self.updated_summary(&i.id)
    }

    /// Match the reply to the exact snapshot published on the independent event feed.
    fn updated_summary(&self, id: &str) -> Result<Value> {
        let info = self.rt.sessions.get(id)?;
        let mut summary = self.summary(&info)?;
        if info.kind != "subagent" {
            let seq = self.hub.emit(id, None, "session.updated", summary.clone());
            summary["session_seq"] = json!(seq);
        }
        Ok(summary)
    }

    fn clients(&self, session: &str) -> Vec<Value> {
        // Match hello and require_quiet: a client listing may overlap a new connection.
        let connections = lock(&self.conns);
        let leases = lock(&self.leases);
        connections
            .values()
            .filter(|c| session.is_empty() || c.attached.contains_key(session))
            .map(|c| {
                let controls: Vec<&String> =
                    leases.iter().filter(|(_, l)| l.client == c.client).map(|(s, _)| s).collect();
                json!({"id": c.client, "name": c.name, "user": c.user, "role": c.role, "connected_at": c.since,
                    "attached": c.attached, "controls": controls})
            })
            .collect()
    }

    fn log_tail(&self, n: usize) -> Result<Vec<String>> {
        let mut files: Vec<_> = std::fs::read_dir(&self.rt.paths.log_dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|f| f.to_string_lossy().starts_with(brand::BIN_NAME)))
            .collect();
        files.sort();
        let Some(f) = files.last() else { return Ok(vec![]) };
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(f)?;
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(2 * 1024 * 1024)))?;
        let mut b = vec![];
        f.read_to_end(&mut b)?;
        let t = String::from_utf8_lossy(&b).into_owned();
        let mut v: Vec<String> = t.lines().rev().take(n).map(healix_core::redact::redact).collect();
        v.reverse();
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_handler_that_panics_answers_and_leaves_nothing_behind() {
        static GATES: std::sync::LazyLock<Gates> = std::sync::LazyLock::new(Default::default);
        let work = |panics: bool| async move {
            let turn = Turn::new(&GATES, "req");
            let _one = turn.gate.lock().await;
            tokio::task::yield_now().await;
            assert!(!panics, "a mistake in a handler");
            Ok(json!(1))
        };
        // The second waits for the first, and has its turn although that panics.
        let (a, b) = tokio::join!(answered("session.shell", work(true)), answered("session.shell", work(false)));
        assert_eq!(a.unwrap_err().data["reason"], "unknown_outcome");
        assert_eq!(b.unwrap(), 1);
        assert!(lock(&GATES).is_empty());
        // Nothing is unknown after a question.
        let e = answered("session.list", work(true)).await.unwrap_err();
        assert_eq!((e.code, e.data["reason"].as_str()), (code::FAILED, Some("no_answer")));
        assert!(lock(&GATES).is_empty());
    }

    #[test]
    fn a_check_that_fails_is_done_again_and_not_called_healthy() {
        let c = Mutex::new(Checked { running: true, ..Default::default() });
        assert!(!lock(&c).due());
        let ok = |safe_mode| lock(&c).health(safe_mode)["ok"].clone();
        assert_eq!((ok(false), ok(true)), (Value::Null, json!(false)));
        for check in [|| panic!("a mistake in the check"), || bail!("no such file")] as [fn() -> Result<Vec<String>>; 2]
        {
            Checked::look(&c, check);
            let mut now = lock(&c);
            let v = now.health(false);
            assert_eq!((&v["ok"], &v["database_state"], now.running), (&json!(false), &json!("damaged"), false), "{v}");
            now.at = Instant::now().checked_sub(CHECK_AGAIN * 2).map(|t| (t, String::new()));
            assert!(now.due());
            now.running = true;
        }
        Checked::look(&c, || Ok(vec![]));
        assert_eq!(lock(&c).health(false)["ok"], true);
    }
}

#[cfg(test)]
mod lock_order {
    use super::*;

    #[tokio::test]
    async fn listing_clients_cannot_hold_leases_while_waiting_for_hello() {
        let root = tempfile::tempdir().unwrap();
        let paths = healix_core::Paths::under(root.path());
        paths.ensure().unwrap();
        let db = healix_storage::Db::open(&paths.database()).unwrap();
        let config = healix_core::Config::parse_toml(
            "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n",
            &root.path().join("config"),
        )
        .unwrap();
        let rt = healix_agent::Runtime::new(config, paths, db).unwrap();
        let s = Server::start(rt, crate::Options { mode: Mode::Standalone, safe_mode: false }).await.unwrap();
        let available = {
            let hello = lock(&s.conns);
            let (tx, rx) = std::sync::mpsc::channel();
            let other = s.clone();
            let listing = std::thread::spawn(move || {
                tx.send(()).unwrap();
                other.clients("")
            });
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            let available = s.leases.try_lock().is_ok();
            drop(hello);
            listing.join().unwrap();
            available
        };
        s.shutdown().await;
        assert!(available, "hello needs leases while it holds connections");
    }
}

#[cfg(test)]
mod interrupted {
    use super::*;

    #[tokio::test]
    async fn a_lost_read_command_stays_interrupted_and_stop_checks_session_access() {
        let root = tempfile::tempdir().unwrap();
        let paths = healix_core::Paths::under(root.path());
        paths.ensure().unwrap();
        let db = healix_storage::Db::open(&paths.database()).unwrap();
        let config = healix_core::Config::parse_toml(
            "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n",
            &root.path().join("config"),
        )
        .unwrap();
        let rt = healix_agent::Runtime::new(config, paths, db).unwrap();
        let s = Server::start(rt, crate::Options { mode: Mode::Standalone, safe_mode: false }).await.unwrap();
        let sid = s
            .create_session(CreateSession { cwd: root.path().to_string_lossy().into(), ..Default::default() })
            .unwrap()
            .id;
        s.rt.db
            .exec(
                "INSERT INTO agent_tasks(id,session_id,prompt,title,state,attempt,started,created_at,updated_at)
            VALUES('task',?1,'read','read','running',2,1,?2,?2)",
                params![sid, now()],
            )
            .unwrap();
        // Even an absent PID proves nothing on a different installation.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        for (id, attempt, end) in
            [("older", 1, ""), ("finished", 2, "command.finished"), ("job", 2, "command.moved"), ("lost", 2, "")]
        {
            let started = json!({"attempt_id":id, "task_attempt":attempt, "task_id":"task", "session_id":sid, "pid":pid,
                "summary":"echo DB_PASSWORD=fake-credential-000"});
            s.hub.emit(&sid, Some("task"), "command.started", started);
            if !end.is_empty() {
                s.hub.emit(&sid, Some("task"), end, json!({"attempt_id":id}));
            }
        }
        s.recover(None).unwrap();
        let t = s.task("task").unwrap();
        assert_eq!(t["state"], "interrupted");
        assert_eq!(t["recovery"], "requires_verification");
        let commands = t["interrupted_commands"].as_array().unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0]["id"], "lost");
        assert_eq!(commands[0]["state"], "unknown");
        assert!(!commands[0].to_string().contains("fake-credential"));
        let connect = |name: &str, role: Role, own: bool| {
            let req = json!({"method":"hello","params":{"protocol":1,"role":role,"client":{"name":name}}});
            let (mut conn, _) = s.greet(&req, &Peer::default(), Some(Role::Operator), mpsc::channel(1).0).unwrap();
            conn.own = own;
            Arc::new(conn)
        };
        let request = |conn: Arc<Conn>| {
            let s = s.clone();
            async move {
                let p = json!({"request_id":healix_core::new_id("req"),"id":"task","command":"lost"});
                s.handle(&conn, "task.stop_command", &p, Instant::now() + Duration::from_secs(5))
                    .await
                    .unwrap_err()
                    .code
            }
        };
        assert_eq!(request(connect("cli", Role::Observer, true)).await, code::DENIED);
        assert_eq!(request(connect("web", Role::Operator, true)).await, code::DENIED);
        assert_eq!(request(connect("cli", Role::Operator, false)).await, code::DENIED);
        let viewer = connect("viewer", Role::Operator, true);
        lock(&s.conns).get_mut(&viewer.no).unwrap().attached.insert(sid.clone(), AttachMode::ReadOnly);
        assert_eq!(request(viewer).await, code::DENIED);
        let owner = connect("owner", Role::Operator, true);
        s.take_control(&owner, &sid, false).unwrap();
        assert_eq!(request(connect("other", Role::Operator, true)).await, code::CONTROLLED);
        assert_eq!(request(owner).await, code::FAILED);
        s.shutdown().await;
    }
}
