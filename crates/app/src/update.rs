//! Updates of an installation that came from npm.
//!
//! The program looks for a newer version while it is used, and asks its
//! launcher to install it when it ends. What runs is never replaced under its
//! feet, and the agent has no part in any of this.
use crate::connect::{App, Exit, exit};
use crate::view;
use anyhow::{Context, Result, bail};
use healix_core::config::UpdateMode;
use healix_core::{brand, now, parse_time};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

/// Time between two looks at the registry, and between two attempts.
const PAUSE: chrono::Duration = chrono::Duration::hours(4);

/// `1.2.3` or `1.2.3-rc.1`, for comparing.
fn parse(v: &str) -> Option<([u64; 3], bool, &str)> {
    let (n, pre) = v.trim().split_once('-').unwrap_or((v.trim(), ""));
    let mut it = n.split('.').map(|p| p.parse().ok());
    let n = [it.next()??, it.next()??, it.next()??];
    // A finished version is newer than its candidates.
    it.next().is_none().then_some((n, pre.is_empty(), pre))
}
fn newer(a: &str, than: &str) -> bool {
    matches!((parse(a), parse(than)), (Some(a), Some(b)) if a > b)
}

/// The launcher of the npm package, if that started this program.
struct Npm {
    node: PathBuf,
    launcher: PathBuf,
    request: PathBuf,
    /// A global installation that this account may change.
    global: bool,
}

impl Npm {
    fn here() -> Option<Self> {
        let var = |n: &str| brand::env(n).filter(|v| !v.is_empty()).map(PathBuf::from);
        Some(Self {
            node: var("NPM_NODE")?,
            launcher: var("NPM_LAUNCHER")?,
            request: var("NPM_REQUEST")?,
            global: brand::env("NPM_GLOBAL").is_some_and(|v| v == "1"),
        })
    }

    async fn latest(&self) -> Result<String> {
        let run = tokio::process::Command::new(&self.node)
            .arg(&self.launcher)
            .env(brand::env_name("NPM_TASK"), "view")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let o = tokio::time::timeout(Duration::from_secs(70), run).await.context("npm does not answer")??;
        let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !o.status.success() || parse(&v).is_none() {
            bail!("npm: {}", healix_core::text::fit(String::from_utf8_lossy(&o.stderr).trim(), 500));
        }
        Ok(v)
    }

    /// Leave a request for the launcher.
    fn request(&self, v: &serde_json::Value) -> Result<()> {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        std::io::Write::write_all(&mut o.open(&self.request)?, v.to_string().as_bytes())?;
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    checked: String,
    latest: String,
    /// The version that was last tried to be installed, and when.
    tried: String,
    tried_at: String,
}

fn by_agent() -> bool {
    brand::env(brand::AGENT_CHILD_SUFFIX).is_some()
}

fn since(t: &str) -> bool {
    parse_time(t).is_none_or(|t| chrono::Utc::now() - t > PAUSE || t > chrono::Utc::now())
}

fn state_file(app: &App) -> PathBuf {
    app.paths.data_dir.join("update.json")
}
fn state(app: &App) -> State {
    std::fs::read(state_file(app)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}
fn save(app: &App, s: &State) {
    let data = serde_json::to_vec(s).unwrap_or_default();
    let r = app.paths.ensure().and_then(|()| healix_core::paths::write_private(&state_file(app), &data));
    if let Err(e) = r {
        tracing::warn!("{e:#}");
    }
}

/// A variable as set outside or in the settings; empty, `0` and `false` count
/// as not set.
fn switch(app: &App, name: &str) -> bool {
    let v = std::env::var(name).ok().or_else(|| app.config.shared.env.get(name).cloned()).unwrap_or_default();
    !matches!(v.to_lowercase().as_str(), "" | "0" | "false")
}

/// How updates are handled here, and what decides that.
fn mode(app: &App) -> (UpdateMode, String) {
    for v in ["DISABLE_UPDATES", "DISABLE_AUTOUPDATER"] {
        if switch(app, v) {
            return (UpdateMode::Off, v.into());
        }
    }
    let m = app.config.updates.mode;
    match Npm::here() {
        None => (UpdateMode::Off, "not installed with npm".into()),
        Some(n) if !n.global && m == UpdateMode::Auto => {
            (UpdateMode::Notify, "the installation cannot be changed by this account".into())
        }
        Some(_) => (m, format!("{}.updates.mode", healix_core::settings::OWN)),
    }
}

/// For `doctor`.
pub fn status(app: &App) -> String {
    let (m, why) = mode(app);
    let s = state(app);
    let found = if newer(&s.latest, brand::VERSION) { format!("; {} is available", s.latest) } else { String::new() };
    format!("{} ({why}){found}", json!(m).as_str().unwrap_or(""))
}

/// The version to install instead of this one, if there is one.
fn wanted<'a>(app: &App, latest: &'a str) -> Option<&'a str> {
    let min = &app.config.updates.minimum_version;
    (newer(latest, brand::VERSION) && !newer(min, latest)).then_some(latest)
}

/// Work that a person does in the terminal, with updates around it.
pub async fn around<T>(app: &App, offline: bool, work: impl Future<Output = T>) -> T {
    if !App::interactive() || offline {
        return work.await;
    }
    if let Some(n) = begin(app) {
        eprintln!("{}", view::yellow(&n));
    }
    let r = work.await;
    end(app);
    r
}

/// Looks for a newer version in the
/// background and returns what there is to say about the last look.
fn begin(app: &App) -> Option<String> {
    let (m, _) = mode(app);
    if m == UpdateMode::Off || std::env::var_os("CI").is_some() || by_agent() {
        return None;
    }
    let npm = Npm::here()?;
    let s = state(app);
    let note = wanted(app, &s.latest).map(|v| {
        let key = match m {
            UpdateMode::Auto if s.tried != v => "update.at_end",
            UpdateMode::Auto => "update.failed",
            _ => "update.available",
        };
        app.lang.tf(key, &[("version", v), ("program", brand::BIN_NAME)])
    });
    if since(&s.checked) {
        let app = app.clone();
        tokio::spawn(async move {
            let r = npm.latest().await;
            let mut s = state(&app);
            s.checked = now();
            match r {
                Ok(v) => s.latest = v,
                // No network is no reason to bother anybody.
                Err(e) => tracing::info!("looking for updates: {e:#}"),
            }
            save(&app, &s);
        });
    }
    note
}

/// Hand a version that was found over to the launcher.
fn end(app: &App) {
    if mode(app).0 != UpdateMode::Auto || by_agent() || std::env::var_os("CI").is_some() {
        return;
    }
    let Some(npm) = Npm::here() else { return };
    let mut s = state(app);
    let Some(v) = wanted(app, &s.latest).map(String::from) else { return };
    if s.tried == v && !since(&s.tried_at) {
        return;
    }
    if npm.request(&json!({"version": v, "wait": false})).is_ok() {
        (s.tried, s.tried_at) = (v, now());
        save(app, &s);
    }
}

/// `healix update`
pub async fn command(app: &App, check: bool, restart: bool) -> Result<i32> {
    if by_agent() {
        bail!("the agent may not replace the program it runs in");
    }
    if switch(app, "DISABLE_UPDATES") {
        bail!("updates are switched off by DISABLE_UPDATES");
    }
    let Some(npm) = Npm::here() else {
        bail!(Exit(exit::USAGE, app.lang.tf("update.not_npm", &[("version", brand::VERSION)])));
    };
    let latest = npm.latest().await?;
    let mut s = state(app);
    (s.checked, s.latest) = (now(), latest.clone());
    save(app, &s);
    let Some(v) = wanted(app, &latest) else {
        app.say(
            &json!({"version": brand::VERSION, "latest": latest, "update": false}),
            &app.lang.tf("update.current", &[("version", brand::VERSION)]),
        );
        return Ok(0);
    };
    let said = json!({"version": brand::VERSION, "latest": latest, "update": true});
    let args = [("version", v), ("program", brand::BIN_NAME)];
    if check {
        app.say(&said, &app.lang.tf("update.available", &args));
        return Ok(0);
    }
    if !npm.global {
        bail!("{}", app.lang.tf("update.by_hand", &args));
    }
    let running = app.daemon_running().await;
    if running && !restart && cfg!(windows) {
        bail!(Exit(exit::USAGE, app.lang.tf("update.daemon_blocks", &args)));
    }
    let mut request = json!({"version": v, "wait": true});
    if running && restart {
        crate::daemon::stop(app).await?;
        let mut then = vec![];
        if let Some(h) = &app.global.home {
            then.extend(["--home".to_string(), std::path::absolute(h)?.to_string_lossy().into_owned()]);
        }
        then.extend(["daemon".into(), "start".into()]);
        request["then"] = json!(then);
    }
    npm.request(&request)?;
    app.say(&said, &app.lang.tf("update.installing", &args));
    if running && !restart {
        eprintln!("{}", view::yellow(&app.lang.tf("update.daemon_old", &args)));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_as_numbers() {
        for (a, b) in [("0.10.0", "0.9.9"), ("1.0.0", "1.0.0-rc.2"), ("1.0.1-rc.1", "1.0.0"), ("2.0.0", "1.9.9")] {
            assert!(newer(a, b) && !newer(b, a), "{a} {b}");
        }
        assert!(!newer("1.0.0", "1.0.0"));
        for bad in ["", "1.0", "1.0.0.0", "latest", "1.0.x", "--registry=http://x"] {
            assert!(!newer(bad, "0.0.1"), "{bad}");
        }
    }
}
