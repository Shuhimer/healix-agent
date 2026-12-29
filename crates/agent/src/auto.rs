//! The scope confirmed by one controller. Never serialized or inherited.
//! Only policy decides which calls it covers.
use crate::{Decision, Runtime, Tool, ToolCtx, policy::normalize, session::Session};
use healix_core::{config::Profile, sha256_hex};
use healix_platform::{file, shell::which};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq)]
pub struct Scope {
    pub(crate) session: String,
    pub(crate) root: PathBuf,
    pub(crate) profile: Profile,
    pub(crate) revision: Option<String>,
    pub(crate) cargo: Option<Bundle>,
    pub(crate) node: Option<Bundle>,
}

impl Scope {
    pub fn cargo(&self) -> bool {
        self.cargo.is_some()
    }
    pub fn node(&self) -> bool {
        self.node.is_some()
    }
    pub fn restrict(mut self, cargo: bool, node: bool) -> Self {
        if !cargo {
            self.cargo = None;
        }
        if !node {
            self.node = None;
        }
        self
    }
}

#[derive(Default)]
pub struct Auto {
    scope: Option<Arc<Scope>>,
    minutes: u64,
    until: Option<Instant>,
    task: Option<String>,
    reject: bool,
    uses: u64,
}

impl Auto {
    pub fn enable(&mut self, scope: Scope, minutes: u64, reject: bool) {
        self.revoke();
        if !matches!(minutes, 0 | 30 | 60) || scope.revision.is_none() {
            return;
        }
        self.scope = Some(Arc::new(scope));
        self.minutes = minutes;
        self.until = (minutes != 0).then(|| Instant::now() + Duration::from_secs(minutes * 60));
        self.reject = reject;
    }
    pub fn active(&self) -> bool {
        self.scope.is_some() && self.until.is_none_or(|until| Instant::now() < until)
    }
    pub fn revoke(&mut self) {
        *self = Self::default();
    }
    pub fn uses(&self) -> u64 {
        self.uses
    }
    pub fn bind(&mut self, task: &str) {
        if self.active() && !task.is_empty() && self.task.is_none() {
            self.task = Some(task.into());
        } else {
            self.revoke();
        }
    }
    pub fn finish(&mut self, task: &str) {
        if self.task.as_deref() == Some(task) {
            self.task = None;
            if self.minutes == 0 || !self.active() {
                self.revoke();
            }
        }
    }
    pub fn summary(&self) -> Value {
        let Some(scope) = self.scope.as_ref().filter(|_| self.active()) else { return Value::Null };
        let left = self.until.map_or(0, |e| e.saturating_duration_since(Instant::now()).as_secs());
        json!({"cargo":scope.cargo(),"node":scope.node(),"minutes":self.minutes,
            "remaining_secs":left,"reject":self.reject,"uses":self.uses(),"bound":self.task.is_some()})
    }
    pub(crate) fn bound(&self, task: &str) -> Option<(Arc<Scope>, bool)> {
        if self.active() && self.task.as_deref() == Some(task) {
            Some((self.scope.clone()?, self.reject))
        } else {
            None
        }
    }
    pub(crate) fn take(&mut self, expected: &Arc<Scope>, task: &str) -> bool {
        if self.bound(task).is_some_and(|(scope, _)| Arc::ptr_eq(expected, &scope)) {
            self.uses += 1;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Bundle {
    pub program: PathBuf,
    identity: String,
}

// The executable can be a launcher such as rustup. Keep the invocation name
// and check both the launcher and its resolved target outside the workspace.
fn binary(program: &str, root: &Path) -> Option<(PathBuf, String)> {
    let path = which(program)?;
    let real = path.canonicalize().ok()?;
    if !path.is_absolute() || path.starts_with(root) || normalize(&path).starts_with(root) {
        return None;
    }
    let m = real.metadata().ok()?;
    let id = match file::look(&real).map(|(mark, _)| mark) {
        Some(mark) => json!(mark),
        None => {
            if !m.is_file() || m.len() > 128 << 20 {
                return None;
            }
            json!(sha256_hex(std::fs::read(&real).ok()?))
        }
    };
    Some((path, json!([real, id]).to_string()))
}

pub(crate) fn digest(paths: impl IntoIterator<Item = PathBuf>) -> Option<String> {
    let mut ids = vec![];
    for p in paths {
        let text = match p.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Ok(m) if m.is_file() => Some(sha256_hex(crate::rules::read_small(&p).ok()?)),
            _ => return None,
        };
        ids.push((p, text));
    }
    Some(sha256_hex(serde_json::to_vec(&ids).ok()?))
}

pub(crate) fn bundle(root: &Path, cargo: bool) -> Option<Bundle> {
    let (manifest, name, files) = if cargo {
        (
            "Cargo.toml",
            "cargo",
            &[
                "Cargo.toml",
                "Cargo.lock",
                "build.rs",
                "rust-toolchain",
                "rust-toolchain.toml",
                ".cargo/config",
                ".cargo/config.toml",
            ][..],
        )
    } else {
        ("package.json", "npm", &["package.json", "package-lock.json", "npm-shrinkwrap.json", ".npmrc"][..])
    };
    if !root.join(manifest).is_file() {
        return None;
    }
    let (program, id) = binary(name, root)?;
    let node = if cargo { None } else { Some(binary("node", root)?) };
    let home = std::env::home_dir()?;
    let mut configs = vec![];
    if cargo {
        let base = std::env::var_os("CARGO_HOME").map_or_else(|| home.join(".cargo"), PathBuf::from);
        if !base.is_absolute() {
            return None;
        }
        configs.extend(["config", "config.toml"].map(|name| base.join(name)));
    }
    let files = digest(root.ancestors().flat_map(|p| files.iter().map(move |f| p.join(f))).chain(configs))?;
    let identity = sha256_hex(json!([id, node, files, environment()]).to_string());
    Some(Bundle { program, identity })
}

// Runtime overrides, preload variables and credentials do not belong to
// a bundle. The operator's scrub list and the project's tighter rules still apply.
fn environment() -> Vec<(String, String)> {
    ["HOME", "PATH", "LANG", "LC_ALL", "CARGO_HOME", "RUSTUP_HOME"]
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), std::env::var(key).ok()?)))
        .collect()
}

impl Runtime {
    /// Capture the preview once. Confirmation may only narrow this scope.
    pub fn auto_scope(&self, s: &Session, cargo: bool, node: bool) -> Scope {
        let root = normalize(&s.workspace);
        let revision = digest(crate::rules::project_files(&s.workspace));
        let enabled = revision.is_some() && (cargo || node) && self.policy.auto_isolated(&s.workspace);
        Scope {
            session: s.id.clone(),
            root: root.clone(),
            profile: s.permission(),
            revision,
            cargo: (enabled && cargo).then(|| bundle(&root, true)).flatten(),
            node: (enabled && node).then(|| bundle(&root, false)).flatten(),
        }
    }
}

pub(crate) struct Ticket {
    pub scope: Arc<Scope>,
    pub task: String,
}

impl Ticket {
    pub(crate) fn current(s: &Session) -> Option<(Self, bool)> {
        let live = s.live();
        let turn = live.turn.as_ref()?;
        if !turn.attended || s.depth != 0 || turn.session != s.id || live.above.is_some() {
            return None;
        }
        let (scope, reject) = live.auto.bound(&turn.id)?;
        let task = turn.id.clone();
        Some((Self { scope, task }, reject))
    }

    /// Recheck after all waits, then carry the confined launch specification
    /// into the tool instead of looking up the program or sandbox again.
    pub(crate) async fn start(
        &self,
        ctx: &ToolCtx,
        tool: &Tool,
        args: &Value,
    ) -> Option<Option<healix_platform::ExecSpec>> {
        let s = &ctx.session;
        let rt = &ctx.rt;
        let a = tool.assessment(args, ctx);
        if rt.guard_lost(ctx, &tool.name, &a).await || ctx.cancel.is_cancelled() || !rt.tool_allowed(s, &tool.name) {
            return None;
        }
        let Decision::Ask { risk, always: false, .. } = rt.judge(s, tool, &a) else { return None };
        if !rt.policy.automatic(&self.scope, s, &tool.name, args, &a, risk) {
            return None;
        }
        let spec = if tool.name == "exec" {
            let b = if args["program"] == "cargo" { &self.scope.cargo } else { &self.scope.node };
            let path = b.as_ref()?.program.to_str()?;
            let cmd = healix_platform::ExecSpec::new(path, crate::tool::strings(args, "args"));
            let mut cmd = rt.confine(rt.limit(cmd, &s.workspace, None), &s.workspace, &s.id).ok()?;
            let keep = environment().into_iter().filter(|(k, _)| !cmd.is_scrubbed(k.as_ref())).collect::<Vec<_>>();
            if !keep.iter().any(|(k, _)| k == "PATH") {
                return None;
            }
            cmd.scrub.push("*".into());
            cmd.env.extend(keep);
            let limits = cmd.sandbox.as_mut()?;
            if limits.network {
                return None;
            }
            let home = std::env::home_dir()?;
            let cargo = std::env::var_os("CARGO_HOME").map_or_else(|| home.join(".cargo"), PathBuf::from);
            limits.no_read.extend(["credentials", "credentials.toml"].map(|p| cargo.join(p)));
            limits
                .no_read
                .extend([".netrc", ".npmrc", ".git-credentials", ".docker/config.json"].map(|p| home.join(p)));
            limits.no_read.extend([".env", ".npmrc"].map(|p| self.scope.root.join(p)));
            limits
                .no_write
                .extend([".git", ".github", ".healix", ".claude", ".cargo"].map(|p| self.scope.root.join(p)));
            Some(cmd)
        } else {
            None
        };
        let (current, _) = Ticket::current(s)?;
        if self.task != current.task || ctx.cancel.is_cancelled() || !s.live().auto.take(&self.scope, &self.task) {
            return None;
        }
        Some(spec)
    }
}
