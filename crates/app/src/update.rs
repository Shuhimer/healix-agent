//! Updates of an installation that came from npm.
//!
//! The program looks for a newer version while it is used, says so and asks
//! whether to install it. Its launcher does that after the program has ended,
//! and then starts it again. What runs is never replaced under its feet, and
//! the agent has no part in any of this.
use crate::connect::{App, Exit, Kind, exit};
use crate::view;
use anyhow::{Context, Result, bail};
use healix_core::config::UpdateMode;
use healix_core::{brand, now, parse_time};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::watch;

/// Time between two looks at the registry, and between two attempts.
const PAUSE: chrono::Duration = chrono::Duration::hours(4);
/// How long "later" lasts.
const LATER: chrono::Duration = chrono::Duration::hours(24);

/// A version that was found while the program runs.
static FOUND: LazyLock<watch::Sender<String>> = LazyLock::new(|| watch::Sender::new(String::new()));

/// Tells an open conversation about a new version.
pub fn found() -> watch::Receiver<String> {
    let mut r = FOUND.subscribe();
    // It may have been quicker than the conversation.
    if !r.borrow().is_empty() {
        r.mark_changed();
    }
    r
}
/// The version to tell about, once.
pub fn news() -> Option<String> {
    let mut v = String::new();
    FOUND.send_if_modified(|f| {
        v = std::mem::take(f);
        false
    });
    (!v.is_empty()).then_some(v)
}

/// A part of `rc.1`. Numbers come before words.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part<'a> {
    Number(u64),
    Word(&'a str),
}

/// `1.2.3` or `1.2.3-rc.1`, for comparing as npm does.
fn parse(v: &str) -> Option<([u64; 3], bool, Vec<Part<'_>>)> {
    let (n, pre) = v.trim().split_once('-').unwrap_or((v.trim(), ""));
    let mut it = n.split('.').map(|p| p.parse().ok());
    let n = [it.next()??, it.next()??, it.next()??];
    let part = |p| str::parse(p).map_or(Part::Word(p), Part::Number);
    // A finished version is newer than its candidates.
    it.next().is_none().then(|| (n, pre.is_empty(), pre.split('.').map(part).collect()))
}
pub fn newer(a: &str, than: &str) -> bool {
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
        let o = tokio::time::timeout(Duration::from_secs(70), run)
            .await
            .map_err(|_| healix_core::i18n::Said::new("err.npm_silent"))??;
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
    /// The version that the person does not want.
    skipped: String,
    /// The version they want to be asked about later, and since when.
    later: String,
    later_at: String,
}

/// Whether the agent started this program. A script can clear the mark for what
/// it starts, but not for itself.
pub fn by_agent() -> bool {
    static KNOWN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KNOWN.get_or_init(|| brand::env(brand::AGENT_CHILD_SUFFIX).is_some() || healix_platform::sys::started_by_agent())
}

/// Whether more time than this has passed.
fn since(t: &str, pause: chrono::Duration) -> bool {
    parse_time(t).is_none_or(|t| chrono::Utc::now() - t > pause || t > chrono::Utc::now())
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
        None => (UpdateMode::Off, "update.not_from_npm".into()),
        Some(n) if !n.global && matches!(m, UpdateMode::Auto | UpdateMode::Ask) => {
            (UpdateMode::Notify, "update.no_right".into())
        }
        Some(_) => (m, format!("{}.updates.mode", healix_core::settings::OWN)),
    }
}

/// For `doctor`.
pub fn status(app: &App, lang: healix_core::Lang) -> String {
    let (m, why) = mode(app);
    // A key of ours, or the name of a setting or variable, which stays.
    let why = lang.t(&why);
    let s = state(app);
    let found = if newer(&s.latest, brand::VERSION) {
        lang.tf("update.available_suffix", &[("version", &s.latest)])
    } else {
        String::new()
    };
    format!("{} ({why}){found}", lang.word("said", json!(m).as_str().unwrap_or("")))
}

/// The version to install instead of this one, if there is one.
fn wanted<'a>(app: &App, latest: &'a str) -> Option<&'a str> {
    let min = &app.config.updates.minimum_version;
    (newer(latest, brand::VERSION) && !newer(min, latest)).then_some(latest)
}

/// Work that a person does in the terminal, with updates around it.
pub async fn around(app: &App, offline: bool, work: impl Future<Output = Result<i32>>) -> Result<i32> {
    if !App::interactive() || offline || !concerned(app) {
        return work.await;
    }
    let s = state(app);
    if let Some(v) = wanted(app, &s.latest).filter(|v| *v != s.skipped) {
        let args = [("version", v), ("program", brand::BIN_NAME), ("current", brand::VERSION)];
        let asked = s.later == v && !since(&s.later_at, LATER);
        let key = match mode(app).0 {
            UpdateMode::Ask if !asked => {
                if ask(app, v)? && install(app, v, again()).await? {
                    return Ok(0);
                }
                ""
            }
            UpdateMode::Auto if s.tried != v => "update.at_end",
            UpdateMode::Auto => "update.failed",
            _ => "update.available",
        };
        if !key.is_empty() {
            eprintln!("{}", view::yellow(&app.lang.tf(key, &args)));
        }
    }
    look(app);
    let r = work.await;
    end(app);
    r
}

/// Whether anything about updates is to be said or done here.
fn concerned(app: &App) -> bool {
    mode(app).0 != UpdateMode::Off && std::env::var_os("CI").is_none() && !by_agent()
}

/// Let the person choose. True means to install it now.
fn ask(app: &App, v: &str) -> Result<bool> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
    let args = [("version", v), ("current", brand::VERSION)];
    eprintln!("{}", view::yellow(&app.lang.tf("update.ask", &args)));
    // Before the question: until then the terminal turns Enter into something else.
    crossterm::terminal::enable_raw_mode()?;
    eprint!("{} ", app.lang.t("update.choices"));
    let answer = loop {
        let k = match read() {
            Ok(Event::Key(k)) if k.kind != KeyEventKind::Release => k,
            Ok(_) => continue,
            Err(_) => break '2',
        };
        match k.code {
            KeyCode::Char('c' | 'd') if k.modifiers.contains(KeyModifiers::CONTROL) => break '2',
            // Enter, pressed before the terminal was ready.
            KeyCode::Char('j') if k.modifiers.contains(KeyModifiers::CONTROL) => break '2',
            KeyCode::Char(c @ '1'..='3') => break c,
            KeyCode::Char('y') => break '1',
            KeyCode::Char('n') | KeyCode::Enter | KeyCode::Esc => break '2',
            _ => {}
        }
    };
    crossterm::terminal::disable_raw_mode()?;
    eprintln!("{answer}");
    let mut s = state(app);
    match answer {
        '1' => return Ok(true),
        '3' => s.skipped = v.into(),
        _ => (s.later, s.later_at) = (v.into(), now()),
    }
    save(app, &s);
    Ok(false)
}

/// The command line that started this program, for starting it again.
fn again() -> Vec<String> {
    std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect()
}

/// Leave a request to install a version after the end and to go on with
/// `then`. False if that is not possible now; the reason was said.
async fn install(app: &App, v: &str, then: Vec<String>) -> Result<bool> {
    let args = [("version", v), ("program", brand::BIN_NAME)];
    let Some(npm) = Npm::here().filter(|n| n.global) else {
        eprintln!("{}", view::yellow(&app.lang.tf("update.by_hand", &args)));
        return Ok(false);
    };
    if cfg!(windows) && app.daemon_running().await {
        eprintln!("{}", view::yellow(&app.lang.tf("update.daemon_blocks", &args)));
        return Ok(false);
    }
    npm.request(&json!({"version": v, "wait": true, "then": then}))?;
    eprintln!("{}", app.lang.tf("update.installing", &args));
    Ok(true)
}

/// `/update` in a conversation: install and come back to it.
pub async fn from_chat(app: &App, kind: &Kind, session: &str, readonly: bool) -> Result<bool> {
    if switch(app, "DISABLE_UPDATES") {
        bail!(view::t("err.updates_off"));
    }
    let args = [("version", brand::VERSION)];
    let npm = Npm::here().with_context(|| app.lang.tf("update.not_npm", &args))?;
    let latest = npm.latest().await?;
    let Some(v) = wanted(app, &latest) else {
        eprintln!("{}", app.lang.tf("update.current", &args));
        return Ok(false);
    };
    let mut then = home(app)?;
    if let Kind::Remote(r) = kind {
        then.extend(["--remote".into(), r.clone()]);
    }
    if *kind == Kind::Standalone {
        then.push("--standalone".into());
    }
    if readonly {
        then.extend(["attach".into(), "--readonly".into(), session.into()]);
    } else {
        then.extend(["resume".into(), session.into()]);
    }
    install(app, v, then).await
}

fn home(app: &App) -> Result<Vec<String>> {
    Ok(match &app.global.home {
        Some(h) => vec!["--home".into(), std::path::absolute(h)?.to_string_lossy().into_owned()],
        None => vec![],
    })
}

/// Look for a newer version in the background.
fn look(app: &App) {
    let Some(npm) = Npm::here() else { return };
    if !since(&state(app).checked, PAUSE) {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        let r = npm.latest().await;
        let mut s = state(&app);
        s.checked = now();
        match r {
            Ok(v) => {
                let news = v != s.latest && v != s.skipped && wanted(&app, &v).is_some();
                s.latest = v.clone();
                if news && !matches!(mode(&app).0, UpdateMode::Auto) {
                    FOUND.send_replace(v);
                }
            }
            // No network is no reason to bother anybody.
            Err(e) => tracing::info!("looking for updates: {e:#}"),
        }
        save(&app, &s);
    });
}

/// Hand a version that was found over to the launcher.
fn end(app: &App) {
    if mode(app).0 != UpdateMode::Auto {
        return;
    }
    let Some(npm) = Npm::here() else { return };
    let mut s = state(app);
    let Some(v) = wanted(app, &s.latest).map(String::from) else { return };
    if s.tried == v && !since(&s.tried_at, PAUSE) {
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
        bail!(view::t("err.agent_update"));
    }
    if switch(app, "DISABLE_UPDATES") {
        bail!(view::t("err.updates_off"));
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
    let by = if running { crate::daemon::supervised(app).await } else { None };
    // A service with another directory has the same program.
    let apart = by.is_none() && healix_platform::service::status(false).is_ok_and(|s| s.running);
    let mut request = json!({"version": v, "wait": true});
    if running && restart {
        // Asked first: without a right to start it again it would stay off.
        let how = crate::daemon::start_again(by, healix_platform::sys::is_privileged());
        let how = how.with_context(|| app.lang.tf("update.service_of_machine", &args))?;
        let mut then = home(app)?;
        then.extend(how.iter().map(ToString::to_string));
        request["then"] = json!(then);
    }
    // Before the daemon stops, because the launcher starts it again.
    npm.request(&request)?;
    if running
        && restart
        && let Err(e) = crate::daemon::stop_of(app, by).await
    {
        if app.daemon_running().await {
            let _ = std::fs::remove_file(&npm.request);
        }
        return Err(e);
    }
    app.say(&said, &app.lang.tf("update.installing", &args));
    if running && !restart {
        eprintln!("{}", view::yellow(&app.lang.tf("update.daemon_old", &args)));
    }
    if apart {
        eprintln!("{}", view::yellow(&app.lang.tf("update.service_old", &args)));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_as_numbers() {
        for (a, b) in [
            ("0.10.0", "0.9.9"),
            ("1.0.0", "1.0.0-rc.2"),
            ("1.0.1-rc.1", "1.0.0"),
            ("2.0.0", "1.9.9"),
            ("1.0.0-rc.10", "1.0.0-rc.2"),
            ("1.0.0-rc.1", "1.0.0-rc"),
        ] {
            assert!(newer(a, b) && !newer(b, a), "{a} {b}");
        }
        assert!(!newer("1.0.0", "1.0.0"));
        for bad in ["", "1.0", "1.0.0.0", "latest", "1.0.x", "--registry=http://x"] {
            assert!(!newer(bad, "0.0.1"), "{bad}");
        }
    }
}
