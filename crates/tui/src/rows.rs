//! Which rows a view has, what their columns say, and how they are filtered
//! and ordered.
use crate::model::*;
use healix_client::LinkState;
use healix_core::text;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    Overview,
    Hosts,
    Sessions,
    Tasks,
    Monitors,
    Incidents,
    Approvals,
    Events,
    Resources,
    Agents,
}
impl View {
    pub const ALL: [View; 10] = [
        View::Overview,
        View::Hosts,
        View::Sessions,
        View::Tasks,
        View::Monitors,
        View::Incidents,
        View::Approvals,
        View::Events,
        View::Resources,
        View::Agents,
    ];
    pub fn id(self) -> &'static str {
        healix_core::config::VIEWS[Self::ALL.iter().position(|v| *v == self).unwrap_or(0)]
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.id() == s)
    }
}

/// How a cell should look. The words always say the same as the color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Plain,
    Dim,
    Good,
    Busy,
    Warn,
    Bad,
    Strong,
}

pub struct Col {
    pub key: &'static str,
    pub min: u16,
    /// Share of the space that is left; 0 keeps the minimum.
    pub grow: u16,
    /// Higher numbers disappear first when space is short.
    pub rank: u8,
    pub right: bool,
}
const fn c(key: &'static str, min: u16, grow: u16, rank: u8) -> Col {
    Col { key, min, grow, rank, right: false }
}
const fn r(key: &'static str, min: u16, rank: u8) -> Col {
    Col { key, min, grow: 0, rank, right: true }
}

pub fn columns(v: View) -> &'static [Col] {
    match v {
        View::Overview => {
            const C: &[Col] = &[
                c("kind", 9, 0, 1),
                c("state", 14, 0, 0),
                c("host", 10, 1, 2),
                c("name", 16, 3, 0),
                c("detail", 16, 4, 3),
                r("age", 5, 1),
            ];
            C
        }
        View::Hosts => {
            const C: &[Col] = &[
                c("name", 10, 2, 0),
                c("state", 13, 0, 0),
                c("environment", 11, 0, 3),
                c("transport", 10, 0, 5),
                c("os", 13, 0, 6),
                c("version", 8, 0, 7),
                r("latency", 7, 4),
                r("sessions", 8, 1),
                r("tasks", 5, 1),
                r("incidents", 9, 2),
                r("cpu", 5, 5),
                r("memory", 6, 5),
                r("synced", 6, 3),
                c("error", 10, 3, 4),
            ];
            C
        }
        View::Sessions => {
            const C: &[Col] = &[
                c("name", 16, 3, 0),
                c("host", 8, 1, 1),
                c("state", 20, 0, 0),
                c("activity", 12, 1, 3),
                c("profile", 10, 0, 6),
                c("model", 12, 1, 5),
                r("tasks", 5, 2),
                r("clients", 7, 7),
                r("context", 7, 4),
                r("updated", 7, 2),
                c("workspace", 14, 2, 8),
            ];
            C
        }
        View::Tasks => {
            const C: &[Col] = &[
                c("name", 18, 4, 0),
                c("state", 20, 0, 0),
                c("host", 8, 1, 1),
                c("session", 10, 1, 2),
                c("priority", 8, 0, 5),
                c("activity", 12, 1, 3),
                r("duration", 8, 4),
                r("attempt", 7, 7),
                c("origin", 10, 0, 6),
                r("created", 7, 3),
            ];
            C
        }
        View::Monitors => {
            const C: &[Col] = &[
                c("name", 16, 3, 0),
                c("state", 12, 0, 0),
                c("host", 8, 1, 1),
                c("type", 9, 0, 3),
                r("interval", 8, 5),
                r("last_run", 8, 2),
                r("last_event", 10, 4),
                r("restarts", 8, 6),
                c("detail", 10, 3, 3),
            ];
            C
        }
        View::Incidents => {
            const C: &[Col] = &[
                c("severity", 11, 0, 0),
                c("name", 18, 4, 0),
                c("state", 13, 0, 0),
                c("host", 8, 1, 1),
                c("service", 10, 1, 3),
                c("owner", 10, 1, 5),
                r("opened", 6, 2),
                r("updated", 7, 4),
            ];
            C
        }
        View::Approvals => {
            const C: &[Col] = &[
                c("risk", 4, 0, 0),
                c("name", 22, 5, 0),
                c("host", 10, 1, 0),
                c("environment", 11, 0, 2),
                c("session", 10, 1, 1),
                r("requested", 9, 3),
                r("expires", 7, 2),
            ];
            C
        }
        View::Events => {
            const C: &[Col] = &[
                c("time", 8, 0, 0),
                c("host", 8, 1, 1),
                c("kind", 18, 0, 0),
                c("session", 10, 1, 3),
                c("detail", 20, 6, 0),
            ];
            C
        }
        View::Resources => {
            const C: &[Col] = &[
                c("name", 10, 1, 0),
                c("state", 12, 0, 1),
                c("cpu_history", 12, 2, 2),
                r("cpu", 5, 0),
                c("memory_history", 12, 2, 3),
                r("memory", 6, 0),
                r("disk", 5, 1),
                r("own_memory", 10, 4),
                r("database", 8, 6),
                r("running", 7, 3),
                r("clients", 7, 7),
                r("tokens", 8, 5),
            ];
            C
        }
        View::Agents => {
            const C: &[Col] = &[
                c("name", 18, 4, 0),
                c("state", 10, 0, 0),
                c("host", 8, 1, 1),
                c("session", 10, 1, 1),
                c("activity", 12, 1, 2),
                c("model", 12, 1, 4),
                r("tokens", 7, 3),
                r("duration", 8, 2),
            ];
            C
        }
    }
}

/// A line of a view. Points at data instead of holding it.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub host: usize,
    pub kind: Kind,
    pub id: String,
    pub depth: u8,
    /// Group heading in a tree, e.g. a workspace.
    pub heading: bool,
}

// ---- filter ----

#[derive(Debug, Default, Clone)]
pub struct Filter {
    words: Vec<String>,
    fields: Vec<(String, String)>,
    regex: Option<Regex>,
}
pub const FIELDS: &[&str] = &[
    "host",
    "status",
    "session",
    "model",
    "profile",
    "transport",
    "severity",
    "approval",
    "group",
    "env",
    "kind",
    "since",
];

impl Filter {
    /// `field:value` pairs, `re:PATTERN` and plain words. Unknown fields are
    /// words, so that an address like `web:80` can be searched.
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut f = Self::default();
        if let Some((before, re)) = s.split_once("re:") {
            f = Self::parse(before)?;
            if !re.is_empty() {
                f.regex = Some(
                    RegexBuilder::new(re)
                        .case_insensitive(true)
                        .size_limit(1 << 20)
                        .build()
                        .map_err(|e| e.to_string().lines().last().unwrap_or("").to_string())?,
                );
            }
            return Ok(f);
        }
        for w in s.split_whitespace() {
            match w.split_once(':') {
                Some((k, v)) if FIELDS.contains(&k) => {
                    if !v.is_empty() {
                        f.fields.push((k.into(), v.to_lowercase()));
                    }
                }
                _ => f.words.push(w.to_lowercase()),
            }
        }
        Ok(f)
    }
    pub fn is_empty(&self) -> bool {
        self.words.is_empty() && self.fields.is_empty() && self.regex.is_none()
    }

    fn matches(&self, h: &Host, kind: Kind, v: &Value) -> bool {
        for (k, want) in &self.fields {
            let any = |list: &[&str]| list.iter().any(|x| want.split(',').any(|w| x.to_lowercase().contains(w)));
            let ok = match k.as_str() {
                "host" => any(&[h.name(), &h.hello.hostname]),
                "status" => any(&[&state(h, kind, v)]),
                "session" => {
                    any(&[
                        if kind == Kind::Session { str(v, "name") } else { str(v, "session_name") },
                        str(v, "session"),
                        str(v, "id"),
                    ]) && kind != Kind::Host
                }
                "model" => any(&[str(v, "model"), str(&h.info, "model")]),
                "profile" => any(&[str(v, "profile"), str(v, "permission")]),
                "transport" => any(&[&h.profile.transport]),
                "severity" => any(&[str(v, "severity")]),
                "approval" => {
                    (kind == Kind::Approval || v["approvals"].as_u64().unwrap_or(0) > 0)
                        != matches!(want.as_str(), "no" | "none")
                }
                "group" => h.profile.groups.iter().any(|g| any(&[g])),
                "env" => any(&[&h.profile.environment]),
                "kind" => any(&[str(v, "kind"), str(v, "type"), &format!("{kind:?}")]),
                "since" => {
                    let n: i64 = want.trim_end_matches(char::is_alphabetic).parse().unwrap_or(0);
                    let unit = match want.chars().last() {
                        Some('d') => 86400,
                        Some('h') => 3600,
                        Some('s') => 1,
                        _ => 60,
                    };
                    let t = ["at", "updated_at", "created_at", "opened_at", "requested_at"]
                        .iter()
                        .find_map(|k| v[*k].as_str())
                        .and_then(healix_core::parse_time);
                    t.is_none_or(|t| (chrono::Utc::now() - t).num_seconds() <= n * unit)
                }
                _ => true,
            };
            if !ok {
                return false;
            }
        }
        if self.words.is_empty() && self.regex.is_none() {
            return true;
        }
        let hay = haystack(h, kind, v);
        self.regex.as_ref().is_none_or(|r| r.is_match(&hay)) && {
            let low = hay.to_lowercase();
            // Loose matching applies to names only; long texts would match anything.
            self.words.iter().all(|w| low.contains(w) || fuzzy(w, &title(kind, v).to_lowercase()).is_some())
        }
    }
}

fn haystack(h: &Host, kind: Kind, v: &Value) -> String {
    let mut s = format!("{} {}", h.name(), title(kind, v));
    for k in [
        "id",
        "session_name",
        "workspace",
        "model",
        "profile",
        "state",
        "status",
        "health",
        "type",
        "service",
        "severity",
        "summary",
        "tool",
        "role",
        "description",
        "last_error",
        "text",
        "kind",
    ] {
        if let Some(t) = v[k].as_str().filter(|t| !t.is_empty()) {
            s.push(' ');
            s.push_str(t);
        }
    }
    s
}

/// Whether the characters of `needle` appear in order; smaller is better.
pub fn fuzzy(needle: &str, hay: &str) -> Option<usize> {
    let mut score = 0;
    let mut last: Option<usize> = None;
    let mut chars = hay.char_indices();
    for n in needle.chars().filter(|c| !c.is_whitespace()) {
        let (i, _) = chars.find(|(_, h)| *h == n)?;
        score += last.map_or(i.min(10), |l| i - l - 1);
        last = Some(i);
    }
    Some(score)
}

// ---- meaning ----

pub fn title(kind: Kind, v: &Value) -> String {
    let s = match kind {
        Kind::Agent => [str(v, "role"), str(v, "task")].join(": "),
        Kind::Approval => {
            let summary = str(&v["context"], "summary");
            match str(v, "agent_role") {
                "" => summary.into(),
                role => format!("{role} · {summary}"),
            }
        }
        _ => [str(v, "name"), str(v, "title"), str(v, "text"), str(v, "path")]
            .iter()
            .find(|s| !s.is_empty())
            .unwrap_or(&"")
            .to_string(),
    };
    clean(s.lines().next().unwrap_or(""))
}

/// The state to show. Without a connection nothing is claimed to be healthy.
pub fn state(h: &Host, kind: Kind, v: &Value) -> String {
    let s = match kind {
        Kind::Host => return if h.profile.enabled { h.state.label().into() } else { "disabled".into() },
        Kind::Agent if v["state"] == "running" && v["approval_id"].is_string() => "waiting_for_approval",
        Kind::Task if v["state"] == "failed" && v["limit_kind"].is_string() => "limited",
        Kind::Monitor if !h.live() => return "unknown".into(),
        Kind::Monitor => str(v, "health"),
        Kind::Schedule => {
            return if v["enabled"] == false { "disabled".into() } else { "enabled".into() };
        }
        _ => [str(v, "state"), str(v, "status")].into_iter().find(|s| !s.is_empty()).unwrap_or("-"),
    };
    match h.fresh {
        Fresh::Live => clean(s),
        Fresh::Stale | Fresh::Cached => format!("~{}", clean(s)),
        Fresh::Unknown => "unknown".into(),
    }
}

pub fn tone(s: &str) -> Tone {
    match s {
        "running" | "ok" | "connected" | "completed" | "resolved" | "closed" => Tone::Good,
        "connecting" | "authenticating" | "queued" | "scheduled" | "initializing" | "investigating" | "mitigating"
        | "enabled" => Tone::Busy,
        "waiting_for_input"
        | "waiting_for_approval"
        | "limited"
        | "paused"
        | "retrying"
        | "recovering"
        | "degraded"
        | "reconnecting"
        | "pending"
        | "stale"
        | "no_data"
        | "acknowledged"
        | "waiting_for_dependency" => Tone::Warn,
        "failed" | "interrupted" | "firing" | "error" | "open" | "unavailable" | "unauthorized" | "incompatible"
        | "critical" => Tone::Bad,
        "idle" | "stopped" | "archived" | "disabled" | "unknown" | "cancelled" | "disconnected" | "-" | "" => Tone::Dim,
        s if s.starts_with('~') => Tone::Dim,
        _ => Tone::Plain,
    }
}

pub fn severity_text(s: &str) -> String {
    let word = match s {
        "P0" => "critical",
        "P1" => "high",
        "P2" => "medium",
        "P3" => "low",
        "P4" => "info",
        _ => return s.into(),
    };
    format!("{s} {word}")
}
pub fn severity_tone(s: &str) -> Tone {
    match s {
        "P0" | "P1" => Tone::Bad,
        "P2" => Tone::Warn,
        "P3" => Tone::Plain,
        _ => Tone::Dim,
    }
}
pub fn open_incident(v: &Value) -> bool {
    !matches!(str(v, "status"), "resolved" | "closed")
}

fn num(v: &Value, suffix: &str) -> String {
    v.as_f64().map_or_else(|| "-".into(), |n| format!("{n:.0}{suffix}"))
}
fn or_dash(s: &str) -> String {
    if s.is_empty() { "-".into() } else { clean(s) }
}

pub fn session_name(h: &Host, id: &str) -> String {
    h.get(Kind::Session, id)
        .map_or_else(|| if id.is_empty() { "-".into() } else { short(id) }, |s| title(Kind::Session, s))
}
/// The distinguishing end of an identifier, unless it is short as it is.
pub fn short(id: &str) -> String {
    if id.len() <= 12 {
        return id.into();
    }
    let from = id.len().saturating_sub(8);
    if id.is_char_boundary(from) { id[from..].into() } else { id.into() }
}

fn duration(v: &Value) -> String {
    let t = |k: &str| v[k].as_str().and_then(healix_core::parse_time);
    let Some(a) = t("started_at") else { return "-".into() };
    let b = t("finished_at")
        .or_else(|| finished(str(v, "state")).then(|| t("updated_at")).flatten())
        .unwrap_or_else(chrono::Utc::now);
    span((b - a).num_seconds().max(0))
}

/// What a column says about an item.
pub fn cell(h: &Host, kind: Kind, v: &Value, key: &str) -> (String, Tone) {
    let plain = |s: String| (s, Tone::Plain);
    let dim = |s: String| (s, Tone::Dim);
    match key {
        "name" => (
            or_dash(&title(kind, v)),
            if kind == Kind::Host || kind == Kind::Session { Tone::Strong } else { Tone::Plain },
        ),
        "state" => {
            let s = state(h, kind, v);
            let t = tone(&s);
            (s, t)
        }
        "host" => plain(h.name().into()),
        "environment" => {
            let e = &h.profile.environment;
            (or_dash(e).to_uppercase(), if h.production() { Tone::Bad } else { Tone::Dim })
        }
        "kind" if kind == Kind::Event => plain(clean(str(v, "kind"))),
        "kind" => dim(format!("{kind:?}").to_lowercase()),
        "transport" => dim(h.profile.transport.clone()),
        "os" => dim(or_dash([h.hello.os.as_str(), h.hello.arch.as_str()].join("/").trim_matches('/'))),
        "version" => dim(or_dash(&h.hello.version)),
        "latency" => match h.state {
            LinkState::Connected { latency_ms } => plain(format!("{latency_ms}ms")),
            _ => dim("-".into()),
        },
        "sessions" if h.fresh == Fresh::Unknown => dim("-".into()),
        "sessions" => {
            let active = h.count(Kind::Session, active_session);
            plain(format!("{active}/{}", h.count(Kind::Session, |_| true)))
        }
        "tasks" if kind == Kind::Host => {
            if h.fresh == Fresh::Unknown {
                dim("-".into())
            } else {
                plain(h.count(Kind::Task, |t| !finished(str(t, "state"))).to_string())
            }
        }
        "tasks" | "clients" | "attempt" | "restarts" if kind != Kind::Host => {
            plain(num(&v[if key == "attempt" && v[key].is_null() { "attempts" } else { key }], ""))
        }
        "incidents" => {
            let n = h.count(Kind::Incident, open_incident);
            match h.fresh {
                Fresh::Live => (n.to_string(), if n > 0 { Tone::Bad } else { Tone::Plain }),
                _ => dim("-".into()),
            }
        }
        "cpu" | "memory" | "disk" | "own_memory" | "database" | "running" | "clients" | "tokens"
            if kind == Kind::Host =>
        {
            if !h.live() {
                return dim("-".into());
            }
            let r = &h.resources;
            let pct =
                |n: &Value| (num(n, "%"), if n.as_f64().unwrap_or(0.0) >= 90.0 { Tone::Bad } else { Tone::Plain });
            match key {
                "cpu" => pct(&r["host"]["cpu_percent"]),
                "memory" => pct(&r["host"]["memory_percent"]),
                "disk" => pct(&r["host"]["disk_percent"]),
                "own_memory" => plain(num(&r["daemon"]["rss_mb"], " MB")),
                "database" => plain(num(&json!(r["daemon"]["database_kb"].as_f64().map(|k| k / 1024.0)), " MB")),
                "running" => plain(num(&r["daemon"]["running_tasks"], "")),
                "clients" => plain(num(&r["daemon"]["connections"], "")),
                _ => plain(amount(today_tokens(h))),
            }
        }
        "synced" => match h.synced_at {
            Some(t) => (span((chrono::Utc::now() - t).num_seconds()), if h.live() { Tone::Plain } else { Tone::Warn }),
            None => dim("-".into()),
        },
        "error" => (clean(&h.error), Tone::Bad),
        "activity" => {
            if !h.live() || str(v, "state").starts_with("waiting") {
                return dim("-".into());
            }
            let s = [str(v, "tool"), str(v, "operation"), str(v, "activity")]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or("-");
            (clean(s), Tone::Busy)
        }
        "profile" | "origin" | "type" | "service" | "owner" => dim(or_dash(str(v, key))),
        "model" => dim(or_dash(str(v, "model"))),
        "workspace" => dim(or_dash(str(v, "workspace"))),
        "priority" => {
            let p = str(v, "priority");
            (or_dash(p), if matches!(p, "critical" | "high") { Tone::Warn } else { Tone::Dim })
        }
        "context" => match (v["context_tokens"].as_f64(), v["context_window"].as_f64()) {
            (Some(t), Some(w)) if w > 0.0 && t > 0.0 => {
                (format!("{:.0}%", t / w * 100.0), if t / w > 0.8 { Tone::Warn } else { Tone::Plain })
            }
            _ => dim("-".into()),
        },
        "session" => plain(if kind == Kind::Agent {
            session_name(h, str(v, "parent"))
        } else if str(v, "session_name").is_empty() {
            session_name(h, str(v, "session"))
        } else {
            clean(str(v, "session_name"))
        }),
        "duration" => plain(duration(v)),
        "tokens" => plain(v["tokens"].as_f64().map_or("-".into(), amount)),
        "interval" => dim(v["interval_secs"].as_i64().map_or("-".into(), span)),
        "severity" => {
            let s = str(v, "severity");
            (severity_text(s), severity_tone(s))
        }
        "risk" => {
            let r = str(v, "risk");
            (or_dash(r), if r >= "R3" { Tone::Bad } else { Tone::Warn })
        }
        "time" => dim(healix_core::parse_time(str(v, "at"))
            .map_or("-".into(), |t| t.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())),
        "detail" => {
            let s = match kind {
                Kind::Event => str(v, "text"),
                Kind::Host => &h.error,
                Kind::Monitor => {
                    [str(v, "last_error"), str(v, "summary")].into_iter().find(|s| !s.is_empty()).unwrap_or("")
                }
                Kind::Task => {
                    [str(v, "error"), str(v, "session_name")].into_iter().find(|s| !s.is_empty()).unwrap_or("")
                }
                Kind::Incident => str(v, "service"),
                Kind::Approval => str(v, "session_name"),
                Kind::Session => [str(v, "tool"), str(v, "activity"), str(v, "model")]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or(""),
                _ => "",
            };
            (
                text::fit(&clean(s), 300),
                if str(v, "severity") == "warning" || str(v, "kind").ends_with(".failed") {
                    Tone::Warn
                } else {
                    Tone::Plain
                },
            )
        }
        "age" | "updated" | "created" | "opened" | "requested" | "expires" | "last_run" | "last_event" => {
            let field = match key {
                "age" => ["requested_at", "opened_at", "last_event_at", "last_run_at", "updated_at"]
                    .into_iter()
                    .find(|k| v[*k].is_string())
                    .unwrap_or("at"),
                "updated" => "updated_at",
                "created" => "created_at",
                "opened" => "opened_at",
                "requested" => "requested_at",
                "expires" => "expires_at",
                "last_run" => "last_run_at",
                _ => "last_event_at",
            };
            dim(age(&v[field]).trim_start_matches('+').into())
        }
        _ => dim("-".into()),
    }
}

pub fn today_tokens(h: &Host) -> f64 {
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    h.usage
        .as_array()
        .into_iter()
        .flatten()
        .filter(|u| u["day"] == today.as_str())
        .map(|u| u["input"].as_f64().unwrap_or(0.0) + u["output"].as_f64().unwrap_or(0.0))
        .sum()
}

// ---- rows ----

/// The item behind a line. Events are looked up by sequence number.
pub fn item(hosts: &[Host], l: &Line) -> Value {
    let Some(h) = hosts.get(l.host) else { return Value::Null };
    match l.kind {
        Kind::Host => json!({"id": h.server, "name": h.name(), "session_name": ""}),
        Kind::Workspace => json!({"id": l.id, "path": l.id}),
        Kind::Event => {
            h.events.iter().rev().find(|e| e.seq.to_string() == l.id).map_or(Value::Null, |e| event_value(h, e))
        }
        k => h.get(k, &l.id).cloned().unwrap_or(Value::Null),
    }
}
fn event_value(h: &Host, e: &Row) -> Value {
    json!({"id": e.seq, "at": e.at, "kind": e.kind, "session": e.session, "session_name": session_name(h, &e.session), "task": e.task, "text": e.text, "severity": e.severity})
}

pub struct Query<'a> {
    pub view: View,
    pub filter: &'a Filter,
    /// Hosts in the chosen scope.
    pub scope: &'a dyn Fn(&Host) -> bool,
    pub sort: Option<(usize, bool)>,
    pub tree: bool,
    pub collapsed: &'a HashSet<(String, String)>,
    pub show_finished: bool,
}

pub fn build(hosts: &[Host], q: &Query) -> Vec<Line> {
    let line = |host: usize, kind: Kind, id: &str| Line { host, kind, id: id.into(), depth: 0, heading: false };
    let shown: Vec<bool> = distinct(hosts, |h| (q.scope)(h) || matches!(q.view, View::Hosts | View::Resources));
    let whole = matches!(q.view, View::Hosts | View::Resources);
    let chosen = || hosts.iter().enumerate().filter(|(i, h)| (q.scope)(h) && (whole || shown[*i]));
    let mut out: Vec<Line> = vec![];
    let add = |out: &mut Vec<Line>, i: usize, h: &Host, k: Kind, keep: &dyn Fn(&Value) -> bool| {
        out.extend(h.all(k).filter(|(_, v)| keep(v) && q.filter.matches(h, k, v)).map(|(id, _)| line(i, k, id)));
    };
    if q.view == View::Sessions && q.tree {
        return tree(hosts, q);
    }
    if q.view == View::Events {
        // Order within a host is the daemon's; between hosts only time can decide.
        let mut all: Vec<(&str, usize, &Row)> =
            chosen().flat_map(|(i, h)| h.events.iter().map(move |e| (e.at.as_str(), i, e))).collect();
        if chosen().count() > 1 {
            all.sort_by(|a, b| a.0.cmp(b.0));
        }
        let filter = !q.filter.is_empty();
        return all
            .into_iter()
            .filter(|(_, i, e)| !filter || q.filter.matches(&hosts[*i], Kind::Event, &event_value(&hosts[*i], e)))
            .map(|(_, i, e)| line(i, Kind::Event, &e.seq.to_string()))
            .collect();
    }
    for (i, h) in chosen() {
        match q.view {
            View::Overview => {
                if h.live() {
                    add(&mut out, i, h, Kind::Approval, &|_| true);
                    add(&mut out, i, h, Kind::Incident, &open_incident);
                    add(&mut out, i, h, Kind::Monitor, &|v| matches!(str(v, "health"), "firing" | "error" | "no_data"));
                }
                add(&mut out, i, h, Kind::Task, &|v| {
                    matches!(str(v, "state"), "failed" | "interrupted") && v["acknowledged"] != true && recent(v)
                });
                add(&mut out, i, h, Kind::Session, &active_session);
                if h.profile.enabled
                    && matches!(h.state, LinkState::Failed { .. } | LinkState::Reconnecting { .. })
                    && q.filter.matches(h, Kind::Host, &json!({"name": h.name()}))
                {
                    out.push(line(i, Kind::Host, h.name()));
                }
            }
            View::Hosts | View::Resources => {
                if q.filter.matches(h, Kind::Host, &json!({"name": h.name(), "description": h.profile.description})) {
                    out.push(line(i, Kind::Host, h.name()));
                }
            }
            View::Sessions => add(&mut out, i, h, Kind::Session, &|_| true),
            View::Tasks => {
                add(&mut out, i, h, Kind::Task, &|v| q.show_finished || !finished(str(v, "state")) || recent(v))
            }
            View::Monitors => {
                add(&mut out, i, h, Kind::Monitor, &|_| true);
                add(&mut out, i, h, Kind::Schedule, &|_| true);
            }
            View::Incidents => {
                add(&mut out, i, h, Kind::Incident, &|v| q.show_finished || open_incident(v) || recent(v))
            }
            View::Approvals => add(&mut out, i, h, Kind::Approval, &|_| true),
            View::Agents => {
                add(&mut out, i, h, Kind::Agent, &|v| q.show_finished || str(v, "state") == "running" || recent(v))
            }
            View::Events => {}
        }
    }
    order(hosts, q, &mut out);
    out
}

/// Whether each host is the first chosen one with its daemon. Two profiles
/// may lead to the same daemon, whose work must not be listed twice.
pub fn distinct(hosts: &[Host], chosen: impl Fn(&Host) -> bool) -> Vec<bool> {
    let mut seen: HashSet<&str> = HashSet::new();
    hosts.iter().map(|h| chosen(h) && (h.server.is_empty() || seen.insert(&h.server))).collect()
}

/// A prompt can finish before its background work does.
fn active_session(v: &Value) -> bool {
    !matches!(str(v, "state"), "idle" | "stopped" | "archived" | "created" | "failed")
        || v["agents"].as_u64().unwrap_or_default() > 0
        || v["processes"].as_u64().unwrap_or_default() > 0
}

fn recent(v: &Value) -> bool {
    let t = v["updated_at"].as_str().or(v["finished_at"].as_str()).and_then(healix_core::parse_time);
    t.is_none_or(|t| (chrono::Utc::now() - t).num_hours() < 24)
}

#[derive(PartialEq, PartialOrd)]
enum Key {
    Num(f64),
    Text(String),
}

/// A sortable value for a column.
fn sort_key(h: &Host, kind: Kind, v: &Value, col: &str) -> Key {
    let time = |k: &str| Key::Text(str(v, k).into());
    match col {
        "updated" | "age" => time("updated_at"),
        "created" => time("created_at"),
        "opened" => time("opened_at"),
        "requested" => time("requested_at"),
        "expires" => time("expires_at"),
        "last_run" => time("last_run_at"),
        "last_event" => time("last_event_at"),
        "context" => Key::Num(v["context_tokens"].as_f64().unwrap_or(-1.0)),
        "tokens" => Key::Num(if kind == Kind::Host { today_tokens(h) } else { v["tokens"].as_f64().unwrap_or(-1.0) }),
        "priority" => Key::Num(
            ["critical", "high", "normal", "low", "background"]
                .iter()
                .position(|p| *p == str(v, "priority"))
                .unwrap_or(9) as f64,
        ),
        "synced" => Key::Text(h.synced_at.map(|t| t.to_rfc3339()).unwrap_or_default()),
        _ => {
            let s = cell(h, kind, v, col).0;
            let digits: String = s.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            match digits.parse() {
                Ok(n) if columns_right(col) => Key::Num(n),
                _ if columns_right(col) => Key::Num(-1.0),
                _ => Key::Text(s.to_lowercase()),
            }
        }
    }
}
fn columns_right(key: &str) -> bool {
    matches!(
        key,
        "latency"
            | "sessions"
            | "tasks"
            | "incidents"
            | "cpu"
            | "memory"
            | "disk"
            | "own_memory"
            | "database"
            | "running"
            | "clients"
            | "attempt"
            | "restarts"
    )
}

/// What needs attention comes first unless another order was chosen.
fn urgency(h: &Host, l: &Line, v: &Value) -> u8 {
    match l.kind {
        Kind::Incident => match str(v, "severity") {
            _ if !open_incident(v) => 60,
            "P0" => 0,
            "P1" => 1,
            "P2" => 12,
            _ => 14,
        },
        Kind::Approval => 5,
        Kind::Monitor => match str(v, "health") {
            _ if !h.live() => 40,
            "firing" => 10,
            "error" => 11,
            "no_data" => 13,
            "disabled" => 70,
            _ => 50,
        },
        Kind::Schedule => 65,
        Kind::Host => 15,
        Kind::Session | Kind::Task | Kind::Agent => match str(v, "state") {
            "waiting_for_approval" | "waiting_for_input" => 20,
            "running" | "recovering" | "retrying" => 30,
            "failed" | "interrupted" if l.kind == Kind::Task => 35,
            "queued" | "scheduled" | "waiting_for_dependency" | "paused" => 32,
            "archived" => 90,
            _ => 50,
        },
        _ => 80,
    }
}

fn order(hosts: &[Host], q: &Query, out: &mut Vec<Line>) {
    let find = |l: &Line| match l.kind {
        Kind::Host => json!({"name": l.id}),
        k => hosts[l.host].get(k, &l.id).cloned().unwrap_or(Value::Null),
    };
    match q.sort {
        Some((i, desc)) => {
            let col = columns(q.view).get(i).map_or("name", |c| c.key);
            let mut keyed: Vec<(Key, Line)> =
                out.drain(..).map(|l| (sort_key(&hosts[l.host], l.kind, &find(&l), col), l)).collect();
            keyed.sort_by(|a, b| {
                let o = a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal);
                if desc { o.reverse() } else { o }.then_with(|| (a.1.host, &a.1.id).cmp(&(b.1.host, &b.1.id)))
            });
            out.extend(keyed.into_iter().map(|k| k.1));
        }
        None if matches!(q.view, View::Hosts | View::Resources) => {}
        None => {
            // Newest first within the same urgency; ids start with their time.
            let mut keyed: Vec<(u8, Line)> = out
                .drain(..)
                .map(|l| (urgency(&hosts[l.host], &l, hosts[l.host].get(l.kind, &l.id).unwrap_or(&Value::Null)), l))
                .collect();
            keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.id.cmp(&a.1.id)));
            out.extend(keyed.into_iter().map(|k| k.1));
        }
    }
}

/// Host → workspace → session → subagents and open tasks.
fn tree(hosts: &[Host], q: &Query) -> Vec<Line> {
    let mut out = vec![];
    let first = distinct(hosts, q.scope);
    for (i, h) in hosts.iter().enumerate().filter(|(i, _)| first[*i]) {
        let shown: Vec<(&String, &Value)> =
            h.all(Kind::Session).filter(|(_, v)| q.filter.matches(h, Kind::Session, v)).collect();
        if shown.is_empty() && !q.filter.is_empty() {
            continue;
        }
        let is_closed = |id: &str| q.collapsed.contains(&(h.name().to_string(), id.to_string()));
        let mut push = |kind, id: &str, depth, heading| out.push(Line { host: i, kind, id: id.into(), depth, heading });
        push(Kind::Host, h.name(), 0, true);
        if is_closed("") {
            continue;
        }
        let mut spaces: Vec<&str> = shown.iter().map(|(_, v)| str(v, "workspace")).collect();
        spaces.sort_unstable();
        spaces.dedup();
        for w in spaces {
            push(Kind::Workspace, w, 1, true);
            if is_closed(w) {
                continue;
            }
            for (id, _) in shown.iter().filter(|(_, v)| str(v, "workspace") == w) {
                push(Kind::Session, id, 2, false);
                if is_closed(id) {
                    continue;
                }
                for (t, _) in
                    h.all(Kind::Task).filter(|(_, t)| t["session"] == id.as_str() && !finished(str(t, "state")))
                {
                    push(Kind::Task, t, 3, false);
                }
                agents(h, id, 3, &mut push);
            }
        }
    }
    out
}
fn agents(h: &Host, parent: &str, depth: u8, push: &mut impl FnMut(Kind, &str, u8, bool)) {
    if depth > 10 {
        return;
    }
    for (id, a) in
        h.all(Kind::Agent).filter(|(_, a)| a["parent"] == parent && (str(a, "state") == "running" || recent(a)))
    {
        push(Kind::Agent, id, depth, false);
        agents(h, str(a, "session"), depth + 1, push);
    }
}

/// Widths of the columns that fit into `width`, by index. Zero hides one.
pub fn widths(cols: &[Col], width: u16, several: bool) -> Vec<u16> {
    let mut w: Vec<u16> = cols.iter().map(|c| if c.key == "host" && !several { 0 } else { c.min }).collect();
    let total = |w: &[u16]| w.iter().filter(|n| **n > 0).map(|n| n + 1).sum::<u16>().saturating_sub(1);
    while total(&w) > width {
        let Some(i) = (0..cols.len()).filter(|i| w[*i] > 0 && cols[*i].rank > 0).max_by_key(|i| cols[*i].rank) else {
            break;
        };
        w[i] = 0;
    }
    let left = width.saturating_sub(total(&w));
    let shares: u16 = cols.iter().zip(&w).filter(|(_, n)| **n > 0).map(|(c, _)| c.grow).sum();
    if let Some(each) = left.checked_div(shares) {
        for (c, n) in cols.iter().zip(&mut w).filter(|(_, n)| **n > 0) {
            *n += each * c.grow;
        }
    }
    w
}
