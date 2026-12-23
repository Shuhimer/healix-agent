//! The PowerShell scripts with a stand-in for the program, in a profile of
//! their own. The service manager is replaced by functions, so that neither a
//! real service nor PATH is touched.
use std::path::{Path, PathBuf};
use std::process::Command;

/// See `scripts.rs`. Windows has one service, which has another directory.
const PROGRAM: &str = r#"
use std::io::Write;
fn main() {
    let s = std::path::PathBuf::from(std::env::var("STATE").unwrap());
    let has = |f: &str| s.join(f).exists();
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a = a.join(" ");
    match &*a {
        "version" => return println!("healix"),
        "daemon status" => std::process::exit(if has("daemon") { 0 } else { 4 }),
        _ => {}
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(s.join("calls")).unwrap();
    writeln!(f, "{a}").unwrap();
    if std::fs::read_to_string(s.join("fail")).is_ok_and(|f| f == a) {
        eprintln!("refused");
        std::process::exit(7);
    }
    match &*a {
        "daemon start" => std::fs::write(s.join("daemon"), "").unwrap(),
        "daemon stop" => std::fs::remove_file(s.join("daemon")).unwrap(),
        // As the real one does for the same directory.
        "service install" if has("daemon") => std::process::exit(1),
        "service install" => std::fs::write(s.join("service"), "").unwrap(),
        "service uninstall" => std::fs::remove_file(s.join("service")).unwrap(),
        _ => std::process::exit(2),
    }
}
"#;

const MANAGER: &str = r#"
function Get-Service { [CmdletBinding()] param($Name)
    if (Test-Path -LiteralPath "$env:STATE\service") { [pscustomobject]@{ Status = 'Running' } }
    elseif (Test-Path -LiteralPath "$env:STATE\service.off") { [pscustomobject]@{ Status = 'Stopped' } }
}
function Stop-Service { [CmdletBinding()] param($Name)
    Add-Content -LiteralPath "$env:STATE\calls" -Value 'Stop-Service'
    Move-Item -LiteralPath "$env:STATE\service" -Destination "$env:STATE\service.off"
}
function Start-Service { [CmdletBinding()] param($Name)
    Add-Content -LiteralPath "$env:STATE\calls" -Value 'Start-Service'
    Move-Item -LiteralPath "$env:STATE\service.off" -Destination "$env:STATE\service"
}
"#;

struct Place(PathBuf);
impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
impl Place {
    fn new(name: &str) -> Self {
        let p = Self(std::env::temp_dir().join(format!("healix scripts {name} {}", std::process::id())));
        let _ = std::fs::remove_dir_all(&p.0);
        for d in ["archive", "profile", "roaming", "local", "machine", "programs", "state"] {
            std::fs::create_dir_all(p.at(d)).unwrap();
        }
        for s in ["install.ps1", "uninstall.ps1"] {
            std::fs::copy(crate::root().join("scripts").join(s), p.at("archive").join(s)).unwrap();
        }
        std::fs::write(p.at("program.rs"), PROGRAM).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let mut c = Command::new(rustc);
        c.args(["--edition", "2024", "-o"]).arg(p.at("archive/healix.exe")).arg(p.at("program.rs"));
        let o = c.output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        // Twice, so that there is one to go back to.
        for _ in 0..2 {
            assert_eq!(p.install("").0, 0);
        }
        p
    }
    fn at(&self, f: &str) -> PathBuf {
        self.0.join(f)
    }
    fn given(&self, what: &[&str], fail: &str) -> &Self {
        std::fs::remove_dir_all(self.at("state")).unwrap();
        std::fs::create_dir(self.at("state")).unwrap();
        for w in what {
            std::fs::write(self.at("state").join(w), "").unwrap();
        }
        std::fs::write(self.at("state/fail"), fail).unwrap();
        self
    }
    fn runs(&self, what: &str) -> bool {
        self.at("state").join(what).exists()
    }
    fn script(&self, name: &str, args: &str, home: Option<&Path>) -> (i32, String) {
        let quote = |p: PathBuf| format!("'{}'", p.display().to_string().replace('\'', "''"));
        let line = format!(
            "{MANAGER}\n& {} -NoPath -Prefix {} {args}\nexit $LASTEXITCODE",
            quote(self.at("archive").join(name)),
            quote(self.at("prefix"))
        );
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &line]);
        c.env_remove("PSModulePath").env_remove("HEALIX_HOME").envs(home.map(|h| ("HEALIX_HOME", h)));
        for (v, d) in [
            ("USERPROFILE", "profile"),
            ("APPDATA", "roaming"),
            ("LOCALAPPDATA", "local"),
            ("ProgramData", "machine"),
            ("ProgramFiles", "programs"),
            ("STATE", "state"),
        ] {
            c.env(v, self.at(d));
        }
        let o = c.output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        println!("{name} {args}: {:?}\n{text}", o.status);
        (o.status.code().unwrap_or(-1), text)
    }
    fn install(&self, args: &str) -> (i32, Vec<String>) {
        let code = self.script("install.ps1", args, None).0;
        let calls = std::fs::read_to_string(self.at("state/calls")).unwrap_or_default();
        (code, calls.lines().map(String::from).collect())
    }
}
fn told(code: i32, calls: &[&str]) -> (i32, Vec<String>) {
    (code, calls.iter().map(ToString::to_string).collect())
}

#[test]
fn an_upgrade_leaves_running_what_ran() {
    let p = Place::new("upgrade");
    for how in ["", "-Rollback"] {
        assert_eq!(p.given(&[], "").install(how), told(0, &[]));
        assert_eq!(p.given(&["daemon"], "").install(how), told(0, &["daemon stop", "daemon start"]));
        assert_eq!(p.given(&["service"], "").install(how), told(0, &["Stop-Service", "Start-Service"]));
        assert!(p.runs("service"));
    }
    // Registered first: it would refuse while the daemon runs.
    let bad = "service install";
    assert_eq!(p.given(&["service"], "").install("-Service"), told(0, &["Stop-Service", bad]));
    let (code, calls) = p.given(&["daemon"], "").install("-Service");
    assert!(code == 0 && calls[..2] == ["daemon stop", bad] && p.runs("service"), "{calls:?}");
    assert_eq!(p.given(&["daemon"], bad).install("-Service"), told(7, &["daemon stop", bad, "daemon start"]));
    assert!(p.runs("daemon"));
    assert_eq!(p.given(&["service"], bad).install("-Service"), told(7, &["Stop-Service", bad, "Start-Service"]));
    assert!(p.at("prefix/healix.exe").exists());
}

#[test]
fn purging_deletes_exactly_the_directories_of_healix() {
    let p = Place::new("purge");
    let make = |d: &Path| {
        std::fs::create_dir_all(d.join("data")).unwrap();
        std::fs::write(d.join("data/healix.db"), "").unwrap();
    };
    let (own, old, machine) = (p.at("profile/.healix"), p.at("roaming/healix"), p.at("machine/healix"));
    for d in [&own, &old, &machine] {
        make(d);
    }
    std::fs::write(p.at("profile/mine"), "").unwrap();
    for args in ["", "-System"] {
        let (code, t) = p.script("uninstall.ps1", args, None);
        assert!(code == 0 && t.contains("kept"), "{t}");
        assert!(own.exists() && old.exists() && machine.exists());
    }
    // Each only its own.
    assert_eq!(p.script("uninstall.ps1", "-System -Purge", None).0, 0);
    assert!(own.exists() && old.exists() && !machine.exists() && p.at("machine").exists());
    make(&machine);
    assert_eq!(p.script("uninstall.ps1", "-Purge", None).0, 0);
    assert!(!own.exists() && !old.exists() && machine.exists() && p.at("profile/mine").exists());

    // A junction goes together with what it leads to, if that is ours.
    let link = |to: &Path| {
        let o = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&own).arg(to).output().unwrap();
        assert!(o.status.success(), "{o:?}");
    };
    make(&p.at("disk/data of healix"));
    link(&p.at("disk/data of healix"));
    assert!(p.script("uninstall.ps1", "-Purge", None).1.contains("deleted"));
    assert!(p.at("disk").exists() && !p.at("disk/data of healix").exists() && own.symlink_metadata().is_err());
    std::fs::create_dir(p.at("disk/photos")).unwrap();
    link(&p.at("disk/photos"));
    p.script("uninstall.ps1", "-Purge", None);
    assert!(p.at("disk/photos").exists());
    std::fs::remove_dir(&own).unwrap();

    // Never the profile or a directory around it.
    make(&p.at("profile"));
    make(&p.0);
    link(&p.at("profile"));
    p.script("uninstall.ps1", "-Purge", None);
    for d in [p.at("profile"), p.at("profile/.."), own.clone()] {
        p.script("uninstall.ps1", "-Purge", Some(&d));
        assert!(p.at("profile/mine").exists() && p.at("profile/data/healix.db").exists(), "{d:?}");
    }
    // Before the rest is cleaned up, which must not follow it.
    std::fs::remove_dir(&own).unwrap();
}
