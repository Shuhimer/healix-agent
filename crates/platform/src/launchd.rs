//! The service on macOS, through launchctl. Only the caller in `service.rs` is
//! bound to macOS, so that all of this can be tested elsewhere.
use crate::service::{InstallOptions, Registered};
use anyhow::{Result, bail};
use healix_core::brand;
use healix_core::i18n::Said;
use std::path::Path;

/// Agents of a session without a desktop must say so, or launchd refuses them
/// in the domain `user/UID`. Agents with it are refused in `gui/UID`.
const BACKGROUND: &str = "\t<key>LimitLoadToSessionType</key>\n\t<string>Background</string>\n";
const END: &str = "</dict>\n</plist>\n";

fn xml(s: &str) -> Result<String> {
    if s.chars().any(char::is_control) {
        bail!("control characters cannot be written to a service definition: {s:?}");
    }
    Ok(s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"))
}

fn path(p: &Path) -> Result<String> {
    match p.to_str() {
        Some(s) => xml(s),
        None => bail!("{} is not valid UTF-8 and cannot be written to a service definition", p.display()),
    }
}

/// The property list. `home` is the home directory of the account that the
/// daemon runs as, `log` gets what it says before its own log is open.
pub fn plist(o: &InstallOptions, home: &Path, log: &Path) -> Result<String> {
    let mut env = format!("\t\t<key>HOME</key>\n\t\t<string>{}</string>\n", path(home)?);
    if let Some(h) = &o.home {
        env += &format!("\t\t<key>{}</key>\n\t\t<string>{}</string>\n", brand::env_name("HOME"), path(h)?);
    }
    let user = match &o.account {
        Some(u) if o.system => format!("\t<key>UserName</key>\n\t<string>{}</string>\n", xml(u)?),
        _ => String::new(),
    };
    // As for systemd: a service of the machine starts in the root directory.
    let cwd = if o.system { "/".into() } else { path(home)? };
    // 63 is umask 077; property lists have no octal numbers.
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{label}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{exe}</string>
		<string>service</string>
		<string>run</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
{env}	</dict>
{user}	<key>WorkingDirectory</key>
	<string>{cwd}</string>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>ExitTimeOut</key>
	<integer>30</integer>
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>Umask</key>
	<integer>63</integer>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StandardErrorPath</key>
	<string>{log}</string>
{END}"#,
        label = brand::SERVICE_LABEL,
        exe = path(&o.exe)?,
        log = path(log)?,
    ))
}

/// Read a definition that `plist` wrote.
pub fn registered(plist: &str) -> Registered {
    let value = |key: &str| {
        let v = plist.split_once(&format!("<key>{key}</key>"))?.1.trim_start();
        let v = v.strip_prefix("<string>")?.split_once("</string>")?.0;
        Some(v.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
    };
    Registered { home: value(&brand::env_name("HOME")).map(Into::into), account: value("UserName") }
}

/// The same definition for a session with or without a desktop.
pub fn for_session(plist: &str, background: bool) -> String {
    let plain = plist.replace(BACKGROUND, "");
    match plain.strip_suffix(END) {
        Some(p) if background => format!("{p}{BACKGROUND}{END}"),
        _ => plain,
    }
}

/// What launchd says about a job.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Job {
    pub state: String,
    pub pid: Option<u32>,
    /// How the last process ended: a status or a signal. None if none did.
    pub last_exit: Option<String>,
}

impl Job {
    pub fn describe(&self) -> String {
        let mut s = if self.state.is_empty() { "unknown state".to_string() } else { self.state.clone() };
        if let Some(p) = self.pid {
            s += &format!(", process {p}");
        }
        if let Some(e) = &self.last_exit {
            s += &format!(", last exit: {e}");
        }
        s
    }
    /// A process ended and there is no other.
    fn ended(&self) -> bool {
        self.pid.is_none() && self.last_exit.is_some()
    }
}

/// Read the output of `launchctl print DOMAIN/LABEL`. Only the job's own
/// lines count; sections within have a `state` as well.
pub fn parse_job(text: &str) -> Job {
    let mut j = Job::default();
    let mut signal = None;
    let mut depth = 0;
    for line in text.lines().map(str::trim) {
        if line.ends_with('{') {
            depth += 1;
        } else if line == "}" {
            depth -= 1;
        } else if depth == 1
            && let Some((k, v)) = line.split_once(" = ")
        {
            let v = v.trim().to_string();
            match k.trim() {
                "state" => j.state = v,
                "pid" => j.pid = v.parse().ok(),
                "last exit code" if !v.starts_with('(') => j.last_exit = Some(v),
                "last terminating signal" if !v.starts_with('(') => signal = Some(v),
                _ => {}
            }
        }
    }
    j.last_exit = signal.or(j.last_exit);
    j
}

/// Read `NAME=value` lines as systemd does for `EnvironmentFile`.
pub fn environment(text: &str) -> Vec<(String, String)> {
    let mut v = vec![];
    for line in text.lines().map(str::trim) {
        if line.starts_with(['#', ';']) {
            continue;
        }
        let Some((k, val)) = line.split_once('=') else { continue };
        let k = k.trim();
        if k.is_empty() || k.contains(char::is_whitespace) || val.contains('\0') {
            continue;
        }
        let val = val.trim();
        let quoted = ['"', '\''].iter().find_map(|q| val.strip_prefix(*q)?.strip_suffix(*q));
        v.push((k.to_string(), quoted.unwrap_or(val).to_string()));
    }
    v
}

#[cfg(unix)]
pub use control::{Launchd, daemon};

#[cfg(unix)]
mod control {
    use super::*;
    use anyhow::Context;
    use healix_core::paths::ENVIRONMENT;
    use std::ffi::OsString;
    use std::io::ErrorKind;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, chown};
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant};

    /// Exit statuses of launchctl: no such process or service, no such domain.
    const ABSENT: &[i32] = &[3, 112, 113, 125];
    /// Input/output error, now in progress, already in progress: seen while a
    /// job ends, and for a moment after it.
    const MAYBE_LATER: &[i32] = &[5, 36, 37];

    /// One place where the service can be registered.
    pub struct Launchd {
        /// launchctl, with arguments before the others.
        pub ctl: Vec<OsString>,
        pub system: bool,
        pub uid: u32,
        pub plist: PathBuf,
        pub log: PathBuf,
        /// How long a process must live to count as started.
        pub settle: Duration,
        pub limit: Duration,
    }

    /// The daemon, with the variables from the files that a person may have
    /// written. They can be secret and so are never in the property list, nor
    /// in a message.
    pub fn daemon(exe: &Path, root: &Path) -> Result<Command> {
        let mut c = Command::new(exe);
        c.args(["daemon", "run"]);
        for f in [root.join(ENVIRONMENT), root.join("config").join(ENVIRONMENT)] {
            match std::fs::read_to_string(&f) {
                Ok(t) => c.envs(environment(&t)),
                Err(e) if e.kind() == ErrorKind::NotFound => &mut c,
                Err(e) => return Err(e).with_context(|| format!("reading {}", f.display())),
            };
        }
        Ok(c)
    }

    impl Launchd {
        fn ctl(&self, args: &[&str]) -> Result<(i32, String)> {
            let (p, first) = self.ctl.split_first().context("no launchctl")?;
            let o = Command::new(p).args(first).args(args).output().context("running launchctl")?;
            let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            Ok((o.status.code().unwrap_or(-1), text.trim().to_string()))
        }

        /// Where the job may be. An account has two places, of which the first
        /// exists while it is logged in at the desktop.
        fn domains(&self) -> Vec<String> {
            if self.system {
                vec!["system".into()]
            } else {
                vec![format!("gui/{}", self.uid), format!("user/{}", self.uid)]
            }
        }
        /// Where to register it now, and whether that is without a desktop.
        fn domain(&self) -> Result<(String, bool)> {
            let mut d = self.domains();
            if self.system || self.ctl(&["print", &d[0]])?.0 == 0 {
                return Ok((d.swap_remove(0), false));
            }
            Ok((d.swap_remove(1), true))
        }

        fn job(&self, domain: &str) -> Result<Option<Job>> {
            let target = format!("{domain}/{}", brand::SERVICE_LABEL);
            match self.ctl(&["print", &target])? {
                (0, text) => Ok(Some(parse_job(&text))),
                (c, _) if ABSENT.contains(&c) => Ok(None),
                (c, text) => bail!("launchctl print {target}: status {c}: {text}"),
            }
        }

        /// The job and its domain, if launchd has it.
        pub fn loaded(&self) -> Result<Option<(String, Job)>> {
            for d in self.domains() {
                if let Some(j) = self.job(&d)? {
                    return Ok(Some((d, j)));
                }
            }
            Ok(None)
        }

        pub fn installed(&self) -> bool {
            self.plist.exists()
        }

        /// Take the job from launchd, which ends the process, and wait for it.
        /// The daemon may need a while to bring its work to an end. A second
        /// `bootout` would only fail, so there is one for each domain.
        fn unload(&self) -> Result<()> {
            let end = Instant::now() + self.limit;
            for d in self.domains() {
                if self.job(&d)?.is_none() {
                    continue;
                }
                let target = format!("{d}/{}", brand::SERVICE_LABEL);
                let (code, text) = self.ctl(&["bootout", &target])?;
                while self.job(&d)?.is_some() {
                    if code != 0 && !ABSENT.contains(&code) && !MAYBE_LATER.contains(&code) {
                        bail!("launchctl bootout {target}: status {code}: {text}");
                    }
                    if Instant::now() > end {
                        bail!(
                            Said::new("e.the_service_did_not_stop_within_s")
                                .with("seconds", self.limit.as_secs())
                                .with("detail", text)
                        );
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            Ok(())
        }

        /// Register the definition anew and wait until its process stays.
        fn load(&self) -> Result<()> {
            self.unload()?;
            let (domain, background) = self.domain()?;
            let old = std::fs::read_to_string(&self.plist).with_context(|| self.plist.display().to_string())?;
            let new = for_session(&old, background);
            if new != old {
                self.write(&new)?;
            }
            let target = format!("{domain}/{}", brand::SERVICE_LABEL);
            // Someone may have switched it off; then bootstrap would fail.
            let (code, text) = self.ctl(&["enable", &target])?;
            if code != 0 {
                bail!("launchctl enable {target}: status {code}: {text}");
            }
            let file = self.plist.to_string_lossy();
            let end = Instant::now() + self.limit.min(Duration::from_secs(5));
            loop {
                let (code, text) = self.ctl(&["bootstrap", &domain, &file])?;
                if code == 0 || self.job(&domain)?.is_some() {
                    break;
                }
                if !MAYBE_LATER.contains(&code) || Instant::now() > end {
                    bail!("launchctl bootstrap {domain} {file}: status {code}: {text}");
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            // Otherwise launchd would try it again and again.
            self.wait_running(&domain, &target).inspect_err(|_| {
                let _ = self.unload();
            })
        }

        fn wait_running(&self, domain: &str, target: &str) -> Result<()> {
            let begin = Instant::now();
            let mut seen: Option<(u32, Instant)> = None;
            let mut pushed = false;
            loop {
                let j = self.job(domain)?.unwrap_or_default();
                match (j.pid, seen) {
                    (Some(p), Some((q, since))) if p == q => {
                        if since.elapsed() >= self.settle {
                            return Ok(());
                        }
                    }
                    (Some(p), _) => seen = Some((p, Instant::now())),
                    // RunAtLoad may be put off; this is not.
                    (None, None) if !pushed && !j.ended() && begin.elapsed() >= self.settle => {
                        pushed = true;
                        self.ctl(&["kickstart", target])?;
                    }
                    _ => {}
                }
                if j.ended() || begin.elapsed() > self.limit {
                    let log = std::fs::read_to_string(&self.log).unwrap_or_default();
                    let last = log.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("nothing");
                    bail!(
                        Said::new("e.the_service_does_not_stay_up_says")
                            .with("job", j.describe())
                            .with("log", self.log.display())
                            .with("last", last)
                    );
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        /// Replace the definition. launchd takes only files that nobody but
        /// their owner can change, and for the machine only those of root.
        fn write(&self, text: &str) -> Result<()> {
            let tmp = self.plist.with_extension("new");
            let write = || -> std::io::Result<()> {
                remove(&tmp)?;
                let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
                std::io::Write::write_all(&mut f, text.as_bytes())?;
                if self.system {
                    std::os::unix::fs::fchown(&f, Some(0), Some(0))?;
                }
                f.set_permissions(std::fs::Permissions::from_mode(0o644))?;
                f.sync_all()?;
                std::fs::rename(&tmp, &self.plist)
            };
            write().with_context(|| format!("writing {}", self.plist.display()))
        }

        /// `owner` is the account that the daemon runs as.
        pub fn install(&self, plist: &str, owner: Option<u32>, start: bool) -> Result<()> {
            for d in [self.plist.parent(), self.log.parent()].into_iter().flatten() {
                std::fs::create_dir_all(d).with_context(|| d.display().to_string())?;
            }
            // A new log for each installation, readable only by the account.
            remove(&self.log)
                .and_then(|()| {
                    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&self.log)?;
                    owner.map_or(Ok(()), |u| chown(&self.log, Some(u), None))
                })
                .with_context(|| format!("writing {}", self.log.display()))?;
            self.write(&for_session(plist, self.domain()?.1))?;
            if start { self.load() } else { Ok(()) }
        }

        pub fn uninstall(&self) -> Result<()> {
            self.unload()?;
            for f in [&self.plist, &self.log] {
                remove(f).with_context(|| format!("removing {}", f.display()))?;
            }
            Ok(())
        }

        /// Does nothing if it runs. What launchd still has of a job that does
        /// not may be older than the file, so that is registered anew.
        pub fn start(&self) -> Result<()> {
            self.must_exist()?;
            let pid = || Ok::<_, anyhow::Error>(self.loaded()?.and_then(|(_, j)| j.pid));
            if let Some(p) = pid()? {
                // It may be about to end.
                std::thread::sleep(self.settle);
                if pid()? == Some(p) {
                    return Ok(());
                }
            }
            self.load()
        }

        /// The definition stays, so it runs again after the next login or start
        /// of the machine, as with systemd.
        pub fn stop(&self) -> Result<()> {
            self.must_exist()?;
            self.unload()
        }

        fn must_exist(&self) -> Result<()> {
            if !self.installed() && self.loaded()?.is_none() {
                bail!(Said::new("e.the_service_is_not_installed").with("plist", self.plist.display()));
            }
            Ok(())
        }
    }

    fn remove(p: &Path) -> std::io::Result<()> {
        std::fs::remove_file(p).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(system: bool) -> InstallOptions {
        InstallOptions {
            exe: "/opt/내 도구 & <tools>/healix".into(),
            system,
            home: Some("/Users/홍 길동/a&b".into()),
            account: system.then(|| "ops".into()),
            start: true,
        }
    }
    fn text(system: bool) -> String {
        plist(&options(system), Path::new("/Users/홍 길동"), Path::new("/tmp/l & g")).unwrap()
    }

    #[test]
    fn property_list_escapes_and_names_everything() {
        let t = text(true);
        assert!(t.contains("<string>/opt/내 도구 &amp; &lt;tools&gt;/healix</string>\n\t\t<string>service</string>"));
        assert!(t.contains("<key>HEALIX_HOME</key>\n\t\t<string>/Users/홍 길동/a&amp;b</string>"), "{t}");
        assert!(t.contains("<key>HOME</key>\n\t\t<string>/Users/홍 길동</string>"));
        assert!(t.contains("<key>UserName</key>\n\t<string>ops</string>"));
        assert!(t.contains("<key>SuccessfulExit</key>\n\t\t<false/>") && t.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(t.contains("<key>StandardErrorPath</key>\n\t<string>/tmp/l &amp; g</string>"));
        assert!(t.contains("<key>WorkingDirectory</key>\n\t<string>/</string>"));
        let t = text(false);
        assert!(
            !t.contains("UserName") && t.contains("<key>WorkingDirectory</key>\n\t<string>/Users/홍 길동</string>")
        );
        // Every element that is opened is closed.
        for e in ["dict", "array", "string", "key", "integer", "plist"] {
            let n = |s: String| t.matches(&s).count();
            assert_eq!(n(format!("<{e}>")) + n(format!("<{e} ")), n(format!("</{e}>")), "{e}");
        }
        let mut o = options(false);
        o.exe = "/opt/a\nb".into();
        assert!(plist(&o, Path::new("/"), Path::new("/l")).is_err());
    }

    #[test]
    fn what_was_registered_is_found_again() {
        let o = options(true);
        assert_eq!(registered(&text(true)), Registered { home: o.home, account: o.account });
        let o = InstallOptions { home: None, ..options(false) };
        let t = plist(&o, Path::new("/Users/x"), Path::new("/l")).unwrap();
        assert_eq!(registered(&t), Registered::default());
    }

    #[test]
    fn a_session_without_a_desktop_is_marked_once() {
        let t = text(false);
        let b = for_session(&t, true);
        assert!(b.contains("<string>Background</string>\n</dict>\n</plist>\n"));
        assert_eq!(for_session(&b, true), b);
        assert_eq!(for_session(&b, false), t);
    }

    const PRINT: &str = "gui/501/io.github.shuhimer.healix = {
\tactive count = 1
\tpath = /Users/홍 길동/Library/LaunchAgents/io.github.shuhimer.healix.plist
\ttype = LaunchAgent
\tstate = running

\tprogram = /usr/local/bin/healix
\targuments = {
\t\t/usr/local/bin/healix
\t\tservice
\t}

\tdefault environment = {
\t\tPATH => /usr/bin:/bin:/usr/sbin:/sbin
\t}

\tpid = 4242
\tlast exit code = (never exited)

\tspawn type = interactive (4)
\tendpoints = {
\t\t\"x\" = {
\t\t\tstate = active
\t\t\tpid = 1
\t\t}
\t}
}";

    #[test]
    fn output_of_launchctl_is_read() {
        let j = parse_job(PRINT);
        assert_eq!(j, Job { state: "running".into(), pid: Some(4242), last_exit: None });
        assert_eq!(j.describe(), "running, process 4242");
        let gone = PRINT.replace("state = running", "state = spawn scheduled").replace("\tpid = 4242\n", "");
        let j = parse_job(&gone.replace("(never exited)", "78: EX_CONFIG"));
        assert_eq!(j.describe(), "spawn scheduled, last exit: 78: EX_CONFIG");
        assert!(j.ended());
        assert!(!parse_job(&gone).ended());
        let killed = gone.replace("last exit code = (never exited)", "last terminating signal = Killed: 9");
        assert_eq!(parse_job(&killed).last_exit.as_deref(), Some("Killed: 9"));
        assert_eq!(parse_job(""), Job::default());
    }

    #[test]
    fn environment_files_are_read_like_those_of_systemd() {
        let v = environment("# comment\n; too\n\nA=1\n B = two words \nC=\"quo=ted\"\nD='\nnothing\n=x\nE F=1\nG=\n");
        let v: Vec<(&str, &str)> = v.iter().map(|(a, b)| (&**a, &**b)).collect();
        assert_eq!(v, [("A", "1"), ("B", "two words"), ("C", "quo=ted"), ("D", "'"), ("G", "")]);
    }

    /// A stand-in for launchctl that keeps its jobs in files. It checks the
    /// calls, not launchd: that is what the test in CI on macOS is for.
    #[cfg(unix)]
    mod with_a_stand_in {
        use super::*;
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        const SCRIPT: &str = r#"
d=$(dirname "$0"); verb=$1; echo "$*" >> "$d/calls"
case $verb in
print)
    case $2 in
    gui/501) [ -e "$d/desktop" ] || { echo "Domain does not support specified action" >&2; exit 125; } ;;
    *) f=$d/job.$(echo "$2" | tr / .)
       if [ -e "$f.ending" ]; then
           n=$(cat "$f.ending")
           if [ "$n" = 0 ]; then rm "$f" "$f.ending"; else echo $((n - 1)) > "$f.ending"; fi
       fi
       [ -e "$f" ] || { echo "Could not find service" >&2; exit 113; }
       if [ -e "$d/broken" ]; then echo "x = {"; echo "state = spawn scheduled"; echo "last exit code = 1"; echo "}"
       elif [ -e "$d/lazy" ]; then echo "x = {"; echo "state = not running"; echo "}"
       else echo "x = {"; echo "state = running"; echo "pid = 77"; echo "}"; fi ;;
    esac ;;
bootstrap)
    [ -e "$d/refuse" ] && { echo "Not privileged" >&2; exit 1; }
    if [ -e "$d/busy" ]; then rm "$d/busy"; echo "Input/output error" >&2; exit 5; fi
    case $2 in
    user/*) grep -q '<string>Background' "$3" || exit 5 ;;
    gui/*) if grep -q '<string>Background' "$3"; then exit 5; fi ;;
    esac
    touch "$d/job.$(echo "$2/io.github.shuhimer.healix" | tr / .)" ;;
bootout)
    f=$d/job.$(echo "$2" | tr / .)
    [ -e "$f" ] || exit 3
    [ -e "$d/deny" ] && { echo "Operation not permitted" >&2; exit 1; }
    [ -e "$f.ending" ] && { echo "Operation already in progress" >&2; exit 37; }
    if [ -e "$d/slow" ]; then
        code=$(cat "$d/slow"); rm "$d/slow"; echo 5 > "$f.ending"
        echo "Not yet" >&2; exit "$code"
    fi
    rm "$f" ;;
kickstart) rm -f "$d/lazy" ;;
enable) ;;
*) exit 64 ;;
esac
"#;

        struct Fake {
            dir: tempfile::TempDir,
            l: Launchd,
        }
        impl Fake {
            fn new(system: bool) -> Self {
                let dir = tempfile::Builder::new().prefix("launchd 한글 ").tempdir().unwrap();
                let at = |p: &str| dir.path().join(p);
                std::fs::write(at("launchctl"), SCRIPT).unwrap();
                let l = Launchd {
                    ctl: vec!["/bin/sh".into(), at("launchctl").into()],
                    system,
                    uid: 501,
                    plist: at("Library/LaunchAgents/x.plist"),
                    log: at("Library/Logs/x.log"),
                    settle: Duration::from_millis(150),
                    limit: Duration::from_secs(3),
                };
                Self { dir, l }
            }
            fn flag(&self, f: &str) {
                std::fs::write(self.dir.path().join(f), "").unwrap();
            }
            fn has(&self, f: &str) -> bool {
                self.dir.path().join(f).exists()
            }
            fn calls(&self, verb: &str) -> usize {
                let t = std::fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
                t.lines().filter(|l| l.starts_with(verb)).count()
            }
        }
        const GUI: &str = "job.gui.501.io.github.shuhimer.healix";
        const USER: &str = "job.user.501.io.github.shuhimer.healix";

        #[test]
        fn every_step_can_be_repeated() {
            let f = Fake::new(false);
            f.flag("desktop");
            assert!(f.l.start().is_err() && f.l.stop().is_err());
            f.l.uninstall().unwrap();
            f.l.install(&text(false), None, true).unwrap();
            assert!(f.has(GUI) && !f.has(USER));
            let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&f.l.plist), mode(&f.l.log)), (0o644, 0o600));
            // An upgrade ends the old process and waits for that.
            std::fs::write(f.dir.path().join("slow"), "36").unwrap();
            f.flag("busy");
            f.l.install(&text(false), None, true).unwrap();
            assert_eq!((f.calls("bootout"), f.calls("bootstrap")), (1, 3));
            f.l.start().unwrap();
            assert_eq!(f.calls("bootstrap"), 3, "it runs already");
            f.l.stop().unwrap();
            f.l.stop().unwrap();
            assert!(!f.has(GUI) && f.l.installed());
            f.flag("lazy");
            f.l.start().unwrap();
            assert_eq!(f.calls("kickstart"), 1);
            f.l.uninstall().unwrap();
            f.l.uninstall().unwrap();
            assert!(!f.has(GUI) && !f.l.installed() && !f.l.log.exists());
        }

        #[test]
        fn a_daemon_that_needs_time_to_end_gets_it() {
            for code in ["0", "5", "36", "37"] {
                let f = Fake::new(false);
                f.flag("desktop");
                f.l.install(&text(false), None, true).unwrap();
                std::fs::write(f.dir.path().join("slow"), code).unwrap();
                f.l.stop().unwrap();
                assert!(!f.has(GUI) && f.calls("bootout") == 1, "{code}");
            }
            let f = Fake::new(false);
            f.l.install(&text(false), None, true).unwrap();
            f.flag("deny");
            let e = f.l.stop().unwrap_err().to_string();
            assert!(e.contains("not permitted") && f.has(USER), "{e}");
        }

        #[test]
        fn it_follows_the_kind_of_session() {
            let f = Fake::new(false);
            f.l.install(&text(false), None, true).unwrap();
            assert!(f.has(USER) && !f.has(GUI));
            // Then somebody logs in at the desktop.
            f.flag("desktop");
            assert_eq!(f.l.loaded().unwrap().unwrap().0, "user/501");
            f.l.stop().unwrap();
            f.l.start().unwrap();
            assert!(f.has(GUI) && !f.has(USER));
        }

        #[test]
        fn failures_are_told() {
            let f = Fake::new(false);
            f.l.install(&text(false), None, false).unwrap();
            assert!(f.l.installed() && f.l.loaded().unwrap().is_none());
            f.flag("refuse");
            let e = f.l.start().unwrap_err().to_string();
            assert!(e.contains("bootstrap user/501") && e.contains("Not privileged"), "{e}");
            std::fs::remove_file(f.dir.path().join("refuse")).unwrap();
            f.flag("broken");
            std::fs::write(&f.l.log, "error: another daemon already uses it\n\n").unwrap();
            let e = f.l.start().unwrap_err().to_string();
            assert!(e.contains("last exit: 1") && e.contains("another daemon already uses it"), "{e}");
            assert!(!f.has(USER) && f.l.installed(), "launchd does not go on trying");
        }

        #[test]
        fn variables_from_files_reach_the_daemon() {
            let d = tempfile::tempdir().unwrap();
            std::fs::create_dir(d.path().join("config")).unwrap();
            std::fs::write(d.path().join("environment"), "A=1\nB=1\n").unwrap();
            std::fs::write(d.path().join("config/environment"), "B=2\n").unwrap();
            let c = daemon(Path::new("/x/healix"), d.path()).unwrap();
            let v: Vec<_> = c.get_envs().map(|(k, v)| (k.to_str().unwrap(), v.unwrap().to_str().unwrap())).collect();
            assert_eq!(v, [("A", "1"), ("B", "2")]);
            // Broken is not the same as missing, and the content is not told.
            std::fs::write(d.path().join("environment"), b"KEY=secret\xff").unwrap();
            let e = format!("{:#}", daemon(Path::new("/x/healix"), d.path()).unwrap_err());
            assert!(e.contains("/environment") && !e.contains("secret"), "{e}");
        }
    }
}
