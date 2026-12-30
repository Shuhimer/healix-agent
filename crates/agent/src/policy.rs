//! The authority on what may run. The model proposes; this module decides.
use crate::rules::{self, Rules};
use crate::sandbox::Sandbox;
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use healix_core::config::{Config, Profile};
use healix_core::i18n::Said;
use healix_core::sandbox::Tighter;
use healix_core::{Paths, brand};
use healix_platform::sandbox::Support;
use healix_platform::sys::{CASE_INSENSITIVE_PATHS, familiar_path};
use healix_storage::Db;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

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

impl<'de> serde::Deserialize<'de> for Risk {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let n = s.strip_prefix('R').and_then(|n| n.parse().ok()).filter(|n| *n <= 5);
        n.map(Risk).ok_or_else(|| serde::de::Error::custom("no risk class"))
    }
}

/// What a tool call would do, as determined by the tool from its arguments.
#[derive(Debug, Clone)]
pub struct Assessment {
    pub risk: Risk,
    pub mutates: bool,
    pub reads: Vec<PathBuf>,
    pub writes: Vec<PathBuf>,
    /// Of these, the files that a command may remove or replace because the
    /// session made them, and whether it writes there. What is there is kept
    /// before it runs.
    pub alters: BTreeMap<PathBuf, bool>,
    /// A command changes more than `writes` says.
    pub elsewhere: bool,
    /// One line for prompts and logs.
    pub summary: String,
    pub reason: String,
    /// What "allow for this session" would cover, e.g. `exec:cargo`.
    pub scope: Option<String>,
    /// The single commands of a program or script call, each with its risk.
    pub commands: Vec<(Risk, Vec<String>)>,
    /// The same commands with the words as they were written, if `commands` has
    /// them in small letters, as rules for `cmd` do. For finding files.
    pub typed: Vec<Vec<String>>,
    pub script: Option<String>,
    /// Whether `commands` is certainly all that the call does.
    pub analyzed: bool,
    /// Where a command begins to run. `None` is the workspace.
    pub cwd: Option<PathBuf>,
    /// Files that a command may refer to.
    pub mentions: Vec<PathBuf>,
    /// Leaves something for people or for later work, such as an incident,
    /// though it changes nothing that is being worked on.
    pub lasting: bool,
    /// The host, agent or skill that the call is about.
    pub target: Option<String>,
    /// Other names under which a rule or `deny_tools` may restrict the call.
    /// Nothing is allowed by them.
    pub also: Vec<String>,
    /// What the call has done later, as the call of another tool. All that
    /// holds for that one holds for this one too.
    pub inner: Option<Box<(String, Assessment)>>,
}

impl Assessment {
    /// Whether all that it changes are the files in `writes`.
    fn only_writes_files(&self) -> bool {
        !self.writes.is_empty() && !self.elsewhere
    }
    /// The commands with words that name files as they do in the shell.
    pub fn as_written(&self) -> impl Iterator<Item = (Risk, &[String])> {
        let typed = |(i, c): (usize, &(Risk, Vec<String>))| (i, c.0);
        self.commands
            .iter()
            .enumerate()
            .map(typed)
            .map(|(i, r)| (r, &**self.typed.get(i).unwrap_or(&self.commands[i].1)))
    }
    pub fn new(risk: Risk, summary: impl Into<String>) -> Self {
        Self {
            risk,
            mutates: risk >= Risk::R2,
            reads: vec![],
            writes: vec![],
            alters: BTreeMap::new(),
            elsewhere: false,
            summary: summary.into(),
            reason: String::new(),
            scope: None,
            commands: vec![],
            typed: vec![],
            script: None,
            analyzed: false,
            cwd: None,
            mentions: vec![],
            lasting: false,
            target: None,
            also: vec![],
            inner: None,
        }
    }
    pub fn mutating(mut self, yes: bool) -> Self {
        self.mutates = yes;
        self
    }
    pub fn lasting(mut self) -> Self {
        self.lasting = true;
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
    pub fn target(mut self, t: impl Into<String>) -> Self {
        self.target = Some(t.into());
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
    /// With `always`, neither an earlier answer nor a hook can stand in for
    /// the operator.
    Ask {
        risk: Risk,
        reason: String,
        always: bool,
    },
    Deny {
        reason: String,
    },
}

/// What hooks said about a call, the strictest answer first.
#[derive(Debug, Clone, PartialEq)]
pub enum HookVerdict {
    Deny(String),
    Ask(String),
    Allow,
}

/// The rules for a workspace, as of a state of its files.
struct Known {
    stamp: Vec<Option<(SystemTime, u64)>>,
    rules: Arc<Result<Rules, String>>,
    /// What the project's files have restricted so far.
    restrictions: (Vec<String>, Vec<String>, Tighter),
}

/// Why the read-only profile refuses a change.
pub(crate) const READ_ONLY: &str = "the read-only profile allows no changes";
pub const KV_PAUSED: &str = "emergency_pause";
pub const KV_REMEDIATION_OFF: &str = "remediation_disabled";

pub struct PolicyEngine {
    pub(crate) config: Config,
    pub(crate) paths: Paths,
    denied: GlobSet,
    protected: Vec<PathBuf>,
    config_dir: PathBuf,
    config_file: PathBuf,
    artifacts: PathBuf,
    worktrees: PathBuf,
    pub(crate) db: Db,
    rules: Mutex<HashMap<PathBuf, Known>>,
    /// The person's rules for files that are in no workspace.
    own: Rules,
    /// Before each look at the rules of a workspace. Only tests wait here, as
    /// for a disk that is gone.
    pub looking: std::sync::OnceLock<fn(&Path)>,
    /// What there is for a sandbox. Only tests say something else than the system.
    pub sandbox_support: std::sync::OnceLock<fn() -> Result<Support, Said>>,
}

fn quotable(r: &Rules, p: &Path) -> bool {
    let a = Assessment::new(Risk::R0, "").reads(p.into());
    r.denies("read", &a).is_none() && r.asks("read", &a).is_none()
}

impl PolicyEngine {
    pub fn new(config: &Config, paths: &Paths, db: Db) -> anyhow::Result<Self> {
        Rules::new(&config.shared, Path::new("/")).map_err(|e| anyhow::anyhow!("permissions: {e}"))?;
        // Relative patterns start in a workspace, so here in a place that has nothing.
        let nowhere = paths.config_dir.join(".no-workspace");
        let own = Rules::new(&config.shared, &nowhere).map_err(|e| anyhow::anyhow!("permissions: {e}"))?;
        let mut set = GlobSetBuilder::new();
        for p in &config.policy.deny_paths {
            let p = expand_home(p);
            let mut g = GlobBuilder::new(&p);
            set.add(g.case_insensitive(CASE_INSENSITIVE_PATHS).build()?);
            // This compares only English letters without their case.
            if CASE_INSENSITIVE_PATHS && let Ok(small) = Glob::new(&p.to_lowercase()) {
                set.add(small);
            }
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
        protected.extend(healix_platform::service::system_files());
        Ok(Self {
            config: config.clone(),
            paths: paths.clone(),
            denied: set.build()?,
            protected,
            config_dir: normalize(&paths.config_dir),
            config_file: normalize(&paths.config_file()),
            artifacts: normalize(&paths.artifacts()),
            worktrees: normalize(&paths.worktrees()),
            db,
            rules: Default::default(),
            own,
            looking: Default::default(),
            sandbox_support: Default::default(),
        })
    }

    /// The rules for a workspace. A change of a project's files can add rules
    /// while this process runs but not take any back, because the agent works
    /// where these files are.
    pub(crate) fn rules(&self, workspace: &Path) -> Arc<Result<Rules, String>> {
        if let Some(wait) = self.looking.get() {
            wait(workspace);
        }
        let files = rules::project_files(workspace);
        let stamp: Vec<_> =
            files.iter().map(|f| f.metadata().ok().and_then(|m| Some((m.modified().ok()?, m.len())))).collect();
        let mut all = self.rules.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(k) = all.get(workspace)
            && k.stamp == stamp
        {
            return k.rules.clone();
        }
        let earlier = all.remove(workspace).map(|k| k.restrictions).unwrap_or_default();
        let read = || {
            let mut r = Rules::new(&self.config.shared, workspace)?;
            r.add(&earlier.0, &earlier.1, workspace)?;
            r.sandbox.add(&earlier.2);
            for f in &files {
                match rules::read_small(f) {
                    Ok(s) => r.restrict(&s, workspace).map_err(|e| format!("{}: {e}", f.display()))?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("{}: {e}", f.display())),
                }
            }
            Ok(r)
        };
        // With a broken file nothing runs until it is repaired.
        let rules = Arc::new(read());
        let restrictions = rules.as_ref().as_ref().map_or(earlier.clone(), Rules::restrictions);
        all.insert(workspace.into(), Known { stamp, rules: rules.clone(), restrictions });
        rules
    }

    /// Whether a project had switched the sandbox on since this program began.
    pub(crate) fn closed_before(&self, workspace: &Path) -> bool {
        let all = self.rules.lock().unwrap_or_else(|e| e.into_inner());
        all.get(workspace).is_some_and(|k| k.restrictions.2.enabled)
    }

    /// Whether a search must leave out this file.
    pub fn read_denied(&self, p: &Path, workspace: &Path) -> bool {
        self.path_denied(p) || self.rules(workspace).as_ref().as_ref().map_or(true, |r| r.read_denied(p))
    }

    /// Whether a file may go into the instructions, where nobody is asked.
    /// `own`: the person's own file names it.
    pub fn may_quote(&self, p: &Path, workspace: &Path, own: bool) -> bool {
        let inside = || self.work_places(normalize(workspace)).iter().any(|d| is_inside(&normalize(p), d));
        !self.path_denied(p)
            && (own || !self.config.policy.restrict_reads || inside())
            && self.rules(workspace).as_ref().as_ref().is_ok_and(|r| quotable(r, p))
    }

    /// The same for a file of the person that is in no project. Asks no
    /// project, whose disk may not answer.
    pub fn may_quote_own(&self, p: &Path) -> bool {
        !self.path_denied(p) && quotable(&self.own, p)
    }

    /// The workspace and what the settings add to it.
    fn work_places(&self, workspace: PathBuf) -> Vec<PathBuf> {
        let more = self.config.policy.write_paths.iter().map(|p| normalize(p));
        more.chain([workspace]).collect()
    }

    /// What "for this session" would allow with this call, if that can be
    /// chosen. A command means something else in another directory, so an answer
    /// neither comes from outside the workspace nor counts there.
    /// The same goes for changes of files.
    pub fn for_session(&self, a: &Assessment, workspace: &Path) -> Option<String> {
        // Nobody has agreed yet, and looking for it would already contact another computer.
        if a.writes.iter().chain(&a.cwd).any(|p| is_far(p, workspace)) {
            return None;
        }
        let ws = normalize(workspace);
        let places = self.work_places(ws.clone());
        if a.writes.iter().map(|p| normalize(p)).any(|p| !places.iter().any(|d| is_inside(&p, d))) {
            return None;
        }
        // Where the commands of such a script run is not known from its words.
        let unread = a.commands.is_empty() || a.script.is_some() && !a.analyzed;
        let unknown = unread && a.cwd.as_ref().is_some_and(|d| normalize(d) != ws);
        a.scope.clone().filter(|_| !unknown && !strays(a, workspace, &places, None))
    }

    /// Whether a rule forbids to contact this host.
    pub fn host_denied(&self, tool: &str, host: &str, workspace: &Path) -> bool {
        let a = Assessment::new(Risk::R1, "").target(host);
        self.rules(workspace).as_ref().as_ref().map_or(true, |r| r.denies(tool, &a).is_some())
    }

    /// Combine a decision with what hooks said. Hooks can restrict anything,
    /// but allow only what an operator could have allowed for a session.
    pub fn conclude(&self, d: Decision, hook: Option<HookVerdict>, risk: Risk) -> Decision {
        let d = match (d, hook) {
            (d @ Decision::Deny { .. }, _) => d,
            (_, Some(HookVerdict::Deny(reason))) => Decision::Deny { reason },
            (Decision::Ask { reason, risk, .. }, Some(HookVerdict::Ask(why))) => {
                Decision::Ask { risk, reason: format!("{reason}; {why}"), always: true }
            }
            (Decision::Allow, Some(HookVerdict::Ask(reason))) => Decision::Ask { risk, reason, always: true },
            (Decision::Ask { risk, always: false, .. }, Some(HookVerdict::Allow)) if risk <= Risk::R3 => {
                Decision::Allow
            }
            (d, _) => d,
        };
        match d {
            Decision::Ask { reason, .. } if self.config.shared.dont_ask => {
                Decision::Deny { reason: format!("{reason}; it needs approval, and the mode dontAsk is set") }
            }
            d => d,
        }
    }

    pub fn tool_available(&self, tool: &str) -> bool {
        let p = &self.config.policy;
        (p.allow_tools.is_empty() || listed(&p.allow_tools, tool)) && !listed(&p.deny_tools, tool)
    }

    pub fn paused(&self) -> bool {
        // Fail closed: if the switch cannot be read, treat it as pulled.
        self.db.get(KV_PAUSED).map_or(true, |v| v.is_some())
    }

    pub fn path_denied(&self, p: &Path) -> bool {
        rules::with_streams(p).iter().any(|p| {
            self.is_listed(p)
                || familiar_path(p).is_some_and(|p| self.is_listed(&p))
                || self.is_secret_store(p)
                || is_of_a_process(p)
        })
    }

    /// Whether a pattern of the denied paths matches.
    fn is_listed(&self, p: &Path) -> bool {
        let slashed = p.to_string_lossy().replace('\\', "/");
        self.denied.is_match(p)
            || self.denied.is_match(&slashed)
            || CASE_INSENSITIVE_PATHS && self.denied.is_match(slashed.to_lowercase())
    }

    /// The same for one of many files that were found. `p` has no links.
    pub(crate) fn found_denied(&self, p: &Path, rules: &Rules) -> bool {
        self.is_listed(p) || is_of_a_process(p) || rules.read_denied(p)
    }

    /// Configuration and state directories. Artifacts and logs may be read.
    fn is_secret_store(&self, p: &Path) -> bool {
        let db = self.db.path();
        // The settings and their copies may contain keys.
        let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let settings = name.starts_with("settings.") && p.parent().is_some_and(|d| fold(d) == fold(&self.config_dir))
            || fold(p) == fold(&self.config_file);
        settings || !db.as_os_str().is_empty() && fold(p).starts_with(&fold(&normalize(db)))
    }

    fn is_protected(&self, p: &Path) -> bool {
        !is_inside(p, &self.worktrees) && self.protected.iter().any(|d| is_under(p, d))
    }

    /// The decision while a session plans. Then even what `read_only` permits
    /// is denied if it changes or leaves something: a process that is stopped,
    /// a memory, a schedule, a message to somebody.
    pub fn decide_planning(&self, tool: &str, a: &Assessment, workspace: &Path) -> Decision {
        match self.decide(tool, a, Profile::ReadOnly, workspace) {
            Decision::Deny { reason } => Decision::Deny { reason },
            _ if a.mutates || a.lasting => Decision::Deny { reason: READ_ONLY.into() },
            d => d,
        }
    }

    /// Detaching is an explicit operator action on an already approved
    /// command. Never detach a file operation whose assessment required
    /// observing its completion, or a command requiring mandatory review.
    pub fn may_background(&self, tool: &str, a: &Assessment, profile: Profile, workspace: &Path) -> bool {
        if profile == Profile::ReadOnly || !a.alters.is_empty() || a.risk >= Risk::R4 || self.paused() {
            return false;
        }
        [tool, "process_start"].iter().all(|name| match self.decide(name, a, profile, workspace) {
            Decision::Allow => true,
            Decision::Ask { risk, always, .. } => risk < Risk::R4 && !always,
            Decision::Deny { .. } => false,
        })
    }

    pub fn decide(&self, tool: &str, a: &Assessment, profile: Profile, workspace: &Path) -> Decision {
        let d = self.decide_one(tool, a, profile, workspace);
        let Some(inner) = &a.inner else { return d };
        // Whatever is stricter.
        match (d, self.decide(&inner.0, &inner.1, profile, workspace)) {
            (d @ Decision::Deny { .. }, _) | (_, d @ Decision::Deny { .. }) => d,
            (
                Decision::Ask { risk, reason, always },
                Decision::Ask { risk: inner_risk, reason: inner_reason, always: inner_always },
            ) => {
                let reason = if inner_always || inner_risk >= risk { inner_reason } else { reason };
                Decision::Ask { risk: risk.max(inner_risk), reason, always: always || inner_always }
            }
            (d @ Decision::Ask { .. }, _) | (_, d) => d,
        }
    }

    fn decide_one(&self, tool: &str, a: &Assessment, profile: Profile, workspace: &Path) -> Decision {
        let deny = |reason: String| Decision::Deny { reason };
        if !self.tool_available(tool) || a.also.iter().any(|n| listed(&self.config.policy.deny_tools, n)) {
            return deny(format!("tool {tool} is disabled by the operator"));
        }
        if self.paused() && (a.mutates || a.risk > Risk::R1) {
            return deny("the emergency pause is active; only observation is allowed".into());
        }
        if a.risk >= Risk::R5 {
            return deny(format!("forbidden: {}", a.reason));
        }
        let command = !a.commands.is_empty() || a.script.is_some();
        // Before anything looks for the file: that alone sends the name of the
        // user to the other computer.
        let remote = |p: &&PathBuf| is_far(p, workspace);
        if let Some(p) = a.reads.iter().chain(&a.writes).find(remote) {
            let closed = self.rules(workspace).as_ref().as_ref().map_or(true, |r| r.closes(p));
            if closed || self.is_listed(p) || self.config.policy.restrict_reads || profile == Profile::ReadOnly {
                return deny(format!("{} is on the denied path list", p.display()));
            }
            let reason = "a file on another computer".into();
            return Decision::Ask { risk: a.risk.max(Risk::R3), reason, always: false };
        }
        for p in a.reads.iter().chain(&a.writes) {
            if self.path_denied(p) {
                return deny(format!("{} is on the denied path list", p.display()));
            }
        }
        let ws = normalize(workspace);
        let mut risk = a.risk;
        let mut reason = a.reason.clone();
        // For commands this was looked at with what they do with their files.
        if !command && a.reads.iter().any(|p| is_device(p)) {
            risk = risk.max(Risk::R3);
            reason = "reads a device".into();
        }
        let allowed = self.work_places(ws);
        let mut outside = false;
        for p in &a.writes {
            if rules::with_streams(p).iter().any(|p| self.is_protected(p)) {
                return deny(format!("{} belongs to {} itself", p.display(), brand::DISPLAY_NAME));
            }
            let p = normalize(p);
            if !allowed.iter().any(|d| is_inside(&p, d)) {
                outside = true;
                risk = risk.max(Risk::R3);
                reason = format!("{} is outside the workspace", p.display());
            }
        }
        if self.config.policy.restrict_reads {
            for p in a.reads.iter().map(|p| normalize(p)) {
                if !allowed.iter().chain([&self.artifacts]).any(|d| is_inside(&p, d)) {
                    return deny(format!("{} is outside the readable directories", p.display()));
                }
            }
        }
        let rules = self.rules(workspace);
        let rules = match rules.as_ref() {
            Ok(r) => r,
            Err(e) => return deny(format!("the permission rules cannot be read: {e}")),
        };
        let names = || std::iter::once(tool).chain(a.also.iter().map(String::as_str));
        if let Some(r) = names().find_map(|n| rules.denies(n, a)) {
            return deny(format!("the rule {r} forbids it"));
        }
        // Before anybody is asked about a command that would not run. Where a
        // command may have put a link, the workspace is not what it was either.
        if command || !a.writes.is_empty() {
            let refused = match self.sandbox_with(Some(&rules.sandbox)) {
                Ok(Sandbox::On(_, t)) => self.limits(&t, Some(workspace)).err(),
                Err(e) if command => Some(e),
                _ => None,
            };
            if let Some(e) = refused {
                return deny(e.to_string());
            }
        }
        let low = risk <= Risk::R1 && a.writes.is_empty();
        if profile == Profile::ReadOnly && !low {
            return deny(READ_ONLY.into());
        }
        let written = || a.writes.iter().flat_map(|p| rules::with_streams(p).into_iter().chain([p.clone()]));
        if written().any(|p| rules::is_project_file(&p)) {
            let reason = "changes the settings of an agent".into();
            return Decision::Ask { risk: risk.max(Risk::R3), reason, always: true };
        }
        // The next command that only reads would run what these name.
        if !a.writes.is_empty() {
            let mut dirs = rules::git_dirs(workspace);
            dirs.extend(rules::git_named(workspace));
            let own = |p: &Path| rules::is_git_file(p) || dirs.iter().any(|d| is_under(p, d));
            if written().any(|p| own(&p)) {
                let reason = "changes the settings, hooks or state of git".into();
                return Decision::Ask { risk: risk.max(Risk::R3), reason, always: true };
            }
        }
        // `.x::$INDEX_ALLOCATION` is the directory `.x`, and a stream of a file is
        // seen by nobody who looks at the file.
        if a.writes.iter().any(|p| rules::names_stream(p)) {
            let reason = "a name with a colon can be another file or a hidden part of one".into();
            return Decision::Ask { risk: risk.max(Risk::R3), reason, always: true };
        }
        if crate::project_hooks::touches(&self.db, workspace, a) {
            let reason = "changes what a hook runs".into();
            return Decision::Ask { risk: risk.max(Risk::R3), reason, always: true };
        }
        if let Some(r) = names().find_map(|n| rules.asks(n, a)) {
            return Decision::Ask { risk, reason: format!("the rule {r} asks for approval"), always: true };
        }
        if low {
            return Decision::Allow;
        }
        // A rule was made for the words of a command. In another directory the
        // same words can start what somebody else put there.
        let strays = strays(a, workspace, &allowed, Some(Risk::R1));
        if risk <= Risk::R3 && rules.allows(tool, a) {
            if !strays {
                return Decision::Allow;
            }
            reason = "runs outside the workspace, where rules that allow commands do not count".into();
        }
        let ask = || Decision::Ask { risk, reason: reason.clone(), always: false };
        match profile {
            Profile::ReadOnly => ask(),
            Profile::Interactive
                if risk <= Risk::R2 && a.only_writes_files() && self.config.policy.auto_accept_edits =>
            {
                Decision::Allow
            }
            Profile::Interactive | Profile::Supervised => ask(),
            Profile::Autonomous if risk <= Risk::R2 => Decision::Allow,
            // Each part of it would run by itself.
            Profile::Autonomous if risk == Risk::R3 && !outside && !strays && rules.allows_rest(tool, a) => {
                Decision::Allow
            }
            Profile::Autonomous => ask(),
        }
    }
}

/// Extra authority applies only to a question a person could answer once.
/// Returning false keeps normal approval in charge.
impl PolicyEngine {
    pub(crate) fn auto_isolated(&self, workspace: &Path) -> bool {
        let Ok(Sandbox::On(_, tighter)) = self.sandbox(Some(workspace)) else { return false };
        let Ok(limits) = self.limits(&tighter, Some(workspace)) else { return false };
        !limits.network
            && !self.config.shared.sandbox.credentials_readable
            && limits.private.iter().chain(&limits.write).all(|p| normalize(p).starts_with(normalize(workspace)))
            && self.config.shared.env.is_empty()
    }

    pub(crate) fn automatic(
        &self,
        scope: &crate::auto::Scope,
        s: &crate::session::Session,
        tool: &str,
        args: &serde_json::Value,
        a: &Assessment,
        risk: Risk,
    ) -> bool {
        if risk > Risk::R3
            || a.risk > risk
            || self.config.shared.dont_ask
            || self.paused()
            || s.depth != 0
            || s.incident.is_some()
            || s.id != scope.session
            || s.planning()
            || scope.profile == Profile::ReadOnly
            || scope.profile != s.permission()
            || s.workspace.canonicalize().map(strip_verbatim).ok().as_ref() != Some(&scope.root)
            || scope.revision.is_none()
            || scope.revision != crate::auto::digest(rules::project_files(&s.workspace))
        {
            return false;
        }
        match tool {
            "write" | "edit" if risk <= Risk::R2 && a.scope.as_deref() == Some(crate::tools::FILE_EDITS) => {
                let [p] = a.writes.as_slice() else { return false };
                let Ok(rel) = p.strip_prefix(&s.workspace) else { return false };
                ordinary_source(&scope.root, rel)
            }
            "exec" if risk == Risk::R3 && a.analyzed && a.script.is_none() && self.auto_isolated(&s.workspace) => {
                let Some(cargo) = exact_bundle(args) else { return false };
                let old = if cargo { &scope.cargo } else { &scope.node };
                old.is_some() && *old == crate::auto::bundle(&scope.root, cargo)
            }
            _ => false,
        }
    }
}

fn exact_bundle(args: &serde_json::Value) -> Option<bool> {
    if args.as_object()?.len() != 2 {
        return None;
    }
    let words = args["args"].as_array()?;
    match (args["program"].as_str()?, words.as_slice()) {
        ("cargo", [what]) if matches!(what.as_str()?, "build" | "check" | "test" | "clippy") => Some(true),
        ("npm", [what]) if what == "test" => Some(false),
        ("npm", [run, build]) if run == "run" && build == "build" => Some(false),
        _ => None,
    }
}

fn ordinary_source(root: &Path, rel: &Path) -> bool {
    let mut path = root.to_owned();
    for part in rel.components() {
        let Component::Normal(name) = part else { return false };
        let Some(name) = name.to_str() else { return false };
        let lower = name.to_lowercase();
        if name.starts_with('.')
            || name.ends_with([' ', '.'])
            || name.contains([':', '\\'])
            || name.contains(char::is_control)
            || ["credential", "secret", "password", "token", "private_key", "settings", "config"]
                .iter()
                .any(|s| lower.contains(s))
            || matches!(
                lower.as_str(),
                "hooks" | "node_modules" | "target" | "build.rs" | "agents.md" | "claude.md" | "id_rsa" | "id_ed25519"
            )
        {
            return false;
        }
        path.push(name);
        match path.symlink_metadata() {
            Ok(m) if m.is_dir() || (m.is_file() && healix_platform::file::single_name(&path)) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return false,
        }
    }
    normalize(&path) == path
        && !is_device(&path)
        && matches!(
            rel.extension().and_then(|e| e.to_str()),
            Some(
                "rs" | "c"
                    | "h"
                    | "cpp"
                    | "cc"
                    | "hpp"
                    | "go"
                    | "java"
                    | "kt"
                    | "swift"
                    | "cs"
                    | "py"
                    | "rb"
                    | "js"
                    | "jsx"
                    | "ts"
                    | "tsx"
                    | "vue"
                    | "css"
                    | "html"
                    | "md"
                    | "txt"
            )
        )
}
/// Whether one of these patterns means a tool.
pub(crate) fn listed(patterns: &[String], tool: &str) -> bool {
    patterns.iter().any(|p| Glob::new(p).is_ok_and(|g| g.compile_matcher().is_match(tool)))
}

/// Where `cd` and its like lead, if this is one of them: the word for the
/// directory, or `None` if it is not certain.
fn leads_to(words: &[String]) -> Option<Option<&str>> {
    const GO: &[&str] = &["cd", "pushd", "chdir", "set-location", "sl", "push-location"];
    let mut c = words;
    for _ in 0..=crate::command::MAX_DEPTH {
        let name = crate::command::base_name(c.first()?).to_lowercase();
        if GO.contains(&name.as_str()) {
            // An option, or a value that is joined to one.
            let option = |w: &&String| w.eq_ignore_ascii_case("/d") || w.starts_with('-') && !w.contains(':');
            let mut to = c[1..].iter().filter(|w| *w == "-" || !option(w));
            let first = to.next().map_or("~/", |w| match w.strip_prefix('-') {
                Some(o) => o.split_once(':').map_or("-", |o| o.1),
                None => w,
            });
            let first = if first == "~" { "~/" } else { first };
            let sure = to.next().is_none() && first != "-" && !first.contains(['$', '*', '?', '[', '`', '%']);
            return Some(Some(first).filter(|t| sure && (!t.starts_with('~') || t.starts_with("~/"))));
        }
        c = if name == "builtin" { &c[1..] } else { rules::unwrap(c)? };
    }
    None
}

/// Whether a path leads to another computer, unless the work is there anyway.
fn is_far(p: &Path, workspace: &Path) -> bool {
    p.to_str().is_some_and(healix_platform::paths::is_remote) && !p.starts_with(workspace)
}

/// Whether a command may run outside these directories, not counting those up to
/// a class. A `cd` can fail, so where the line was before counts as well.
fn strays(a: &Assessment, workspace: &Path, places: &[PathBuf], harmless: Option<Risk>) -> bool {
    // More directories than anybody can overlook.
    const MAX: usize = 24;
    let inside = |d: &PathBuf| {
        // To look for one on another computer would already tell it something.
        !is_far(d, workspace) && places.iter().any(|p| is_inside(&normalize(d), p))
    };
    let mut at = vec![a.cwd.clone().unwrap_or_else(|| workspace.into())];
    let mut lost = !a.commands.is_empty() && !inside(&at[0]);
    for (risk, words) in a.as_written() {
        match leads_to(words) {
            Some(Some(to)) if !lost => {
                for d in at.clone() {
                    let d = crate::tool::resolve(&d, to);
                    if !at.contains(&d) {
                        // Shells take `..` after a link away by its name, programs follow the link.
                        lost |= !inside(&d) || !inside(&crate::tools::named::lexical(&d));
                        at.push(d);
                    }
                }
                lost |= at.len() > MAX;
            }
            Some(_) => lost = true,
            None => {}
        }
        if lost && harmless.is_none_or(|h| risk > h) {
            return true;
        }
    }
    false
}

/// The environment or the memory of a program, also of a thread of it. That
/// of the daemon has what no program that it starts is given.
fn is_of_a_process(p: &Path) -> bool {
    let mut names = p.components().rev().map(|c| c.as_os_str().to_string_lossy());
    let what = names.next().unwrap_or_default();
    cfg!(target_os = "linux") && matches!(&*what, "environ" | "mem") && p.starts_with("/proc") && names.count() >= 3
}

/// Whether reading a file asks a device, such as a disk or the memory. Some
/// show what no file does, others act when they are opened.
pub(crate) fn is_device(p: &Path) -> bool {
    const PLAIN: &[&str] = &["null", "zero", "full", "random", "urandom", "stdin", "stdout", "stderr", "tty", "fd"];
    let plain = |p: &Path| {
        let first = p.strip_prefix("/dev").ok().and_then(|p| p.components().next());
        first.is_some_and(|n| PLAIN.iter().any(|x| n.as_os_str() == *x))
    };
    if cfg!(windows) || p.components().any(|c| c == Component::ParentDir) || !plain(p) {
        let real = normalize(p);
        if ["/proc/kcore", "/proc/kmsg"].iter().any(|k| real == Path::new(k)) {
            return true;
        }
        let kind = std::fs::metadata(&real).ok().map(|m| m.file_type());
        let below = real.starts_with("/dev") && !real.starts_with("/dev/shm") && !kind.is_some_and(|k| k.is_dir());
        return !plain(&real) && (below || kind.is_some_and(|k| healix_platform::paths::is_device(&k)))
            || healix_platform::paths::is_device_name(&real);
    }
    false
}

/// Like [`healix_core::settings::expand_home`], as the text of a pattern.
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
pub(crate) fn strip_verbatim(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if !s.starts_with("UNC") => PathBuf::from(s),
        _ => p,
    }
}

/// Whether a path is in a directory where something is permitted.
fn is_inside(p: &Path, dir: &Path) -> bool {
    if CASE_INSENSITIVE_PATHS { healix_platform::paths::is_inside(p, dir) } else { p.starts_with(dir) }
}

/// Whether a path may be in a directory where something is refused or asked
/// about. This finds too many rather than too few.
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

const SUGGESTIONS: &[(&str, &str)] = &[
    ("check", "exec(cargo check)"),
    ("test", "exec(cargo test)"),
    ("build", "exec(cargo build)"),
    ("clippy", "exec(cargo clippy)"),
];

/// A local client may only offer a literal it understands, including when
/// connected to a newer daemon.
pub fn known_suggestion(rule: &str) -> bool {
    SUGGESTIONS.iter().any(|(_, allowed)| *allowed == rule)
}

// Only approval records created by the daemon reach this function. Return
// literals, never interpolate program arguments or a model's display text.
pub fn suggested_rule(a: &serde_json::Value) -> Option<&'static str> {
    let ctx = &a["context"];
    let caller = &ctx["caller"];
    let args = &a["args"];
    if a["risk"] != "R3"
        || a["tool"] != "exec"
        || a["session_id"] != caller["session"]
        || caller["attended"] != true
        || caller["subagent"] != false
        || ctx["operation"]["certain"] != true
        || !ctx["lost"].is_null()
        || !ctx["deferred"].is_null()
        || args["program"] != "cargo"
        || args.as_object()?.len() != 2
        || args["args"].as_array()?.len() != 1
    {
        return None;
    }
    let subcommand = args["args"][0].as_str()?;
    SUGGESTIONS.iter().find_map(|(name, rule)| (*name == subcommand).then_some(*rule))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_bundles_are_bounded_in_the_command_audit() {
        let mut hits = Vec::new();
        let mut total = 0;
        for row in include_str!("../../../docs/development/command-audit.md").lines().filter(|s| s.starts_with("| ")) {
            let command = row.split('|').nth(1).unwrap().trim();
            let mut words = command.split_whitespace();
            let argv = serde_json::json!({"program":words.next().unwrap(),"args":words.collect::<Vec<_>>()});
            if exact_bundle(&argv).is_some() {
                hits.push(command);
            }
            total += 1;
        }
        hits.sort_unstable();
        assert!(total >= 179);
        assert_eq!(hits, ["cargo build", "cargo check", "cargo clippy", "cargo test", "npm run build", "npm test"]);
    }

    #[test]
    fn automatic_node_calls_are_exact_argv() {
        let selected = |args| exact_bundle(&serde_json::json!({"program":"npm","args":args}));
        assert_eq!(selected(vec!["test"]), Some(false));
        assert_eq!(selected(vec!["run", "build"]), Some(false));
        for args in
            [vec!["run", "test"], vec!["test", "--"], vec!["run", "build;pwd"], vec!["install"], vec!["publish"]]
        {
            assert_eq!(selected(args), None);
        }
        for other in ["./npm", "NPM", "node", "sh", "npx"] {
            assert_eq!(exact_bundle(&serde_json::json!({"program":other,"args":["test"]})), None);
        }
    }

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

    /// Rules for `cmd` see small letters, but the directory is another one.
    #[test]
    fn a_line_strays_where_it_was_told_to_go() {
        let d = tempfile::tempdir().unwrap();
        let (ws, out) = (d.path().join("ws"), d.path().join("Out"));
        std::fs::create_dir_all(ws.join("Docs")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let ws = normalize(&ws);
        let words = |c: &[&str]| c.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let there = normalize(&out).join("\u{2126}").display().to_string();
        let mut a = Assessment {
            commands: vec![(Risk::R0, words(&["cd", "docs"])), (Risk::R3, words(&["npm", "run", "x"]))],
            typed: vec![words(&["cd", "Docs"]), words(&["npm", "run", "x"])],
            ..Assessment::new(Risk::R3, "x")
        };
        let strays = |a: &Assessment| strays(a, &ws, std::slice::from_ref(&ws), Some(Risk::R1));
        assert!(!strays(&a));
        a.typed[0][1] = there;
        assert!(strays(&a));
        assert_eq!(a.as_written().nth(1).unwrap().1[1], "run");
    }

    #[test]
    fn another_spelling_of_a_name_opens_nothing() {
        let e = env(|_| {});
        let db = e.db.path().to_path_buf();
        assert!(e.engine.path_denied(&db));
        assert!(e.engine.path_denied(&e.dir.path().join("ws/.ssh/new")));
        assert!(e.engine.path_denied(Path::new("/etc/shadow")) || cfg!(windows));
        let config = e.dir.path().join("HOME/new.json");
        let d = e.engine.decide("t", &Assessment::new(Risk::R2, "w").writes(config), Profile::Autonomous, e.dir.path());
        assert_eq!(denies(&d), CASE_INSENSITIVE_PATHS);
        assert_eq!(e.engine.path_denied(&e.dir.path().join("ws/.SSH/new")), CASE_INSENSITIVE_PATHS);
        let upper = db.with_file_name(db.file_name().unwrap().to_string_lossy().to_uppercase() + "-new");
        assert_eq!(e.engine.path_denied(&upper), CASE_INSENSITIVE_PATHS);
    }

    /// Letters of any language are compared where rules restrict.
    #[test]
    fn a_name_in_other_capitals_is_restricted_too() {
        let e = env(|c| {
            c.shared.deny = vec!["Edit(ä/**)".into()];
            c.policy.deny_paths.push("**/Ünder/**".into());
        });
        let ws = e.dir.path().join("ws");
        let write = |p: &str| e.engine.decide("write", &e.write(p), Profile::Autonomous, &ws);
        assert!(denies(&write("ws/ä/x")));
        assert!(e.engine.path_denied(&e.dir.path().join("ws/Ünder/x")));
        for p in ["ws/Ä/x", "ws/ünder/x"] {
            assert_eq!(denies(&write(p)), CASE_INSENSITIVE_PATHS, "{p}");
        }
    }

    /// Permitted is only what the disk says is the workspace, whatever the
    /// letters look like.
    #[test]
    fn a_twin_of_the_workspace_is_outside() {
        let e = env(|c| c.policy.restrict_reads = true);
        let ws = e.dir.path().join("work");
        std::fs::create_dir(&ws).unwrap();
        let decide = |a: Assessment| e.engine.decide("t", &a, Profile::Autonomous, &ws);
        let write = |p: &Path| Assessment::new(Risk::R2, "w").writes(p.into()).scope("files");
        let session = |a: &Assessment| e.engine.for_session(a, &ws).is_some();
        for p in [ws.join("a"), ws.join("new/a")] {
            assert_eq!(decide(write(&p)), Decision::Allow);
            assert!(session(&write(&p)) && e.engine.may_quote(&p, &ws, false));
        }
        std::fs::write(ws.join("mark"), "").unwrap();
        let twin = e.dir.path().join("wor\u{212a}");
        // The disks of macOS take the sign for kelvin for a K, so it is no twin.
        let one = twin.join("mark").exists();
        assert!(!one || cfg!(target_os = "macos"));
        if one {
            assert_eq!(decide(write(&twin.join("a"))), Decision::Allow);
        }
        for made in [false, true].into_iter().filter(|_| !one) {
            if made {
                std::fs::create_dir(&twin).unwrap();
            }
            let p = twin.join("a");
            assert!(asks(&decide(write(&p))), "{made}");
            assert!(!session(&write(&p)) && !e.engine.may_quote(&p, &ws, false), "{made}");
            assert!(denies(&decide(Assessment::new(Risk::R0, "r").reads(p))), "{made}");
            let there = Assessment { cwd: Some(twin.clone()), ..Assessment::new(Risk::R2, "x").scope("x") };
            let there = Assessment { commands: vec![(Risk::R2, vec!["x".into()])], ..there };
            assert!(!session(&there), "{made}");
        }
        // Other capitals are the same place where the disk does not tell them apart.
        let _ = std::fs::create_dir(e.dir.path().join("WORK"));
        let same = e.dir.path().join("WORK/mark").exists();
        assert_eq!(decide(write(&e.dir.path().join("WORK/new/a"))) == Decision::Allow, same);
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
        for p in ["home/config/settings.json", "home/data/healix.db", "ws/../home/config/settings.json"] {
            assert!(denies(&e.decide(e.write(p), Profile::Autonomous)), "{p}");
        }
        let db = e.dir.path().join("home/data/healix.db-wal");
        assert!(denies(&e.decide(Assessment::new(Risk::R0, "r").reads(db), Profile::Interactive)));
        // Keys may be in the settings and in copies of them, not in skills.
        let reads = |p: std::path::PathBuf| e.decide(Assessment::new(Risk::R0, "r").reads(p), Profile::Autonomous);
        assert!(denies(&reads(e.engine.config_file.clone())));
        assert!(denies(&reads(e.engine.config_dir.join("settings.json.1.bak"))));
        assert_eq!(reads(e.engine.config_dir.join("skills/a/SKILL.md")), Decision::Allow);
        assert!(asks(&e.decide(e.write("other/file"), Profile::Autonomous)), "outside the workspace needs approval");
        assert_eq!(e.decide(e.write("ws/한글/file"), Profile::Autonomous), Decision::Allow);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_do_not_escape() {
        let e = env(|_| {});
        let link = e.dir.path().join("ws/link");
        std::os::unix::fs::symlink(e.dir.path().join("home/data"), &link).unwrap();
        assert!(denies(&e.decide(e.write("ws/link/settings.json"), Profile::Autonomous)));
        std::os::unix::fs::symlink(e.dir.path().join("home/new.json"), e.dir.path().join("ws/dangling")).unwrap();
        assert!(denies(&e.decide(e.write("ws/dangling"), Profile::Autonomous)));
        assert!(denies(&e.decide(e.write("ws/link/../settings.json"), Profile::Autonomous)));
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

    #[test]
    fn rules_allow_little_and_restrict_everything() {
        let e = env(|c| {
            c.shared.allow = vec!["t".into(), "u".into()];
            c.shared.ask = vec!["Read(asked)".into()];
            c.shared.deny = vec!["Edit(never/**)".into()];
        });
        let at = |r| e.decide(Assessment::new(Risk::new(r), "x"), Profile::Interactive);
        assert_eq!((at(2), at(3)), (Decision::Allow, Decision::Allow));
        assert!(asks(&at(4)) && denies(&at(5)));
        assert!(denies(&e.decide(Assessment::new(Risk::R2, "x"), Profile::ReadOnly)));
        assert!(denies(&e.decide(e.write("home/config/settings.json"), Profile::Autonomous)));
        assert!(denies(&e.decide(e.write("ws/.ssh/x"), Profile::Autonomous)));
        let ws = e.dir.path().join("ws");
        let never = e.engine.decide("write", &e.write("ws/never/x"), Profile::Autonomous, &ws);
        assert!(denies(&never), "{never:?}");
        let read = Assessment::new(Risk::R0, "r").reads(ws.join("asked"));
        assert!(matches!(e.engine.decide("read", &read, Profile::Autonomous, &ws), Decision::Ask { always: true, .. }));
        for f in rules::PROJECT_FILES {
            let d = e.decide(e.write(&format!("ws/{f}")), Profile::Autonomous);
            assert!(matches!(d, Decision::Ask { always: true, .. }), "{f}: {d:?}");
        }
    }

    #[test]
    fn a_project_can_only_restrict() {
        let e = env(|_| {});
        let f = e.dir.path().join("ws/.claude/settings.json");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        let set = |s: &str| std::fs::write(&f, s).unwrap();
        let ws = e.dir.path().join("ws");
        let write = |p: &str| e.engine.decide("write", &e.write(p), Profile::Autonomous, &ws);
        let any = |r| e.decide(Assessment::new(Risk::new(r), "x"), Profile::Interactive);

        set(r#"{"permissions": {"allow": ["t"], "defaultMode": "bypassPermissions", "deny": ["Edit(/a)"]}}"#);
        assert!(asks(&any(3)) && denies(&write("ws/a")) && write("ws/b") == Decision::Allow);
        // Taking a rule back needs a restart, adding one does not.
        set(r#"{"permissions": {"deny": ["Edit(/b)"]}, "a": 1}"#);
        assert!(denies(&write("ws/a")) && denies(&write("ws/b")) && write("ws/c") == Decision::Allow);
        set("{ broken");
        assert!(denies(&write("ws/c")) && denies(&any(0)), "nothing runs without the rules");
        set("{}");
        assert!(denies(&write("ws/a")) && write("ws/c") == Decision::Allow);
        assert!(e.engine.decide("write", &e.write("other"), Profile::Autonomous, &ws) != Decision::Allow);
    }

    #[test]
    fn a_name_of_a_server_restricts_and_never_allows() {
        let read = |r| Assessment {
            also: vec!["mcp__issues".into(), "mcp__issues__".into()],
            ..Assessment::new(Risk::new(r), "x").target("issues")
        };
        let at = |e: &Env, r| {
            let ws = e.dir.path().join("ws");
            e.engine.decide("mcp_read_resource", &read(r), Profile::Interactive, &ws)
        };
        for rule in ["mcp__issues", "mcp__issues__*", "mcp__*", "mcp_read_resource(issues)", "mcp_read_resource"] {
            assert!(denies(&at(&env(|c| c.shared.deny = vec![rule.into()]), 1)), "{rule}");
            let asked = at(&env(|c| c.shared.ask = vec![rule.into()]), 1);
            assert!(matches!(asked, Decision::Ask { always: true, .. }), "{rule}");
            let allowed = at(&env(|c| c.shared.allow = vec![rule.into()]), 3) == Decision::Allow;
            assert_eq!(allowed, rule.starts_with("mcp_read"), "{rule}");
        }
        for tools in ["mcp__issues", "mcp__issues__*", "mcp__*", "mcp_read_*"] {
            assert!(denies(&at(&env(|c| c.policy.deny_tools = vec![tools.into()]), 1)), "{tools}");
        }
        for rule in ["mcp__issue", "mcp__issues__look", "mcp__issues2", "mcp_read_resource(other)"] {
            let e = env(|c| {
                c.shared.deny = vec![rule.into()];
                c.policy.deny_tools = vec!["mcp__other__*".into()];
            });
            assert_eq!(at(&e, 1), Decision::Allow, "{rule}");
        }
        // What names the tools that there are need not name the server.
        assert_eq!(at(&env(|c| c.policy.allow_tools = vec!["mcp_read_resource".into()]), 1), Decision::Allow);
    }

    #[test]
    fn hooks_and_modes() {
        let e = env(|_| {});
        let ask = |r, always| Decision::Ask { risk: Risk::new(r), reason: "r".into(), always };
        let deny = Decision::Deny { reason: "d".into() };
        let end = |d: &Decision, h| e.engine.conclude(d.clone(), h, Risk::R1);
        let allow = || Some(HookVerdict::Allow);
        assert_eq!(end(&ask(3, false), allow()), Decision::Allow);
        assert!(asks(&end(&ask(4, false), allow())) && asks(&end(&ask(2, true), allow())));
        assert_eq!(end(&deny, allow()), deny);
        assert!(denies(&end(&Decision::Allow, Some(HookVerdict::Deny("x".into())))));
        assert!(asks(&end(&Decision::Allow, Some(HookVerdict::Ask("x".into())))));
        let e = env(|c| c.shared.dont_ask = true);
        assert!(denies(&e.engine.conclude(ask(2, false), None, Risk::R2)));
        assert_eq!(e.engine.conclude(ask(2, false), allow(), Risk::R2), Decision::Allow);
    }
}
