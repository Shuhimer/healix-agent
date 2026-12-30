//! What is known about every host. Fed by snapshots and events only.
use chrono::{DateTime, Utc};
use healix_client::{Event, Hello, LinkState};
use healix_core::{parse_time, text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Host,
    Session,
    Task,
    Agent,
    Monitor,
    Schedule,
    Incident,
    Approval,
    Event,
    Workspace,
}

/// One resource, unmistakable over all hosts: a host profile, the verified
/// daemon behind it, and the resource's own identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Ref {
    pub host: String,
    pub server: String,
    pub kind: Kind,
    pub id: String,
}

/// How far the shown data can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fresh {
    Live,
    /// From this run, but the connection is gone.
    Stale,
    /// From an earlier run.
    Cached,
    Unknown,
}

/// A configured host before anything was asked from it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    pub name: String,
    pub local: bool,
    pub transport: String,
    pub endpoint: String,
    pub environment: String,
    pub description: String,
    pub groups: Vec<String>,
    pub enabled: bool,
}

/// Kept events per host.
pub const EVENTS: usize = 2000;
const SAMPLES: usize = 60;

#[derive(Debug, Clone)]
pub struct Row {
    pub seq: i64,
    pub at: String,
    pub kind: String,
    pub session: String,
    pub task: Option<String>,
    pub text: String,
    pub severity: String,
}

#[derive(Debug, Clone)]
pub struct Host {
    pub profile: Profile,
    pub state: LinkState,
    /// Verified daemon identity, or the one it had before.
    pub server: String,
    pub hello: Hello,
    pub fresh: Fresh,
    pub synced_at: Option<DateTime<Utc>>,
    pub error: String,
    pub info: Value,
    pub items: BTreeMap<Kind, BTreeMap<String, Value>>,
    pub resources: Value,
    pub providers: Value,
    pub usage: Value,
    pub cpu: VecDeque<u64>,
    pub memory: VecDeque<u64>,
    pub events: VecDeque<Row>,
    pub event_count: u64,
}

/// News about one host.
#[derive(Debug)]
pub enum Update {
    State(LinkState),
    Snapshot(Box<Hello>, Value),
    Event(Event),
    /// Events from before the snapshot, oldest first.
    History(Vec<Event>),
    Resources(Value),
    Notice(String),
    Problem(String),
}

/// Text from elsewhere, made harmless for a single terminal line.
pub fn clean(s: &str) -> String {
    let s = text::strip_ansi(s);
    if s.contains(|c: char| c.is_control()) {
        s.split_whitespace().collect::<Vec<_>>().join(" ").replace(char::is_control, " ")
    } else {
        s
    }
}
pub fn str<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

pub fn finished(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled" | "interrupted")
}

impl Host {
    pub fn new(profile: Profile) -> Self {
        Self {
            profile,
            state: LinkState::Disconnected,
            server: String::new(),
            hello: Hello::default(),
            fresh: Fresh::Unknown,
            synced_at: None,
            error: String::new(),
            info: Value::Null,
            items: BTreeMap::new(),
            resources: Value::Null,
            providers: Value::Null,
            usage: Value::Null,
            cpu: VecDeque::new(),
            memory: VecDeque::new(),
            events: VecDeque::new(),
            event_count: 0,
        }
    }
    pub fn name(&self) -> &str {
        &self.profile.name
    }
    pub fn live(&self) -> bool {
        self.fresh == Fresh::Live
    }
    pub fn production(&self) -> bool {
        self.profile.environment == "production"
    }
    pub fn all(&self, k: Kind) -> impl Iterator<Item = (&String, &Value)> {
        self.items.get(&k).into_iter().flatten()
    }
    pub fn count(&self, k: Kind, f: impl Fn(&Value) -> bool) -> usize {
        self.all(k).filter(|(_, v)| f(v)).count()
    }
    pub fn get(&self, k: Kind, id: &str) -> Option<&Value> {
        self.items.get(&k)?.get(id)
    }
    pub fn refer(&self, kind: Kind, id: &str) -> Ref {
        Ref { host: self.name().into(), server: self.server.clone(), kind, id: id.into() }
    }
    fn put(&mut self, k: Kind, v: Value) {
        if let Some(id) = v["id"].as_str().map(String::from) {
            self.items.entry(k).or_default().insert(id, v);
        }
    }
    fn session(&mut self, id: &str) -> Option<&mut Value> {
        self.items.get_mut(&Kind::Session)?.get_mut(id)
    }

    pub fn apply(&mut self, u: Update) {
        match u {
            Update::State(s) => {
                match &s {
                    LinkState::Reconnecting { reason, .. } | LinkState::Failed { reason, .. } => {
                        self.error = clean(reason)
                    }
                    LinkState::Connected { .. } => self.error.clear(),
                    _ => {}
                }
                if !s.is_live() && self.fresh == Fresh::Live {
                    self.fresh = Fresh::Stale;
                }
                self.state = s;
            }
            Update::Snapshot(h, v) => self.snapshot(*h, v),
            Update::Event(e) => self.event(e),
            Update::History(v) => {
                // The snapshot already includes the effects of these events.
                let mut last = self.events.iter().rev().find(|r| r.seq > 0).map_or(0, |r| r.seq);
                for e in v {
                    if e.seq > last && e.kind != "usage" {
                        last = e.seq;
                        self.keep(row(&e));
                    }
                }
            }
            Update::Resources(v) => self.sample(v),
            Update::Notice(m) => {
                let e = Row {
                    seq: 0,
                    at: healix_core::now(),
                    kind: "host.notice".into(),
                    session: String::new(),
                    task: None,
                    text: clean(&m),
                    severity: "warning".into(),
                };
                self.keep(e);
            }
            Update::Problem(m) => self.error = clean(&m),
        }
    }

    fn snapshot(&mut self, h: Hello, mut v: Value) {
        if h.server_id != self.server {
            // Another daemon: nothing known about the old one applies.
            self.items.clear();
            self.events.clear();
            self.server = h.server_id.clone();
        }
        self.hello = h;
        for (k, name) in [
            (Kind::Session, "sessions"),
            (Kind::Task, "tasks"),
            (Kind::Agent, "agents"),
            (Kind::Approval, "approvals"),
            (Kind::Monitor, "monitors"),
            (Kind::Schedule, "schedules"),
            (Kind::Incident, "incidents"),
        ] {
            let list = match v[name].take() {
                Value::Array(a) => a,
                _ => vec![],
            };
            self.items.insert(k, list.into_iter().filter_map(|x| Some((x["id"].as_str()?.to_string(), x))).collect());
        }
        self.info = v["info"].take();
        self.providers = v["providers"].take();
        self.usage = v["usage"].take();
        let r = v["resources"].take();
        self.sample(r);
        self.fresh = Fresh::Live;
        self.synced_at = Some(Utc::now());
        self.error.clear();
    }

    fn sample(&mut self, v: Value) {
        for (k, q) in [("cpu_percent", &mut self.cpu), ("memory_percent", &mut self.memory)] {
            if let Some(n) = v["host"][k].as_f64() {
                if q.len() == SAMPLES {
                    q.pop_front();
                }
                q.push_back(n.round() as u64);
            }
        }
        self.resources = v;
        self.synced_at = Some(Utc::now());
    }

    fn keep(&mut self, r: Row) {
        if self.events.len() == EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(r);
        self.event_count += 1;
    }

    /// The number of the first event that is kept. Those that could not be
    /// stored have none.
    pub fn first(&self) -> Option<i64> {
        self.events.iter().map(|e| e.seq).find(|s| *s > 0)
    }

    /// Put earlier events, oldest first, in front of the known ones.
    pub fn older(&mut self, list: Vec<Event>) {
        let first = self.first().unwrap_or(i64::MAX);
        for e in list
            .into_iter()
            .rev()
            .filter(|e| e.seq < first && e.kind != "usage")
            .take(EVENTS.saturating_sub(self.events.len()))
        {
            let r = row(&e);
            self.events.push_front(r);
        }
    }

    fn event(&mut self, e: Event) {
        self.synced_at = Some(Utc::now());
        let row = row(&e);
        let p = e.payload;
        let sid = e.session;
        let (area, what) = e.kind.split_once('.').unwrap_or((&e.kind, ""));
        match (area, what) {
            ("session", "deleted") => {
                let id = str(&p, "id").to_string();
                for (k, m) in &mut self.items {
                    match k {
                        Kind::Session => drop(m.remove(&id)),
                        Kind::Task | Kind::Approval => m.retain(|_, v| v["session"] != id.as_str()),
                        _ => {}
                    }
                }
            }
            // Runs on behalf of a subagent are shown as agents.
            ("session", _) if p["kind"] == "subagent" => {}
            ("session", _) => {
                let mut p = p;
                // The totals travel with usage events, not with every change.
                if p["context_tokens"].is_null()
                    && let Some(old) = self.session(str(&p, "id"))
                {
                    p["context_tokens"] = old["context_tokens"].clone();
                    p["context_window"] = old["context_window"].clone();
                }
                self.put(Kind::Session, p);
            }
            ("task", _) => self.put(Kind::Task, p),
            ("agent", _) => self.put(Kind::Agent, p),
            ("approval", "requested") => self.put(Kind::Approval, p),
            ("approval", _) => {
                if let Some(m) = self.items.get_mut(&Kind::Approval) {
                    m.remove(str(&p, "id"));
                }
            }
            ("monitor", "removed") | ("schedule", "removed") => {
                let k = if area == "monitor" { Kind::Monitor } else { Kind::Schedule };
                if let Some(m) = self.items.get_mut(&k) {
                    m.remove(str(&p, "id"));
                }
            }
            ("monitor", "updated" | "created") => self.put(Kind::Monitor, p),
            ("schedule", "updated" | "created") => self.put(Kind::Schedule, p),
            ("incident", _) => self.put(Kind::Incident, p),
            ("thinking", "started" | "completed") => {
                if let Some(s) = self.session(&sid) {
                    s["activity"] = json!(if what == "started" { "thinking" } else { "waiting_for_model" });
                }
                return;
            }
            ("thinking", "summary") | ("command", "output") => return,
            ("tool", "started" | "completed" | "failed") => {
                if let Some(s) = self.session(&sid) {
                    healix_client::proto::tool_progress(s, what == "started", &p);
                }
            }
            ("steps", "changed") => {
                if let Some(s) = self.session(&sid) {
                    let counts = json!({"done": p["done"], "total": p["total"], "current": p["current"]});
                    s["step"] = if p["total"].as_u64().unwrap_or(0) > 0 { counts } else { Value::Null };
                }
            }
            ("usage", _) => {
                if let Some(s) = self.session(&sid) {
                    // The previous session total no longer includes all requests.
                    s["cost"] = Value::Null;
                    let parts = [("input_tokens", "input"), ("output_tokens", "output"), ("cached_tokens", "cached")];
                    for (total, part) in parts {
                        s[total] = json!(s[total].as_u64().unwrap_or(0) + p["step"][part].as_u64().unwrap_or(0));
                    }
                    s["context_tokens"] = p["context_tokens"].clone();
                    s["context_window"] = p["context_window"].clone();
                }
            }
            ("client", "attached" | "detached") => {
                if let Some(s) = self.session(&sid) {
                    let n = s["clients"].as_u64().unwrap_or(0);
                    s["clients"] = json!(if what == "attached" { n + 1 } else { n.saturating_sub(1) });
                }
            }
            ("client", "control") => {
                if let Some(s) = self.session(&sid) {
                    s["controller"] = p["controller"].clone();
                }
            }
            ("policy", _) if p["paused"].is_boolean() => self.info["paused"] = p["paused"].clone(),
            _ => {}
        }
        if row.kind != "usage" {
            self.keep(row);
        }
    }
}

fn row(e: &Event) -> Row {
    Row {
        seq: e.seq,
        text: describe(&e.kind, &e.payload),
        severity: str(&e.payload, "severity").into(),
        at: e.at.clone(),
        kind: e.kind.clone(),
        session: e.session.clone(),
        task: e.task.clone(),
    }
}

/// One line about an event.
fn describe(kind: &str, p: &Value) -> String {
    if kind == "steps.changed" {
        return step(p);
    }
    let name = ["title", "name", "tool", "role", "message", "question", "text", "summary"]
        .iter()
        .map(|k| str(p, k))
        .find(|s| !s.is_empty())
        .unwrap_or("");
    let extra = match kind {
        "tool.started" => str(p, "summary"),
        "tool.completed" | "tool.failed" if str(p, "brief").is_empty() => str(p, "preview"),
        "tool.completed" | "tool.failed" => str(p, "brief"),
        "approval.requested" => str(&p["context"], "summary"),
        _ => ["error", "detail", "state", "status"].iter().map(|k| str(p, k)).find(|s| !s.is_empty()).unwrap_or(""),
    };
    let first = |s: &str| text::fit(&clean(s.lines().next().unwrap_or("")), 200);
    match (first(name), first(extra)) {
        (n, x) if x.is_empty() || x == n => n,
        (n, x) if n.is_empty() => x,
        (n, x) => format!("{n}: {x}"),
    }
}

/// `2/5 change the parser`, or nothing.
pub fn step(v: &Value) -> String {
    match (v["done"].as_u64(), v["total"].as_u64()) {
        (Some(done), Some(total)) if total > 0 => {
            text::fit(format!("{done}/{total} {}", clean(str(v, "current"))).trim(), 200)
        }
        _ => String::new(),
    }
}

/// `5s`, `3m`, `2h`, `4d`.
pub fn age(v: &Value) -> String {
    match v.as_str().and_then(parse_time) {
        Some(t) => span((Utc::now() - t).num_seconds()),
        None => "-".into(),
    }
}
pub fn span(s: i64) -> String {
    let (sign, s) = if s < 0 { ("+", -s) } else { ("", s) };
    match s {
        0..=59 => format!("{sign}{s}s"),
        60..=3599 => format!("{sign}{}m", s / 60),
        3600..=86399 => format!("{sign}{}h", s / 3600),
        _ => format!("{sign}{}d", s / 86400),
    }
}
/// Compact quantity: `950`, `12k`, `3.4M`.
pub fn amount(n: f64) -> String {
    if n >= 1e6 {
        format!("{:.1}M", n / 1e6)
    } else if n >= 1e4 {
        format!("{:.0}k", n / 1e3)
    } else {
        format!("{n:.0}")
    }
}
