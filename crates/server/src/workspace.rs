//! Directories shared by sessions, and git worktrees that keep them apart.
use crate::server::{Server, lock};
use anyhow::{Context, Result, bail};
use healix_core::i18n::Said;
use healix_core::{new_id, now};
use healix_platform::ExecSpec;
use healix_storage::rusqlite::params;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub const POLICIES: &[&str] = &["coordinated", "exclusive", "read_only"];

impl Server {
    pub fn add_workspace(&self, name: &str, path: &str, policy: &str) -> Result<Value> {
        if !POLICIES.contains(&policy) {
            bail!(Said::new("e.workspace_policy_must_be_one_of").with("policies", POLICIES.join(", ")));
        }
        let p = Path::new(path);
        if !p.is_absolute() || !p.is_dir() {
            bail!(Said::new("e.is_not_an_absolute_path_to_a").with("path", format!("{:?}", path)));
        }
        if name.is_empty() || self.rt.db.count("SELECT count(*) FROM workspaces WHERE name=?1", [name])? > 0 {
            bail!(Said::new("e.a_workspace_needs_a_name_that_is"));
        }
        let id = new_id("wsp");
        self.rt.db.exec("INSERT INTO workspaces VALUES(?1,?2,?3,?4,?5)", params![id, name, path, policy, now()])?;
        self.workspace(&id)
    }

    /// Forget a workspace. Its files are never touched.
    pub fn remove_workspace(&self, name: &str) -> Result<()> {
        if self.rt.db.exec("DELETE FROM workspaces WHERE name=?1 OR id=?1", [name])? == 0 {
            bail!(Said::new("e.no_workspace").with("workspace", format!("{:?}", name)));
        }
        Ok(())
    }

    pub fn workspaces(&self) -> Result<Vec<Value>> {
        let rows = self.rt.db.rows("SELECT * FROM workspaces ORDER BY name", [])?;
        rows.into_iter().map(|w| self.describe(w)).collect()
    }
    pub fn workspace(&self, name: &str) -> Result<Value> {
        let w = self.rt.db.row("SELECT * FROM workspaces WHERE name=?1 OR id=?1", [name])?;
        self.describe(w.with_context(|| Said::new("e.no_workspace").with("workspace", format!("{:?}", name)))?)
    }
    fn describe(&self, mut w: Value) -> Result<Value> {
        let path = w["path"].as_str().unwrap_or("").to_string();
        let users: Vec<Value> = self
            .sessions(false)?
            .iter()
            .filter(|s| overlaps(&s.workspace, &path))
            .map(|s| json!({"id": s.id, "name": s.label(), "state": s.state}))
            .collect();
        w["sessions"] = json!(users);
        w["exists"] = json!(Path::new(&path).is_dir());
        Ok(w)
    }

    pub(crate) fn workspace_policy(&self, dir: &str) -> Result<String> {
        let rows = self.rt.db.rows("SELECT path,policy FROM workspaces", [])?;
        // The innermost registered directory decides.
        Ok(rows
            .iter()
            .filter(|w| Path::new(dir).starts_with(w["path"].as_str().unwrap_or("/nonexistent")))
            .max_by_key(|w| w["path"].as_str().map_or(0, str::len))
            .and_then(|w| w["policy"].as_str())
            .unwrap_or("coordinated")
            .into())
    }

    /// Tell other sessions in the same directory that a file changed.
    pub(crate) fn file_changed(&self, by: &str, path: &str) {
        self.hub.emit(by, None, "workspace.changed", json!({"path": path}));
        let who = self.rt.sessions.get(by).map(|s| s.label()).unwrap_or_default();
        for (id, s) in lock(&self.open).iter() {
            if id != by && Path::new(path).starts_with(&s.workspace) {
                let mut l = s.live();
                let note = format!("session {who} changed {path}; read it again before relying on its content");
                if l.inbox.len() < 20 && !l.inbox.contains(&note) {
                    l.inbox.push(note);
                }
            }
        }
    }

    /// Check out `branch` in a directory of its own. The branch is created
    /// from the current commit if it does not exist.
    pub(crate) fn create_worktree(&self, repo: &Path, branch: &str) -> Result<PathBuf> {
        if branch.starts_with('-') || branch.contains("..") || branch.contains(char::is_whitespace) {
            bail!(Said::new("e.is_not_a_usable_branch_name").with("branch", format!("{:?}", branch)));
        }
        let slug: String = branch.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '-' }).collect();
        let id = new_id("");
        let dir = self.rt.paths.worktrees().join(format!("{slug}{}", &id[id.len() - 9..]));
        let d = dir.to_string_lossy().into_owned();
        // It is there before, because only this one may be written.
        std::fs::create_dir_all(&dir)?;
        let git = |repo: &Path, args: &[&str]| git(self.rt.confine_own(spec(repo, args), repo, Some(&dir))?);
        // Whether git may run here at all is no answer to a question.
        if let Err(e) = self.rt.confine_own(spec(repo, &[]), repo, Some(&dir)) {
            let _ = std::fs::remove_dir(&dir);
            return Err(
                anyhow::Error::from(e).context(Said::new("e.creating_a_worktree_of").with("repo", repo.display()))
            );
        }
        let known = git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok();
        let args: Vec<&str> =
            if known { vec!["worktree", "add", &d, branch] } else { vec!["worktree", "add", "-b", branch, &d] };
        if let Err(e) = git(repo, &args) {
            let _ = std::fs::remove_dir(&dir);
            return Err(e.context(Said::new("e.creating_a_worktree_of").with("repo", repo.display())));
        }
        Ok(dir)
    }

    /// Git state of a session's directory.
    pub fn workspace_status(&self, dir: &str) -> Value {
        let p = Path::new(dir);
        // Where commands are refused there is no answer, but the reason in `sandbox`.
        let run = |a: &[&str]| git(self.rt.confine_own(spec(p, a), p, None).ok()?).ok();
        let changes: Option<Vec<String>> =
            run(&["status", "--porcelain"]).map(|s| s.lines().take(200).map(String::from).collect());
        json!({"path": dir, "exists": p.is_dir(), "git": changes.is_some(), "dirty": changes.as_ref().map(Vec::len),
            "head": run(&["log", "-1", "--format=%h %s"]).map(|s| s.trim().to_string()),
            "branch": run(&["branch", "--show-current"]).map(|s| s.trim().to_string()),
            "root": run(&["rev-parse", "--show-toplevel"]).map(|s| s.trim().to_string()), "changes": changes,
            "sandbox": self.rt.policy.sandbox_status(Some(p))})
    }
}

fn spec(dir: &Path, args: &[&str]) -> ExecSpec {
    let mut spec = ExecSpec::new("git", args.iter().copied());
    spec.cwd = Some(dir.into());
    spec
}

fn git(spec: ExecSpec) -> Result<String> {
    // Called from blocking and async contexts alike; git is quick here.
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            rt.block_on(spec.run(&CancellationToken::new()))
        })
        .join()
        .unwrap_or_else(|_| Err(std::io::Error::other("git thread failed")))
    })?;
    if !out.success() {
        bail!(
            Said::new("e.git")
                .with("command", spec.args.first().map_or("", String::as_str))
                .with("stderr", out.stderr.trim())
        );
    }
    Ok(out.stdout)
}

pub(crate) fn overlaps(a: &str, b: &str) -> bool {
    let (a, b) = (Path::new(a), Path::new(b));
    a.starts_with(b) || b.starts_with(a)
}
