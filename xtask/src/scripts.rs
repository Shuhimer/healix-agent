//! The installation scripts with a stand-in for the program, which writes down
//! how it is called and keeps what runs in files.
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What runs: `daemon` without a service, `service` in this home, `elsewhere` a
/// service with another one, `machine` that of the machine, and `shared` if
/// that has this home. `VERSION` is `new`, or `old` for one that does not know
/// `--daemon`.
const PROGRAM: &str = r#"#!/bin/sh
s=$STATE v=VERSION
if [ $v = old ]; then case "$*" in *--daemon) exit 2 ;; esac; fi
case "$*" in
version) echo "healix $v"; exit 0 ;;
"daemon status") [ -e "$s/daemon" ] || [ -e "$s/service" ] || [ -e "$s/shared" ]; exit ;;
"service status") [ -e "$s/service" ] || [ -e "$s/elsewhere" ]; exit ;;
"service status --system --daemon") [ -e "$s/shared" ]; exit ;;
"service status --system") [ -e "$s/machine" ]; exit ;;
esac
echo "$*" >> "$s/calls"
if [ -e "$s/fail" ] && [ "$*" = "$(cat "$s/fail")" ]; then echo "refused" >&2; exit 7; fi
echo "done: $*"
case "$*" in
"daemon stop") rm "$s/daemon" ;;
"daemon start") touch "$s/daemon" ;;
"service stop --system" | "service uninstall --system") rm -f "$s/machine" ;;
"service start --system" | "service install --system") touch "$s/machine" ;;
"service stop") for f in service elsewhere; do if [ -e "$s/$f" ]; then /bin/mv "$s/$f" "$s/$f.off"; fi; done ;;
"service start") for f in service elsewhere; do if [ -e "$s/$f.off" ]; then /bin/mv "$s/$f.off" "$s/$f"; fi; done ;;
"service install") [ ! -e "$s/daemon" ] && touch "$s/service" ;;
"service uninstall") rm -f "$s/service" ;;
*) exit 2 ;;
esac
"#;

/// Fails if the file `mv` says so for this call.
const MV: &str = r#"#!/bin/sh
n=$(($(cat "$STATE/moves" 2>/dev/null || echo 0) + 1)); echo $n > "$STATE/moves"
if [ "$(cat "$STATE/mv" 2>/dev/null)" = $n ]; then echo "mv: no" >&2; exit 1; fi
exec /bin/mv "$@"
"#;

struct Place(PathBuf);
impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
impl Place {
    /// With a version that is installed already.
    fn new(name: &str) -> Self {
        let p = Self(std::env::temp_dir().join(format!("healix scripts {name} {}", std::process::id())));
        let _ = std::fs::remove_dir_all(&p.0);
        for d in ["archive", "home", "state", "bin"] {
            std::fs::create_dir_all(p.at(d)).unwrap();
        }
        for s in ["install.sh", "uninstall.sh"] {
            let t = std::fs::read_to_string(crate::root().join("scripts").join(s)).unwrap();
            // A test must not reach what is really on this machine.
            let t = t.replace("/var/lib/healix", &format!("'{}'", p.at("var/healix").display()));
            std::fs::write(p.at("archive").join(s), t).unwrap();
        }
        p.program("bin/mv", MV);
        p.archive("new");
        // Twice, so that there is one to go back to.
        for _ in 0..2 {
            assert_eq!(p.install(&[]), told(0, &[]));
        }
        p
    }
    fn at(&self, f: &str) -> PathBuf {
        self.0.join(f)
    }
    fn program(&self, at: &str, text: &str) {
        std::fs::write(self.at(at), text).unwrap();
        std::fs::set_permissions(self.at(at), PermissionsExt::from_mode(0o755)).unwrap();
    }
    fn archive(&self, version: &str) {
        self.program("archive/healix", &PROGRAM.replace("VERSION", version));
    }
    fn state(&self, f: &str) -> PathBuf {
        self.at("state").join(f)
    }
    /// Exactly this runs, and this call fails.
    fn given(&self, what: &[&str], fail: &str) -> &Self {
        std::fs::remove_dir_all(self.at("state")).unwrap();
        std::fs::create_dir(self.at("state")).unwrap();
        for w in what {
            std::fs::write(self.state(w), "").unwrap();
        }
        std::fs::write(self.state("fail"), fail).unwrap();
        self
    }
    fn runs(&self, what: &str) -> bool {
        self.state(what).exists()
    }
    fn command(&self, name: &str, args: &[&str]) -> Command {
        let mut c = Command::new("/bin/sh");
        c.arg(self.at("archive").join(name)).args(args).arg("--prefix").arg(self.at("prefix"));
        for v in ["HEALIX_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"] {
            c.env_remove(v);
        }
        let path = format!("{}:/usr/bin:/bin", self.at("bin").display());
        c.env("PATH", path).env("HOME", self.at("home")).env("STATE", self.at("state"));
        c
    }
    fn output(c: &mut Command) -> (i32, String) {
        let o = c.output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        (o.status.code().unwrap_or(-1), text)
    }
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.state("calls")).unwrap_or_default().lines().map(String::from).collect()
    }
    /// Exit status, and what the program was told to do.
    fn install(&self, args: &[&str]) -> (i32, Vec<String>) {
        for f in ["calls", "moves"] {
            let _ = std::fs::remove_file(self.state(f));
        }
        let (code, text) = Self::output(&mut self.command("install.sh", args));
        println!("{args:?}: {code}\n{text}");
        (code, self.calls())
    }
    fn installed(&self) -> String {
        let o = Command::new(self.at("prefix/bin/healix")).arg("version").env("STATE", self.at("state")).output();
        String::from_utf8(o.unwrap().stdout).unwrap().trim().into()
    }
}
fn told(code: i32, calls: &[&str]) -> (i32, Vec<String>) {
    (code, calls.iter().map(ToString::to_string).collect())
}

#[test]
fn an_upgrade_leaves_running_what_ran() {
    let p = Place::new("upgrade");
    for how in [&[][..], &["--rollback"]] {
        assert_eq!(p.given(&[], "").install(how), told(0, &[]), "nothing ran");
        assert_eq!(p.given(&["daemon"], "").install(how), told(0, &["daemon stop", "daemon start"]));
        assert_eq!(p.given(&["service"], "").install(how), told(0, &["service stop", "service start"]));
        assert!(p.runs("service"));
        // A daemon of the machine's service has another program.
        assert_eq!(p.given(&["shared", "machine"], "").install(how), told(0, &[]));
        // A service with another directory has the same program.
        let all = ["service stop", "daemon stop", "service start", "daemon start"];
        assert_eq!(p.given(&["elsewhere", "daemon"], "").install(how), told(0, &all));
        assert!(p.runs("elsewhere") && p.runs("daemon"));
        assert_eq!(p.given(&["elsewhere"], "").install(how), told(0, &["service stop", "service start"]));
        // The service does not start any more: better a daemon without it.
        let (code, calls) = p.given(&["service"], "service start").install(how);
        assert!(code == 0 && p.runs("daemon") && calls.last().unwrap() == "daemon start", "{calls:?}");
        // But one with another directory cannot be replaced like that.
        assert_eq!(p.given(&["elsewhere"], "service start").install(how).0, 1);
        assert!(!p.runs("daemon"));
    }
}

#[test]
fn registering_a_service_never_ends_without_a_daemon() {
    let p = Place::new("service");
    let how = ["--service"];
    assert_eq!(p.given(&[], "").install(&how), told(0, &["service install"]));
    assert_eq!(p.given(&["service"], "").install(&how), told(0, &["service stop", "service install"]));
    assert_eq!(p.given(&["daemon"], "").install(&how), told(0, &["daemon stop", "service install"]));
    assert!(p.runs("service") && !p.runs("daemon"));

    let bad = "service install";
    assert_eq!(p.given(&["service"], bad).install(&how), told(7, &["service stop", bad, "service start"]));
    assert!(p.runs("service"));
    assert_eq!(p.given(&["daemon"], bad).install(&how), told(7, &["daemon stop", bad, "daemon start"]));
    assert!(p.runs("daemon"));
    assert_eq!(p.given(&[], bad).install(&how), told(7, &[bad]), "nothing ran before");

    // Going back is not a time to register anything.
    let how = ["--service", "--rollback"];
    assert_eq!(p.given(&["daemon"], "").install(&how), told(0, &["daemon stop", "daemon start"]));
}

#[test]
fn for_the_machine_only_its_service_is_touched() {
    let p = Place::new("system");
    let (stop, start, install) = ("service stop --system", "service start --system", "service install --system");
    // The daemon is that of whoever called sudo.
    for how in [&["--system"][..], &["--system", "--rollback"]] {
        assert_eq!(p.given(&["daemon", "service"], "").install(how), told(0, &[]));
        assert_eq!(p.given(&["daemon", "machine"], "").install(how), told(0, &[stop, start]));
        assert_eq!(p.given(&["daemon", "machine"], start).install(how).0, 1, "one that stays off is an error");
        assert!(p.runs("daemon") && !p.calls().iter().any(|c| c.contains("daemon")));
    }
    let how = ["--system", "--service"];
    assert_eq!(p.given(&["machine"], "").install(&how), told(0, &[stop, install]));
    assert_eq!(p.given(&["machine"], install).install(&how), told(7, &[stop, install, start]));
    p.given(&["daemon"], "");
    let (code, _) = Place::output(&mut p.command("uninstall.sh", &["--system", "--purge"]));
    assert!(code == 0 && p.runs("daemon"));
}

#[test]
fn old_and_new_versions_help_each_other() {
    let p = Place::new("old");
    p.archive("old");
    p.install(&[]);
    p.archive("new");
    p.install(&[]);
    assert_eq!(p.installed(), "healix new");
    for version in ["healix old", "healix new", "healix old"] {
        assert_eq!(p.given(&["shared", "machine"], "").install(&["--rollback"]), told(0, &[]), "{version}");
        assert_eq!(p.installed(), version);
    }
    assert_eq!(p.given(&["service"], "").install(&["--rollback"]), told(0, &["service stop", "service start"]));
    assert!(p.runs("service"));
}

#[test]
fn a_failure_in_the_middle_leaves_a_program_that_runs() {
    let p = Place::new("middle");
    p.archive("old");
    p.install(&[]);
    p.archive("new");
    p.install(&[]);
    // Both moves before the third, which puts the replaced one away.
    for n in ["1", "2"] {
        p.given(&["daemon"], "");
        std::fs::write(p.state("mv"), n).unwrap();
        assert_eq!(p.install(&["--rollback"]), told(1, &["daemon stop", "daemon start"]), "{n}");
        assert_eq!(p.installed(), "healix new");
        assert!(p.at("prefix/lib/healix/healix.previous").exists() && p.runs("daemon"));
    }
    p.archive("old");
    p.given(&["service"], "");
    std::fs::write(p.state("mv"), "1").unwrap();
    assert_eq!(p.install(&[]), told(1, &["service stop", "service start"]));
    assert_eq!(p.installed(), "healix new");
}

#[test]
fn nobody_has_to_read_the_output() {
    let p = Place::new("pipe");
    for how in [&[][..], &["--rollback"], &["--service"]] {
        p.given(&["daemon"], "");
        let mut c = p.command("install.sh", how);
        let mut child = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        drop(child.stdout.take());
        drop(child.stderr.take());
        assert!(child.wait().unwrap().success(), "{how:?}");
        assert!(p.runs("daemon") || p.runs("service"), "{how:?}");
    }
}

#[test]
fn purging_deletes_exactly_the_directories_of_healix() {
    let p = Place::new("purge");
    let home = p.at("home");
    let purge = |f: &dyn Fn(&mut Command)| {
        let mut c = p.command("uninstall.sh", &["--purge"]);
        f(&mut c);
        let r = Place::output(&mut c);
        println!("{r:?}");
        r
    };
    let make = |d: &Path| {
        std::fs::create_dir_all(d.join("data")).unwrap();
        std::fs::write(d.join("data/healix.db"), "").unwrap();
    };
    make(&home.join(".healix"));
    std::fs::write(home.join("mine"), "").unwrap();
    let (code, t) = Place::output(&mut p.command("uninstall.sh", &[]));
    assert!(code == 0 && t.contains("kept") && home.join(".healix/data").exists(), "{t}");
    for none in [None, Some(""), Some("relative")] {
        let (code, t) = purge(&|c| {
            c.env_remove("HOME").envs(none.map(|h| ("HOME", h)));
        });
        assert!(code != 0 && t.contains("HOME is not set"), "{t}");
    }
    // Of the machine: not that of whoever called sudo.
    make(&p.at("var/healix"));
    let (code, _) = Place::output(&mut p.command("uninstall.sh", &["--system", "--purge"]));
    assert!(code == 0 && home.join(".healix").exists() && !p.at("var/healix").exists());

    // Relative paths do not count, for the program as well.
    make(&p.at("cwd/config/healix"));
    make(&home.join(".config/healix"));
    let (code, t) = purge(&|c| {
        c.env("XDG_CONFIG_HOME", "config").current_dir(p.at("cwd"));
    });
    assert!(code == 0 && t.contains("deleted"), "{t}");
    assert!(p.at("cwd/config/healix").exists());
    assert!(!home.join(".healix").exists() && !home.join(".config/healix").exists() && home.join("mine").exists());

    // A link goes together with what it leads to, if that is ours.
    make(&p.at("disk/data of healix"));
    symlink(p.at("disk/data of healix"), home.join(".healix")).unwrap();
    assert!(purge(&|_| ()).1.contains("deleted"));
    assert!(p.at("disk").exists() && !p.at("disk/data of healix").exists() && !home.join(".healix").is_symlink());
    std::fs::create_dir(p.at("disk/photos")).unwrap();
    symlink(p.at("disk/photos"), home.join(".healix")).unwrap();
    assert!(purge(&|_| ()).1.contains("does not look like"));
    assert!(p.at("disk/photos").exists());
    std::fs::remove_file(home.join(".healix")).unwrap();

    // Never the home directory or one around it, however it is named.
    make(&home);
    make(&p.0);
    symlink(&home, home.join(".healix")).unwrap();
    assert!(purge(&|_| ()).1.contains("no directory of its own"));
    for d in [home.clone(), home.join("."), home.join(".."), home.join(".healix"), "/".into()] {
        let (code, t) = purge(&|c| {
            c.env("HEALIX_HOME", &d);
        });
        assert!(code == 0 && t.contains("no directory of its own") && home.join("mine").exists(), "{d:?} {t}");
    }
}
