//! The authority on what may run. The model proposes; this module decides.
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use healix_core::config::{Config, Profile};
use healix_core::{Paths, brand};
use healix_platform::sys::{CASE_INSENSITIVE_PATHS, familiar_path};
use healix_storage::Db;
use serde::Serialize;
use std::path::{Component, Path, PathBuf};

/// Risk class R0 (observation) to R5 (forbidden).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Risk(u8);

impl Risk {
    pub const R0: Risk = Risk(0);
    pub const R1: Risk = Risk(1);
    pub const R2: Risk = Risk(2);
    pub const R3: Risk = Risk(3);
    pub const R4: Risk = Risk(4);
    pub const R5: Risk = Risk(5);
    pub fn new(n: u8) -> Self {
        Risk(n.min(5))
    }
}
impl std::fmt::Display for Risk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "R{}", self.0)
    }
}
impl Serialize for Risk {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// What a tool call would do, as determined by the tool from its arguments.
#[derive(Debug, Clone)]
pub struct Assessment {
    pub risk: Risk,
    pub mutates: bool,
    pub reads: Vec<PathBuf>,
    pub writes: Vec<PathBuf>,
    /// One line for prompts and logs.
    pub summary: String,
    pub reason: String,
    /// What "allow for this session" would cover, e.g. `exec:cargo`.
    pub scope: Option<String>,
}

impl Assessment {
    pub fn new(risk: Risk, summary: impl Into<String>) -> Self {
        Self {
            risk,
            mutates: risk >= Risk::R2,
            reads: vec![],
            writes: vec![],
            summary: summary.into(),
            reason: String::new(),
            scope: None,
        }
    }
    pub fn mutating(mut self, yes: bool) -> Self {
        self.mutates = yes;
        self
    }
    pub fn reads(mut self, p: PathBuf) -> Self {
        self.reads.push(p);
        self
    }
    pub fn writes(mut self, p: PathBuf) -> Self {
        self.writes.push(p);
        self.mutates = true;
        self
    }
    pub fn because(mut self, why: impl Into<String>) -> Self {
        self.reason = why.into();
        self
    }
    pub fn scope(mut self, s: impl Into<String>) -> Self {
        self.scope = Some(s.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow,
    Ask { risk: Risk, reason: String },
    Deny { reason: String },
}

pub const KV_PAUSED: &str = "emergency_pause";
pub const KV_REMEDIATION_OFF: &str = "remediation_disabled";

pub struct PolicyEngine {
    config: Config,
    denied: GlobSet,
    protected: Vec<PathBuf>,
    artifacts: PathBuf,
    worktrees: PathBuf,
    db: Db,
}

impl PolicyEngine {
    pub fn new(config: &Config, paths: &Paths, db: Db) -> anyhow::Result<Self> {
        let mut set = GlobSetBuilder::new();
        for p in &config.policy.deny_paths {
            let p = expand_home(p);
            let mut g = GlobBuilder::new(&p);
            set.add(g.case_insensitive(CASE_INSENSITIVE_PATHS).build()?);
        }
        let mut protected = vec![
            normalize(&paths.config_dir),
            normalize(&paths.data_dir),
            normalize(&paths.log_dir),
            normalize(&paths.config_file()),
        ];
        if let Ok(exe) = std::env::current_exe() {
            protected.push(normalize(&exe));
        }
        if !cfg!(windows) {
            protected.push(PathBuf::from(format!("/etc/systemd/system/{}.service", brand::BIN_NAME)));
        }
        Ok(Self {
            config: config.clone(),
            denied: set.build()?,
            protected,
            artifacts: normalize(&paths.artifacts()),
            worktrees: normalize(&paths.worktrees()),
            db,
        })
    }

    pub fn tool_available(&self, tool: &str) -> bool {
        let hit = |list: &[String]| list.iter().any(|p| Glob::new(p).is_ok_and(|g| g.compile_matcher().is_match(tool)));
        let p = &self.config.policy;
        (p.allow_tools.is_empty() || hit(&p.allow_tools)) && !hit(&p.deny_tools)
    }

    pub fn paused(&self) -> bool {
        // Fail closed: if the switch cannot be read, treat it as pulled.
        self.db.get(KV_PAUSED).map_or(true, |v| v.is_some())
    }

    pub fn path_denied(&self, p: &Path) -> bool {
        let p = normalize(p);
        let slashed = p.to_string_lossy().replace('\\', "/");
        self.denied.is_match(&p)
            || self.denied.is_match(&slashed)
            || familiar_path(&p).is_some_and(|p| self.denied.is_match(p))
            || self.is_secret_store(&p)
    }

    /// Configuration and state directories. Artifacts and logs may be read.
    fn is_secret_store(&self, p: &Path) -> bool {
        let db = self.db.path();
        !db.as_os_str().is_empty() && fold(p).starts_with(&fold(&normalize(db)))
    }

    fn is_protected(&self, p: &Path) -> bool {
        !is_under(p, &self.worktrees) && self.protected.iter().any(|d| is_under(p, d))
    }

    pub fn decide(&self, tool: &str, a: &Assessment, profile: Profile, workspace: &Path) -> Decision {
        let deny = |reason: String| Decision::Deny { reason };
        if !self.tool_available(tool) {
            return deny(format!("tool {tool} is disabled by the operator"));
        }
        if self.paused() && (a.mutates || a.risk > Risk::R1) {
            return deny("the emergency pause is active; only observation is allowed".into());
        }
        if a.risk >= Risk::R5 {
            return deny(format!("forbidden: {}", a.reason));
        }
        for p in a.reads.iter().chain(&a.writes) {
            if self.path_denied(p) {
                return deny(format!("{} is on the denied path list", p.display()));
            }
        }
        let ws = normalize(workspace);
        let mut risk = a.risk;
        let mut reason = a.reason.clone();
        let mut allowed: Vec<PathBuf> = self.config.policy.write_paths.iter().map(|p| normalize(p)).collect();
        allowed.push(ws);
        for p in a.writes.iter().map(|p| normalize(p)) {
            if self.is_protected(&p) {
                return deny(format!("{} belongs to {} itself", p.display(), brand::DISPLAY_NAME));
            }
            if !allowed.iter().any(|d| is_under(&p, d)) {
                risk = risk.max(Risk::R3);
                reason = format!("{} is outside the workspace", p.display());
            }
        }
        if self.config.policy.restrict_reads {
            for p in a.reads.iter().map(|p| normalize(p)) {
                if !allowed.iter().chain([&self.artifacts]).any(|d| is_under(&p, d)) {
                    return deny(format!("{} is outside the readable directories", p.display()));
                }
            }
        }
        if risk <= Risk::R1 && a.writes.is_empty() {
            return Decision::Allow;
        }
        let ask = || Decision::Ask { risk, reason: reason.clone() };
        match profile {
            Profile::ReadOnly => deny("the read-only profile allows no changes".into()),
            Profile::Interactive
                if risk <= Risk::R2 && !a.writes.is_empty() && self.config.policy.auto_accept_edits =>
            {
                Decision::Allow
            }
            Profile::Interactive | Profile::Supervised => ask(),
            Profile::Autonomous if risk <= Risk::R2 => Decision::Allow,
            Profile::Autonomous => ask(),
        }
    }
}

fn expand_home(p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(rest) => match std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            Ok(h) => format!("{}/{rest}", h.replace('\\', "/")),
            Err(_) => p.into(),
        },
        None => p.into(),
    }
}

/// Resolve `..` and symlinks as far as the path exists, so that neither can be
/// used to step around a path rule.
pub fn normalize(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut clean = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                // Resolve what came before first: `link/..` is relative to the target.
                clean = strip_verbatim(clean.canonicalize().unwrap_or(clean));
                clean.pop();
            }
            Component::CurDir => {}
            c => clean.push(c),
        }
    }
    let mut rest = vec![];
    let mut base = clean.clone();
    loop {
        if let Ok(real) = base.canonicalize() {
            let mut out = strip_verbatim(real);
            out.extend(rest.iter().rev());
            return out;
        }
        // A dangling symlink still decides where a write would land.
        if let Ok(target) = std::fs::read_link(&base)
            && rest.len() < 64
        {
            let target = base.parent().map_or(target.clone(), |d| d.join(&target));
            let mut out = if target == base { base.clone() } else { normalize(&target) };
            out.extend(rest.iter().rev());
            return out;
        }
        match (base.file_name().map(|n| n.to_owned()), base.pop()) {
            (Some(n), true) => rest.push(n),
            _ => return clean,
        }
    }
}

/// Drop the `\\?\` prefix that Windows adds to canonical paths.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if !s.starts_with("UNC") => PathBuf::from(s),
        _ => p,
    }
}

fn is_under(p: &Path, dir: &Path) -> bool {
    if CASE_INSENSITIVE_PATHS {
        return Path::new(&fold(p)).starts_with(fold(dir));
    }
    p.starts_with(dir)
}

/// For comparing names as the file system does.
fn fold(p: &Path) -> String {
    let s = p.to_string_lossy();
    if CASE_INSENSITIVE_PATHS { s.to_lowercase() } else { s.into_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        dir: tempfile::TempDir,
        engine: PolicyEngine,
        db: Db,
    }
    fn env(edit: impl FnOnce(&mut Config)) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let db = Db::open(&paths.database()).unwrap();
        let mut c = Config::default();
        edit(&mut c);
        std::fs::create_dir_all(dir.path().join("ws")).unwrap();
        Env { engine: PolicyEngine::new(&c, &paths, db.clone()).unwrap(), db, dir }
    }
    impl Env {
        fn decide(&self, a: Assessment, p: Profile) -> Decision {
            self.engine.decide("t", &a, p, &self.dir.path().join("ws"))
        }
        fn write(&self, rel: &str) -> Assessment {
            Assessment::new(Risk::R2, "w").writes(self.dir.path().join(rel))
        }
    }
    fn asks(d: &Decision) -> bool {
        matches!(d, Decision::Ask { .. })
    }
    fn denies(d: &Decision) -> bool {
        matches!(d, Decision::Deny { .. })
    }

    #[test]
    fn another_spelling_of_a_name_opens_nothing() {
        let e = env(|_| {});
        let db = e.db.path().to_path_buf();
        assert!(e.engine.path_denied(&db));
        assert!(e.engine.path_denied(&e.dir.path().join("ws/.ssh/new")));
        assert!(e.engine.path_denied(Path::new("/etc/shadow")) || cfg!(windows));
        let config = e.dir.path().join("home/CONFIG/new.toml");
        let d = e.engine.decide("t", &Assessment::new(Risk::R2, "w").writes(config), Profile::Autonomous, e.dir.path());
        assert_eq!(denies(&d), CASE_INSENSITIVE_PATHS);
        assert_eq!(e.engine.path_denied(&e.dir.path().join("ws/.SSH/new")), CASE_INSENSITIVE_PATHS);
        let upper = db.with_file_name(db.file_name().unwrap().to_string_lossy().to_uppercase() + "-new");
        assert_eq!(e.engine.path_denied(&upper), CASE_INSENSITIVE_PATHS);
    }

    #[test]
    fn profiles_by_risk() {
        let e = env(|_| {});
        let at = |r, p| e.decide(Assessment::new(Risk::new(r), "x"), p);
        for p in [Profile::ReadOnly, Profile::Interactive, Profile::Supervised, Profile::Autonomous] {
            assert_eq!(at(0, p), Decision::Allow);
            assert_eq!(at(1, p), Decision::Allow);
            assert!(denies(&at(5, p)));
        }
        for r in 2..5 {
            assert!(denies(&at(r, Profile::ReadOnly)));
            assert!(asks(&at(r, Profile::Interactive)) && asks(&at(r, Profile::Supervised)));
        }
        assert_eq!(at(2, Profile::Autonomous), Decision::Allow);
        assert!(asks(&at(3, Profile::Autonomous)) && asks(&at(4, Profile::Autonomous)));
    }

    #[test]
    fn pause_blocks_changes_in_every_profile() {
        let e = env(|_| {});
        e.db.set(KV_PAUSED, "op").unwrap();
        assert!(denies(&e.decide(Assessment::new(Risk::R2, "x"), Profile::Autonomous)));
        assert!(denies(&e.decide(e.write("ws/a"), Profile::Interactive)));
        assert_eq!(e.decide(Assessment::new(Risk::R0, "x"), Profile::Autonomous), Decision::Allow);
    }

    #[test]
    fn own_files_and_escapes_are_blocked() {
        let e = env(|c| c.policy.write_paths = vec![]);
        for p in ["home/config/config.toml", "home/data/healix.db", "ws/../home/config/config.toml"] {
            assert!(denies(&e.decide(e.write(p), Profile::Autonomous)), "{p}");
        }
        let db = e.dir.path().join("home/data/healix.db-wal");
        assert!(denies(&e.decide(Assessment::new(Risk::R0, "r").reads(db), Profile::Interactive)));
        assert!(asks(&e.decide(e.write("other/file"), Profile::Autonomous)), "outside the workspace needs approval");
        assert_eq!(e.decide(e.write("ws/한글/file"), Profile::Autonomous), Decision::Allow);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_do_not_escape() {
        let e = env(|_| {});
        let link = e.dir.path().join("ws/link");
        std::os::unix::fs::symlink(e.dir.path().join("home/config"), &link).unwrap();
        assert!(denies(&e.decide(e.write("ws/link/config.toml"), Profile::Autonomous)));
        std::os::unix::fs::symlink(e.dir.path().join("home/config/new.toml"), e.dir.path().join("ws/dangling"))
            .unwrap();
        assert!(denies(&e.decide(e.write("ws/dangling"), Profile::Autonomous)));
        assert!(denies(&e.decide(e.write("ws/link/../data/x"), Profile::Autonomous)));
    }

    #[test]
    fn denied_paths_and_tools() {
        let e = env(|c| c.policy.deny_tools = vec!["net_*".into()]);
        let key = Assessment::new(Risk::R0, "r").reads(PathBuf::from("/home/u/.ssh/id_rsa"));
        assert!(denies(&e.decide(key, Profile::Interactive)));
        assert!(!e.engine.tool_available("net_get") && e.engine.tool_available("read"));
        let e = env(|c| c.policy.allow_tools = vec!["read".into()]);
        assert!(!e.engine.tool_available("exec"));
    }
}
