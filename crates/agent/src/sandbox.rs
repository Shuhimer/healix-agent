//! Which commands run in the sandbox, and what they may do there. How it is
//! done is a matter of [`healix_platform::sandbox`].
//!
//! It comes after the policy and decides nothing: no question is left out and
//! nothing is allowed because of it.
use crate::policy::PolicyEngine;
use crate::runtime::Runtime;
use healix_core::i18n::Said;
use healix_core::sandbox::{Tighter, credential_places};
use healix_platform::ExecSpec;
use healix_platform::sandbox::{Limits, Support, links, real, support};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Whether commands run in the sandbox. That they are refused, because it is
/// wanted and not there, is an error.
#[derive(Debug, Clone)]
pub enum Sandbox {
    Off,
    On(Support, Tighter),
    /// The person prefers no sandbox to no commands. With the reason.
    Without(Said),
}

/// Places that commands in the sandbox could ever write, in the database. There
/// they may have left links, also before this program was started again.
const KV_PLACES: &str = "sandbox_places";

/// What belongs to a command that the agent has left for later, such as that of
/// a monitor. It has no workspace that somebody chose for it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Origin {
    /// The workspaces of the sessions that made it. Their projects may have
    /// asked for the sandbox and closed something.
    pub workspaces: Vec<PathBuf>,
    /// Whether there was a sandbox. The project may be gone, or changed by a
    /// command since.
    pub sandbox: bool,
}

/// A name for the temporary directory of what belongs to no session.
const NO_SESSION: &str = "no-session";

impl PolicyEngine {
    fn support(&self) -> Result<Support, Said> {
        self.sandbox_support.get().map_or_else(support, |f| f())
    }

    /// `project`: what the files of the project add.
    pub(crate) fn sandbox_with(&self, project: Option<&Tighter>) -> Result<Sandbox, Said> {
        let own = &self.config.shared.sandbox;
        let mut all = own.tighter.clone();
        project.into_iter().for_each(|p| all.add(p));
        if !all.enabled {
            return Ok(Sandbox::Off);
        }
        if !all.unusable.is_empty() {
            return Err(Said::new("e.sandbox_rules_unreadable").with("why", all.unusable.join("; ")));
        }
        match self.support() {
            Ok(s) => Ok(Sandbox::On(s, all)),
            Err(why) if own.optional => Ok(Sandbox::Without(why)),
            Err(why) => Err(Said::new("e.sandbox_wanted_but_missing").with("why", why)),
        }
    }

    /// For commands in this workspace, or for those that belong to none.
    pub fn sandbox(&self, workspace: Option<&Path>) -> Result<Sandbox, Said> {
        let Some(w) = workspace else { return self.sandbox_with(None) };
        match self.rules(w).as_ref() {
            Ok(r) => self.sandbox_with(Some(&r.sandbox)),
            Err(e) => Err(Said::new("e.sandbox_rules_unreadable").with("why", e)),
        }
    }

    /// The same for what was left for later.
    pub fn sandbox_of(&self, origin: &Origin) -> Result<Sandbox, Said> {
        let mut all = Tighter { enabled: origin.sandbox, ..Default::default() };
        for w in &origin.workspaces {
            match self.rules(w).as_ref() {
                Ok(r) => all.add(&r.sandbox),
                Err(e) => return Err(Said::new("e.sandbox_rules_unreadable").with("why", e)),
            }
        }
        self.sandbox_with(Some(&all))
    }

    /// Where commands could write until now.
    fn places(&self) -> Result<Vec<PathBuf>, Said> {
        let bad = |e: anyhow::Error| Said::new("e.sandbox_does_not_hold").with("why", e);
        let known = self.db.get(KV_PLACES).map_err(bad)?;
        known.map_or(Ok(vec![]), |k| serde_json::from_str(&k)).map_err(|e| bad(e.into()))
    }

    /// Remember that commands will be able to write there.
    fn remember(&self, l: &Limits) -> Result<(), Said> {
        let known = self.places()?;
        if l.write.iter().all(|p| known.contains(p)) {
            return Ok(());
        }
        let add = |c: &healix_storage::rusqlite::Connection| {
            // Another process may have added some meanwhile.
            let now = c.query_row("SELECT value FROM kv WHERE key=?1", [KV_PLACES], |r| r.get::<_, String>(0));
            let mut all: Vec<PathBuf> = match now {
                Ok(v) => serde_json::from_str(&v)?,
                Err(healix_storage::rusqlite::Error::QueryReturnedNoRows) => vec![],
                Err(e) => return Err(e.into()),
            };
            all.extend(l.write.iter().filter(|p| !known.contains(p)).cloned());
            all.sort();
            all.dedup();
            c.execute(
                "INSERT INTO kv VALUES(?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=?2, updated_at=?3",
                [KV_PLACES, &serde_json::to_string(&all)?, &healix_core::now()],
            )?;
            Ok(())
        };
        self.db.tx(add).map_err(|e| Said::new("e.sandbox_does_not_hold").with("why", e))
    }

    /// Where something that shall be written really is. A link on the way that a
    /// command could have made is refused: it would open whatever it leads to.
    /// Whoever means that place can name it without the link.
    fn settled(&self, name: &Path, places: &[PathBuf]) -> Result<PathBuf, Said> {
        let (links, end) = links(name);
        match links.iter().find(|l| places.iter().any(|p| l.starts_with(p))) {
            None => Ok(end),
            Some(l) => Err(Said::new("e.sandbox_link")
                .with("path", name.display())
                .with("link", l.display())
                .with("to", end.display())),
        }
    }

    pub(crate) fn limits(&self, t: &Tighter, workspace: Option<&Path>) -> Result<Limits, Said> {
        let p = &self.paths;
        let own = [&p.config_dir, &p.data_dir, &p.cache_dir, &p.log_dir, &p.runtime_dir].map(Clone::clone);
        let mut l = Limits {
            own: own.into_iter().chain([p.config_file()]).chain(self.config.secret_files()).collect(),
            read: vec![p.user_skills()],
            no_read: t.deny_read.clone(),
            no_write: t.deny_write.clone(),
            network: self.config.execution.sandbox_network,
            ..Default::default()
        };
        if !self.db.path().as_os_str().is_empty() {
            l.own.push(self.db.path().into());
        }
        l.own.retain(|p| p.is_absolute());
        if !self.config.shared.sandbox.credentials_readable {
            l.no_read.extend(credential_places());
        }
        l.no_write.extend(std::env::current_exe());
        l.no_write.extend(healix_platform::service::system_files());
        if let Some(w) = workspace {
            let more = || self.config.policy.write_paths.iter().chain(&self.config.shared.sandbox.allow_write);
            let trees = real(&p.worktrees());
            let mut places = self.places()?;
            places.extend(more().map(|p| real(p)).chain([trees.clone()]));
            // Commands cannot reach the name of this program's own directory.
            let inner = w.strip_prefix(p.worktrees()).map(|r| trees.join(r));
            let w = self.settled(inner.as_deref().unwrap_or(w), &places)?;
            // Of the worktrees only that of the session.
            match w.strip_prefix(&trees).ok().and_then(|r| r.components().next()) {
                Some(n) => l.private.push(trees.join(n)),
                None => l.write.push(w.clone()),
            }
            for m in more() {
                l.write.push(self.settled(m, &places)?);
            }
            if let Some((common, this)) = linked(&w) {
                // Without the settings and hooks that all its worktrees share.
                // A session in the main repository can replace these; as links
                // they open nothing.
                l.write.extend(["objects", "refs", "logs", "reftable"].map(|d| common.join(d)));
                l.write.push(this);
            }
        }
        Ok(l)
    }

    /// Whether and how commands in a directory are limited, for people.
    pub fn sandbox_status(&self, workspace: Option<&Path>) -> Value {
        // The key and values too, from which a client can say it in its language.
        let tell = |state: &str, w: Said| {
            let args: serde_json::Map<_, _> = w.args.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
            json!({"state": state, "why": {"text": w.to_string(), "key": w.key, "args": args}})
        };
        match self.sandbox(workspace) {
            Err(why) => tell("refused", self.support().err().unwrap_or(why)),
            Ok(Sandbox::Off) => json!({"state": "off"}),
            Ok(Sandbox::Without(why)) => tell("without", why),
            Ok(Sandbox::On(s, t)) => {
                let l = match self.limits(&t, workspace) {
                    Ok(l) => l,
                    Err(why) => return tell("refused", why),
                };
                json!({"state": "on", "means": s.means, "network": l.network, "signals": s.signals,
                    "devices": s.devices, "write": l.write.iter().chain(&l.private).filter(|p| p.exists()).collect::<Vec<_>>(),
                    "closed": l.closed()})
            }
        }
    }
}

/// The repository of a linked worktree: the directory it shares with others
/// and its own part of that. The file `.git`, which says where it is, belongs
/// to the workspace, so any command could name any directory in it. Only that
/// the other side names this workspace as well shows that git made the link.
fn linked(workspace: &Path) -> Option<(PathBuf, PathBuf)> {
    let file = workspace.join(".git");
    let text = |p: &Path| std::fs::read_to_string(p).ok().filter(|_| p.is_file());
    let this = workspace.join(text(&file)?.strip_prefix("gitdir:")?.trim()).canonicalize().ok()?;
    let back = this.join(text(&this.join("gitdir"))?.trim()).canonicalize().ok()?;
    let trees = this.parent().filter(|p| p.file_name().is_some_and(|n| n == "worktrees"))?;
    (back == file.canonicalize().ok()?).then(|| Some((trees.parent()?.to_path_buf(), this.clone())))?
}

/// The directory of git that belongs to a place, or nothing if there is none.
/// The first one upwards counts, as for git. A command could have made it, so it
/// must be where it seems to be.
fn repository(at: &Path) -> Result<Option<PathBuf>, Said> {
    for d in at.ancestors() {
        let git = d.join(".git");
        let bad = |why: String| Said::new("e.sandbox_repository").with("path", git.display()).with("why", why);
        match std::fs::symlink_metadata(&git) {
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
            Err(e) => return Err(bad(e.to_string())),
            Ok(m) if m.is_dir() => return Ok(Some(git)),
            Ok(m) if m.is_file() => {
                let common = linked(d).map(|(common, _)| common);
                return common.map(Some).ok_or_else(|| bad("it names a repository that does not name it".into()));
            }
            Ok(_) => return Err(bad("it is a link".into())),
        }
    }
    Ok(None)
}

impl Runtime {
    /// Put a command of a session into the sandbox, if there shall be one.
    pub fn confine(&self, spec: ExecSpec, workspace: &Path, session: &str) -> Result<ExecSpec, Said> {
        self.confine_in(spec, self.policy.sandbox(Some(workspace))?, Some(workspace), session)
    }

    /// The same for a command that the agent has left for later.
    pub fn confine_later(&self, spec: ExecSpec, origin: &Origin) -> Result<ExecSpec, Said> {
        self.confine_in(spec, self.policy.sandbox_of(origin)?, None, NO_SESSION)
    }

    fn confine_in(&self, mut spec: ExecSpec, s: Sandbox, at: Option<&Path>, id: &str) -> Result<ExecSpec, Said> {
        let Sandbox::On(_, t) = s else { return Ok(spec) };
        let mut l = self.policy.limits(&t, at)?;
        self.policy.remember(&l)?;
        let tmp = self
            .temporary(id)
            .map_err(|e| Said::new("e.sandbox_does_not_hold").with("why", format!("temporary directory: {e}")))?;
        spec.env.splice(0..0, ["TMPDIR", "TMP", "TEMP"].map(|v| (v.to_string(), tmp.to_string_lossy().into_owned())));
        spec.scrub.extend(t.hide_env);
        l.private.push(real(&tmp));
        spec.sandbox = Some(l);
        Ok(spec)
    }

    /// A program that is started for this program itself in a place where the
    /// agent works, and which files there could have do something else: git
    /// runs what its settings name. It runs without limits only where commands
    /// do too, and not at all where they are refused.
    /// With `new` it makes this worktree and changes the repository for it.
    pub fn confine_own(&self, mut spec: ExecSpec, workspace: &Path, new: Option<&Path>) -> Result<ExecSpec, Said> {
        let Sandbox::On(_, t) = self.policy.sandbox(Some(workspace))? else { return Ok(spec) };
        let mut l = self.policy.limits(&t, Some(workspace))?;
        (l.write, l.private) = (vec![], new.into_iter().map(real).collect());
        let at = real(workspace);
        if at.starts_with(real(&self.paths.worktrees())) {
            l.read.push(at.clone());
        }
        if new.is_some() {
            l.write.extend(repository(&at)?);
            self.policy.remember(&l)?;
        }
        spec.sandbox = Some(l);
        Ok(spec)
    }

    /// A directory for temporary files that others cannot look into.
    fn temporary(&self, id: &str) -> std::io::Result<PathBuf> {
        let all = self.paths.cache_dir.join("tmp");
        let dir = all.join(id);
        if !dir.is_dir() {
            self.sweep(&all);
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b.create(&dir)?;
        }
        Ok(dir)
    }

    /// Remove what sessions have left that no longer exist.
    fn sweep(&self, all: &Path) {
        for d in std::fs::read_dir(all).into_iter().flatten().flatten() {
            let name = d.file_name().to_string_lossy().into_owned();
            let gone = || self.db.count("SELECT count(*) FROM sessions WHERE id=?1", [&name]).is_ok_and(|n| n == 0);
            if name != NO_SESSION && gone() {
                let _ = std::fs::remove_dir_all(d.path());
            }
        }
    }

    /// What to add to the output of a command. Whether the sandbox was the
    /// reason of a failure cannot be known: a program reports a refusal like
    /// any other. So this says what applies and leaves the conclusion.
    pub fn sandbox_note(&self, workspace: &Path, failed: bool) -> String {
        match self.policy.sandbox(Some(workspace)) {
            Ok(Sandbox::On(_, t)) if failed => {
                // It has run, so there were limits. Something may have changed since.
                let l = self.policy.limits(&t, Some(workspace)).unwrap_or_default();
                let mut more = String::new();
                let closed = l.closed();
                if !closed.is_empty() {
                    let c: Vec<_> = closed.iter().take(5).map(|p| p.display().to_string()).collect();
                    more = format!(" New files cannot be made directly in {}.", c.join(", "));
                }
                format!(
                    "[this ran in the sandbox: it could write only in the workspace, $TMPDIR and directories from the \
                     settings, {}.{more} If that is why it failed, tell the person, who alone can change it, with \
                     sandbox in the settings.]\n",
                    if l.network { "with a network but no Unix sockets" } else { "without a network" }
                )
            }
            Ok(Sandbox::Without(why)) => format!("[this ran without the sandbox that the settings ask for: {why}]\n"),
            _ => String::new(),
        }
    }
}
