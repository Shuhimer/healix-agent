//! The installation scripts with a stand-in for the program, which writes down
//! how it is called and keeps what runs in files.
use std::path::{Path, PathBuf};
use std::process::Command;

const PROGRAM: &str = r#"#!/bin/sh
s=$STATE
case "$*" in
version) echo healix; exit 0 ;;
"daemon status") [ -e "$s/daemon" ] || [ -e "$s/service" ]; exit ;;
"service status --daemon") [ -e "$s/service" ]; exit ;;
"service status --system --daemon") [ -e "$s/shared" ]; exit ;;
"service status --system") [ -e "$s/machine" ]; exit ;;
esac
echo "$*" >> "$s/calls"
if [ -e "$s/fail" ] && [ "$*" = "$(cat "$s/fail")" ]; then echo "refused" >&2; exit 7; fi
case "$*" in
"daemon stop") rm -f "$s/daemon" "$s/service" ;;
"daemon start") touch "$s/daemon" ;;
"service stop --system" | "service uninstall --system") rm -f "$s/machine" ;;
"service start --system" | "service install --system") touch "$s/machine" ;;
"service start" | "service install") [ -e "$s/daemon" ] && exit 1; touch "$s/service" ;;
"service uninstall") rm -f "$s/service" ;;
esac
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
        for d in ["archive", "home", "state"] {
            std::fs::create_dir_all(p.at(d)).unwrap();
        }
        for s in ["install.sh", "uninstall.sh"] {
            std::fs::copy(crate::root().join("scripts").join(s), p.at("archive").join(s)).unwrap();
        }
        let exe = p.at("archive/healix");
        std::fs::write(&exe, PROGRAM).unwrap();
        std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        // Twice, so that there is one to go back to.
        for _ in 0..2 {
            assert_eq!(p.install(&[]), (0, vec![]));
        }
        p
    }
    fn at(&self, f: &str) -> PathBuf {
        self.0.join(f)
    }
    fn runs(&self, what: &str) -> &Self {
        std::fs::write(self.at("state").join(what), "").unwrap();
        self
    }
    fn is(&self, what: &str) -> bool {
        self.at("state").join(what).exists()
    }
    fn script(&self, name: &str, args: &[&str], home: Option<&Path>) -> (i32, String) {
        let mut c = Command::new("/bin/sh");
        c.arg(self.at("archive").join(name)).args(args).arg("--prefix").arg(self.at("prefix"));
        for v in ["HEALIX_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "HOME"] {
            c.env_remove(v);
        }
        c.envs(home.map(|h| ("HOME", h)));
        let o = c.env("STATE", self.at("state")).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        (o.status.code().unwrap_or(-1), text)
    }
    /// Exit status, and what the program was told to do.
    fn install(&self, args: &[&str]) -> (i32, Vec<String>) {
        let calls = self.at("state/calls");
        let _ = std::fs::remove_file(&calls);
        let code = self.script("install.sh", args, Some(&self.at("home"))).0;
        let calls = std::fs::read_to_string(calls).unwrap_or_default();
        (code, calls.lines().map(String::from).collect())
    }
}
fn told(code: i32, calls: &[&str]) -> (i32, Vec<String>) {
    (code, calls.iter().map(ToString::to_string).collect())
}

#[test]
fn an_upgrade_leaves_running_what_ran() {
    let p = Place::new("upgrade");
    for how in [&[][..], &["--rollback"]] {
        assert_eq!(p.install(how), told(0, &[]), "nothing ran");
        p.runs("daemon");
        assert_eq!(p.install(how), told(0, &["daemon stop", "daemon start"]));
        std::fs::remove_file(p.at("state/daemon")).unwrap();
        p.runs("service");
        assert_eq!(p.install(how), told(0, &["daemon stop", "service start"]));
        // The service does not start any more: better a daemon without it.
        std::fs::write(p.at("state/fail"), "service start").unwrap();
        assert_eq!(p.install(how), told(0, &["daemon stop", "service start", "daemon start"]));
        assert!(p.is("daemon"));
        for f in ["fail", "daemon"] {
            std::fs::remove_file(p.at("state").join(f)).unwrap();
        }
        // A daemon of the machine's service has another program.
        p.runs("daemon").runs("shared");
        assert_eq!(p.install(how), told(0, &[]));
        for f in ["shared", "daemon"] {
            std::fs::remove_file(p.at("state").join(f)).unwrap();
        }
    }
}

#[test]
fn registering_a_service_never_ends_without_a_daemon() {
    let p = Place::new("service");
    assert_eq!(p.install(&["--service"]), told(0, &["service install"]));
    assert_eq!(p.install(&["--service"]), told(0, &["daemon stop", "service install"]));
    std::fs::remove_file(p.at("state/service")).unwrap();
    p.runs("daemon");
    assert_eq!(p.install(&["--service"]), told(0, &["daemon stop", "service install"]));
    assert!(p.is("service") && !p.is("daemon"));

    std::fs::write(p.at("state/fail"), "service install").unwrap();
    assert_eq!(p.install(&["--service"]), told(7, &["daemon stop", "service install", "service start"]));
    assert!(p.is("service"));
    std::fs::remove_file(p.at("state/service")).unwrap();
    p.runs("daemon");
    assert_eq!(p.install(&["--service"]), told(7, &["daemon stop", "service install", "daemon start"]));
    assert!(p.is("daemon"));
    std::fs::remove_file(p.at("state/daemon")).unwrap();
    assert_eq!(p.install(&["--service"]), told(7, &["service install"]), "nothing ran before");

    // Going back is not a time to register anything.
    p.runs("daemon");
    assert_eq!(p.install(&["--service", "--rollback"]), told(0, &["daemon stop", "daemon start"]));
}

#[test]
fn for_the_machine_only_its_service_is_touched() {
    let p = Place::new("system");
    // The daemon of whoever called sudo.
    p.runs("daemon");
    for how in [&["--system"][..], &["--system", "--rollback"]] {
        assert_eq!(p.install(how), told(0, &[]));
        p.runs("machine");
        assert_eq!(p.install(how), told(0, &["service stop --system", "service start --system"]));
        std::fs::remove_file(p.at("state/machine")).unwrap();
    }
    p.runs("machine");
    let install = ["--system", "--service"];
    assert_eq!(p.install(&install), told(0, &["service stop --system", "service install --system"]));
    std::fs::write(p.at("state/fail"), "service install --system").unwrap();
    let all = ["service stop --system", "service install --system", "service start --system"];
    assert_eq!(p.install(&install), told(7, &all));
    std::fs::write(p.at("state/fail"), "service start --system").unwrap();
    assert_ne!(p.install(&["--system"]).0, 0, "a service that stays off is an error");
    assert!(p.is("daemon"));
    let (code, _) = p.script("uninstall.sh", &["--system", "--purge"], Some(&p.at("home")));
    assert!(code == 0 && p.is("daemon"));
}

#[test]
fn purging_deletes_exactly_the_directory_of_healix() {
    let p = Place::new("purge");
    let home = p.at("home");
    std::fs::create_dir_all(home.join(".healix/data")).unwrap();
    std::fs::write(home.join("mine"), "").unwrap();
    let (code, t) = p.script("uninstall.sh", &[], Some(&home));
    assert!(code == 0 && t.contains("kept") && home.join(".healix/data").exists(), "{t}");
    for none in [None, Some(Path::new("")), Some(Path::new("relative"))] {
        let (code, t) = p.script("uninstall.sh", &["--purge"], none);
        assert!(code != 0 && t.contains("HOME is not set"), "{t}");
    }
    // Of the machine: not that of whoever called sudo.
    p.script("uninstall.sh", &["--system", "--purge"], Some(&home));
    assert!(home.join(".healix").exists());
    let (code, t) = p.script("uninstall.sh", &["--purge"], Some(&home));
    assert!(code == 0 && t.contains("deleted"), "{t}");
    assert!(!home.join(".healix").exists() && home.join("mine").exists());

    // Named outright, but it is the home directory itself.
    std::fs::create_dir_all(home.join("data")).unwrap();
    std::fs::write(home.join("data/healix.db"), "").unwrap();
    let mut c = Command::new("/bin/sh");
    c.arg(p.at("archive/uninstall.sh")).arg("--purge").arg("--prefix").arg(p.at("prefix"));
    assert!(c.env("HOME", &home).env("HEALIX_HOME", home.join(".")).status().unwrap().success());
    assert!(home.join("mine").exists());
}
