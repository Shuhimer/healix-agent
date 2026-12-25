//! What a session may do that leaves work for later.
//!
//! The work must not get more than the session had. It is kept with the work,
//! because the session may be gone or changed when that begins.
use crate::Ops;
use anyhow::{Result, bail};
use globset::Glob;
use healix_agent::Runtime;
use healix_agent::session::SessionInfo;
use healix_agent::tool::{ToolCtx, resolve};
use healix_core::config::{Profile, SessionPreset};
use healix_core::i18n::Said;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Maker {
    pub profile: Profile,
    /// Where it works. Commands without a directory of their own run there.
    pub workspace: PathBuf,
    /// Patterns as in [`SessionPreset`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deny_tools: Vec<String>,
}

fn matches(list: &[String], name: &str) -> bool {
    list.iter().any(|p| p == name || Glob::new(p).is_ok_and(|g| g.compile_matcher().is_match(name)))
}
/// Whether a pattern can only match what the list matches. In doubt it can
/// match more.
fn within(list: &[String], pattern: &str) -> bool {
    list.iter().any(|p| p == pattern || p == "*") || !pattern.contains(['*', '?', '[', '{']) && matches(list, pattern)
}

impl Maker {
    /// The session that calls a tool, as it is now.
    pub fn of(c: &ToolCtx) -> Self {
        let s = &c.session;
        Self {
            profile: s.permission_after(),
            workspace: s.workspace.clone(),
            tools: s.settings.tools.clone(),
            deny_tools: s.settings.deny_tools.clone(),
        }
    }

    /// The patterns for a session that has these already, so that it gets no
    /// more than both allow.
    pub fn limit(&self, tools: &[String], deny: &[String]) -> (Vec<String>, Vec<String>) {
        let mut deny = deny.to_vec();
        deny.extend(self.deny_tools.iter().filter(|p| !deny.contains(p)).cloned().collect::<Vec<_>>());
        if tools.is_empty() || self.tools.is_empty() {
            let one = if tools.is_empty() { &self.tools } else { tools };
            return (one.to_vec(), deny);
        }
        let mut both: Vec<String> = tools.iter().filter(|p| within(&self.tools, p)).cloned().collect();
        both.extend(self.tools.iter().filter(|p| within(tools, p) && !both.contains(p)).cloned().collect::<Vec<_>>());
        if both.is_empty() {
            // An empty list would mean every tool.
            deny.push("*".into());
        }
        (both, deny)
    }

    /// What both may do. For work of one session that another one changes.
    fn and(self, other: &Self, rt: &Runtime) -> Self {
        let (tools, deny_tools) = self.limit(&other.tools, &other.deny_tools);
        let profile = self.profile.at_most(other.profile, rt.config.policy.auto_accept_edits);
        Self { profile, tools, deny_tools, workspace: self.workspace }
    }

    /// Whether a session has no more rights than this one had.
    pub fn covers(&self, rt: &Runtime, profile: Profile, settings: &SessionPreset) -> bool {
        let tools = &settings.tools;
        profile.at_most(self.profile, rt.config.policy.auto_accept_edits) == profile
            && (self.tools.is_empty() || !tools.is_empty() && tools.iter().all(|p| within(&self.tools, p)))
            && self.deny_tools.iter().all(|p| within(&settings.deny_tools, p))
    }

    pub fn check(&self, rt: &Runtime, s: &SessionInfo) -> Result<()> {
        if !self.covers(rt, s.profile, &s.settings) {
            bail!(Said::new("e.session_has_more_rights").with("session", s.label()));
        }
        Ok(())
    }

    /// Whether it may use one of these tools.
    pub fn may_use(&self, rt: &Runtime, tools: &[&str]) -> bool {
        let s = SessionPreset { tools: self.tools.clone(), deny_tools: self.deny_tools.clone(), ..Default::default() };
        tools.iter().any(|t| rt.allowed_by(&s, t))
    }

    /// A directory that it names, seen from where it works.
    pub fn dir(&self, cwd: &str) -> String {
        if cwd.is_empty() {
            return self.workspace.to_string_lossy().into_owned();
        }
        resolve(&self.workspace, cwd).to_string_lossy().into_owned()
    }
}

impl Ops {
    /// Who leaves this, if it is a session. `now`: what is known of it at the
    /// moment, or else its record. `old`: what applied to it before.
    pub(crate) fn maker(&self, by: &str, now: Option<Maker>, old: Option<Maker>) -> Result<Option<Maker>> {
        let Some(id) = by.strip_prefix("agent:") else { return Ok(None) };
        let stored = || {
            let s = self.rt.sessions.get(id).ok().filter(|s| s.id == id)?;
            let (tools, deny_tools) = (s.settings.tools, s.settings.deny_tools);
            Some(Maker { profile: s.profile, workspace: s.workspace.into(), tools, deny_tools })
        };
        let m = now.or_else(stored);
        Ok(match (m, old) {
            (Some(m), Some(o)) => Some(m.and(&o, &self.rt)),
            // Of a session that is gone nothing more is known than before.
            (m, o) => m.or(o),
        })
    }
}

/// Whether two names stand for the same directory.
pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    healix_agent::policy::normalize(a) == healix_agent::policy::normalize(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maker(tools: &[&str], deny: &[&str]) -> Maker {
        let l = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        Maker { tools: l(tools), deny_tools: l(deny), ..Default::default() }
    }

    #[test]
    fn two_lists_of_tools_give_no_more_than_each() {
        let names = ["read", "shell", "exec", "process_stop", "web_fetch", "x"];
        let allowed = |m: &Maker, n: &str| (m.tools.is_empty() || matches(&m.tools, n)) && !matches(&m.deny_tools, n);
        let some = [
            maker(&[], &[]),
            maker(&["read", "shell"], &[]),
            maker(&["process_*", "read"], &["process_stop"]),
            maker(&["*"], &["exec"]),
            maker(&["re*"], &["shell"]),
            maker(&["web_fetch"], &[]),
        ];
        for a in &some {
            for b in &some {
                let (tools, deny_tools) = a.limit(&b.tools, &b.deny_tools);
                let both = Maker { tools, deny_tools, ..Default::default() };
                for n in names {
                    assert!(!allowed(&both, n) || allowed(a, n) && allowed(b, n), "{n}: {a:?} {b:?} {both:?}");
                }
            }
            let same = Maker { deny_tools: a.limit(&[], &[]).1, tools: a.limit(&[], &[]).0, ..Default::default() };
            assert!(names.iter().all(|n| allowed(&same, n) == allowed(a, n)));
        }
    }
}
