//! What the dashboard remembers between runs: how it looked, and where the
//! hosts stood. Never conversations, output or credentials.
use crate::model::{Fresh, Host, Kind, Ref, str};
use crate::rows::View;
use healix_client::Hello;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub view: Option<View>,
    pub nav: bool,
    pub details: bool,
    pub activity: bool,
    pub nav_width: u16,
    pub details_width: u16,
    pub activity_height: u16,
    pub tree: bool,
    /// Column and direction per view.
    pub sort: BTreeMap<View, (usize, bool)>,
    pub filters: BTreeMap<View, String>,
    pub selected: BTreeMap<View, Ref>,
    pub favorites: Vec<Ref>,
    /// Sessions attached to last, newest first.
    pub recent: Vec<Ref>,
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            view: None,
            nav: true,
            details: true,
            activity: true,
            nav_width: 26,
            details_width: 44,
            activity_height: 6,
            tree: false,
            sort: BTreeMap::new(),
            filters: BTreeMap::new(),
            selected: BTreeMap::new(),
            favorites: vec![],
            recent: vec![],
        }
    }
}

/// Summaries of a host as they were when it was last seen.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Cached {
    pub server_id: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub version: String,
    pub at: String,
    pub sessions: Vec<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct Store {
    pub prefs_file: Option<PathBuf>,
    pub cache_file: Option<PathBuf>,
}

fn read<T: serde::de::DeserializeOwned + Default>(p: &Option<PathBuf>) -> T {
    p.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}
fn write(p: &Option<PathBuf>, v: &impl Serialize) {
    if let (Some(p), Ok(b)) = (p, serde_json::to_vec_pretty(v))
        && let Err(e) = healix_core::paths::write_private(p, &b)
    {
        tracing::warn!("{}: {e}", p.display());
    }
}

impl Store {
    pub fn prefs(&self) -> Prefs {
        read(&self.prefs_file)
    }
    pub fn save_prefs(&self, p: &Prefs) {
        write(&self.prefs_file, p);
    }
    pub fn cache(&self) -> BTreeMap<String, Cached> {
        read(&self.cache_file)
    }
    pub fn save_cache(&self, hosts: &[Host]) {
        let mut all = self.cache();
        for h in hosts.iter().filter(|h| matches!(h.fresh, Fresh::Live | Fresh::Stale)) {
            all.insert(h.name().into(), remember(h));
        }
        all.retain(|n, _| hosts.iter().any(|h| h.name() == n));
        write(&self.cache_file, &all);
    }
}

fn remember(h: &Host) -> Cached {
    let sessions = h
        .all(Kind::Session)
        .take(1000)
        .map(|(id, s)| {
            // Titles are made from prompts, so only names a person gave are kept.
            let name = if s["named"] == true { str(s, "name").to_string() } else { crate::rows::short(id) };
            json!({"id": id, "name": name, "named": s["named"], "state": s["state"], "kind": s["kind"], "profile": s["profile"], "model": s["model"],
                "tasks": s["tasks"], "created_at": s["created_at"], "updated_at": s["updated_at"]})
        })
        .collect();
    Cached {
        server_id: h.server.clone(),
        hostname: h.hello.hostname.clone(),
        os: h.hello.os.clone(),
        arch: h.hello.arch.clone(),
        version: h.hello.version.clone(),
        at: h.synced_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
        sessions,
    }
}

pub fn restore(h: &mut Host, c: &Cached) {
    h.server = c.server_id.clone();
    h.hello = Hello {
        server_id: c.server_id.clone(),
        hostname: c.hostname.clone(),
        os: c.os.clone(),
        arch: c.arch.clone(),
        version: c.version.clone(),
        ..Default::default()
    };
    h.synced_at = healix_core::parse_time(&c.at);
    h.items.insert(
        Kind::Session,
        c.sessions.iter().filter_map(|s| Some((s["id"].as_str()?.to_string(), s.clone()))).collect(),
    );
    h.fresh = Fresh::Cached;
}
