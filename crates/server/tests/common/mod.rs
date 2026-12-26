#![allow(dead_code)]
use healix_agent::Runtime;
use healix_client::client::Identity;
use healix_client::transport::Memory;
use healix_client::{Client, Event, Filter, Link, LinkOptions, Role, RpcError};
use healix_core::{Config, Paths, new_id};
use healix_server::{Mode, Options, Server};
use healix_storage::Db;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub struct Host {
    pub dir: tempfile::TempDir,
    pub config: Config,
}

pub fn call(tool: &str, args: Value) -> Value {
    json!({"name": tool, "arguments": args})
}

/// A program that takes `secs` seconds, for both platforms.
pub fn sleeper(secs: u32) -> Value {
    if cfg!(windows) {
        json!({"program": "ping", "args": ["-n", (secs + 1).to_string(), "127.0.0.1"]})
    } else {
        json!({"program": "sleep", "args": [secs.to_string()]})
    }
}

impl Host {
    pub fn new(script: Value, edit: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("프로젝트 a")).unwrap();
        std::fs::create_dir_all(dir.path().join("b")).unwrap();
        let f = dir.path().join("script.json");
        std::fs::write(&f, script.to_string()).unwrap();
        let mut config =
            Config::parse_toml("[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n", &f).unwrap();
        config.providers.get_mut("mock").unwrap().script = Some(f);
        // Its requests would mix with those that the tests count.
        config.agent.auto_title = false;
        edit(&mut config);
        Self { dir, config }
    }
    pub fn a(&self) -> PathBuf {
        self.dir.path().join("프로젝트 a")
    }
    pub fn b(&self) -> PathBuf {
        self.dir.path().join("b")
    }
    pub fn paths(&self) -> Paths {
        Paths::under(&self.dir.path().join("home"))
    }
    pub async fn start(&self, mode: Mode) -> Arc<Server> {
        self.start_in(Options { mode, safe_mode: false }).await
    }
    pub async fn start_in(&self, opts: Options) -> Arc<Server> {
        let paths = self.paths();
        paths.ensure().unwrap();
        let db = Db::open(&paths.database()).unwrap();
        let rt = Runtime::new(self.config.clone(), paths, db).unwrap();
        Server::start(rt, opts).await.unwrap()
    }
}

pub fn connector(s: &Arc<Server>) -> Arc<Memory> {
    let weak = Arc::downgrade(s);
    Arc::new(Memory(Box::new(move || {
        let (a, b) = tokio::io::duplex(64 * 1024);
        if let Some(s) = weak.upgrade() {
            tokio::spawn(s.serve(Box::new(b), Default::default()));
        }
        Box::new(a)
    })))
}

pub async fn link(s: &Arc<Server>, name: &str, role: Role) -> Arc<Link> {
    Link::connect(connector(s), LinkOptions::new(Identity::new(name, role))).await.unwrap()
}

pub async fn act(l: &Link, m: &str, p: Value) -> Value {
    l.act(m, p.clone()).await.unwrap_or_else(|e| panic!("{m} {p}: {e:?}"))
}
pub async fn get(l: &Link, m: &str, p: Value) -> Value {
    l.get(m, p.clone()).await.unwrap_or_else(|e| panic!("{m} {p}: {e:?}"))
}
pub fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().into()
}

/// Wait until a task reaches one of the given states.
pub async fn until(l: &Link, task: &str, states: &[&str]) -> Value {
    for _ in 0..400 {
        let t = get(l, "task.get", json!({"id": task})).await;
        if states.contains(&t["state"].as_str().unwrap()) {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("task never became {states:?}: {}", get(l, "task.get", json!({"id": task})).await);
}

pub async fn events(c: &Client, session: &str, after: i64, last: &str) -> Vec<Event> {
    let f = Filter { session: session.into(), ..Default::default() };
    let mut sub = c.subscribe(&f, after).await.unwrap();
    let mut v = vec![];
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_secs(10), sub.next()).await {
        let done = e.kind == last;
        v.push(e);
        if done {
            return v;
        }
    }
    panic!("no {last} among {:?}", v.iter().map(|e| &e.kind).collect::<Vec<_>>());
}

pub fn code_of(r: Result<Value, RpcError>) -> i32 {
    r.expect_err("must be refused").code
}
pub fn request_id() -> String {
    new_id("req")
}

/// Copy of the database as a killed process would leave it.
pub async fn crash(h: &Host, s: Arc<Server>) {
    let image = h.dir.path().join("image.db");
    s.rt.db.backup(&image).unwrap();
    s.shutdown().await;
    drop(s);
    let db = h.paths().database();
    for ext in ["", "-wal", "-shm"] {
        // Windows refuses while the old server still has the file open, and a
        // log left behind would tell the new one what happened after the crash.
        let f = format!("{}{ext}", db.display());
        for _ in 0..200 {
            let _ = std::fs::remove_file(&f);
            if !Path::new(&f).exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!Path::new(&f).exists(), "{f} is still in use");
    }
    std::fs::copy(image, db).unwrap();
}
