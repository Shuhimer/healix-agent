//! Seatbelt, by the program `sandbox-exec` that comes with macOS. Apple calls
//! it deprecated but uses it itself, and there is nothing else for programs
//! that are not packaged as an app.
use super::{Resolved, Support};
use healix_core::i18n::Said;
use std::io;
use std::path::Path;

/// Not looked up in `PATH`, where somebody could have put another one.
const PROGRAM: &str = "/usr/bin/sandbox-exec";

/// What is not named is refused. Above all this leaves out the services by
/// which a program could have others started: launchd, `open`, Apple events.
const BASE: &str = r#"(version 1)
(deny default)
(allow process-exec)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow user-preference-read)
(allow sysctl-read)
(allow ipc-posix-sem)
(allow pseudo-tty)
(allow iokit-open (iokit-registry-entry-class "RootDomainUserClient"))
(allow mach-lookup
  (global-name "com.apple.PowerManagement.control")
  (global-name "com.apple.bsd.dirhelper")
  (global-name "com.apple.logd")
  (global-name "com.apple.system.logger")
  (global-name "com.apple.system.notification_center")
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.system.opendirectoryd.membership"))
(allow file-read*)
"#;

/// Of Unix sockets only the one that finds the address of a name. Of services
/// not `com.apple.SecurityServer`, which gives out what is in the Keychain.
/// Whether certificates are good is a matter of `trustd`.
const NETWORK: &str = r#"(allow system-socket)
(allow network-outbound (remote ip))
(allow network-inbound (local ip))
(allow network-bind (local ip))
(allow network-outbound (literal "/private/var/run/mDNSResponder"))
(allow mach-lookup
  (global-name "com.apple.SystemConfiguration.DNSConfiguration")
  (global-name "com.apple.SystemConfiguration.configd")
  (global-name "com.apple.networkd")
  (global-name "com.apple.ocspd")
  (global-name "com.apple.trustd.agent"))
"#;

/// What programs take for granted. Terminals are closed, or a command could read
/// what a person types elsewhere, or type there itself. Open are those that it
/// has made itself, and the one that it was given.
const DEVICES: &str = r#"(deny file-read-data file-write* file-ioctl (regex #"^/dev/(tty|cu|pty)"))
(allow file-write-data file-ioctl
  (literal "/dev/null") (literal "/dev/zero") (literal "/dev/random") (literal "/dev/urandom")
  (literal "/dev/dtracehelper"))
(allow file-read* file-read-data file-write* file-ioctl (literal "/dev/ptmx"))
(allow file-read* file-read-data file-write* file-ioctl (require-all (regex #"^/dev/ttys[0-9]+") (extension "com.apple.sandbox.pty")))
"#;

/// A path as a text of the profile.
fn quoted(p: &Path) -> String {
    format!("\"{}\"", p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""))
}

/// Whether a profile can name this path and surely mean it.
fn certain(p: &Path) -> bool {
    p.to_str().is_some_and(|s| !s.chars().any(char::is_control))
}

/// What fits a name in small and capital letters. Most disks here take both for
/// one, and only of what exists does the system say how it is written.
fn any_case(p: &Path) -> String {
    let one = |c: char| match c {
        c if c.is_ascii_alphabetic() => format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase()),
        c if c.is_ascii_alphanumeric() || "/_-".contains(c) => c.to_string(),
        // Also instead of a quotation mark, which would end the expression.
        '"' => ".".into(),
        c if c.is_ascii() => format!("[{}]", if "\\]^".contains(c) { format!("\\{c}") } else { c.into() }),
        // Written in one of several ways.
        _ => ".*".into(),
    };
    format!("(regex #\"^{}(/|$)\")", p.to_string_lossy().chars().map(one).collect::<String>())
}

/// The last rule that fits decides, so what forbids comes after what allows. But
/// `file-read*` does not take back what forbids `file-read-data`, although that is
/// a part of it: what opens something inside of a closed place names both.
fn profile(l: &Resolved, network: bool, tty: Option<&Path>) -> String {
    let mut out = BASE.to_string();
    let mut rule = |what: &str, p: &Path| out.push_str(&format!("({what} (subpath {}))\n", quoted(p)));
    for p in &l.no_read {
        rule("deny file-read-data", p);
        rule("deny process-exec", p);
    }
    for p in &l.read {
        rule("allow file-read* file-read-data process-exec", p);
    }
    for (root, _) in &l.write {
        rule("allow file-read* file-read-data file-write* process-exec", root);
    }
    for (root, except) in &l.write {
        for p in except {
            // Unless something else that is open lies in it.
            let opened: Vec<_> = l.write.iter().map(|(w, _)| w).filter(|w| w.starts_with(p) && *w != root).collect();
            rule("deny file-write*", p);
            for w in opened {
                rule("allow file-write*", w);
            }
        }
    }
    for root in l.write.iter().map(|(p, _)| p).chain(&l.read) {
        for p in l.no_read.iter().filter(|p| p.starts_with(root) && *p != root) {
            rule("deny file-read-data", p);
            rule("deny process-exec", p);
            for w in l.write.iter().map(|(w, _)| w).chain(&l.read).filter(|w| w.starts_with(p)) {
                rule("allow file-read* file-read-data process-exec", w);
            }
        }
    }
    // What contains something closed cannot be moved, or that would have
    // another name the next time.
    for (root, except) in &l.write {
        let mut above: Vec<&Path> = except.iter().flat_map(|p| p.ancestors().skip(1)).collect();
        above.retain(|d| d.starts_with(root));
        above.sort();
        above.dedup();
        for d in above {
            out.push_str(&format!("(deny file-write-unlink (literal {}))\n", quoted(d)));
        }
    }
    // Nor can what is open itself, or a link could take its place. Where
    // something open contains it, that is for who asks for these limits.
    let within = |p: &Path| l.write.iter().any(|(w, _)| w != p && p.starts_with(w));
    for (root, _) in l.write.iter().filter(|(p, _)| !within(p)) {
        out.push_str(&format!("(deny file-write-unlink (literal {}))\n", quoted(root)));
    }
    // What does not exist yet, or is a link, by every name that it could get.
    for p in l.write.iter().flat_map(|(_, except)| except) {
        if std::fs::symlink_metadata(p).map_or(true, |m| m.is_symlink()) {
            out.push_str(&format!("(deny file-write* {})\n", any_case(p)));
        }
    }
    out.push_str(DEVICES);
    for t in tty.into_iter().chain(tty.map(|_| Path::new("/dev/tty"))) {
        out.push_str(&format!("(allow file-read* file-read-data file-write* file-ioctl (literal {}))\n", quoted(t)));
    }
    if network {
        out.push_str(NETWORK);
    }
    out
}

pub fn wrap(l: &Resolved, network: bool, tty: Option<&Path>, argv: &[String]) -> io::Result<Vec<String>> {
    let names = l.write.iter().flat_map(|(p, except)| std::iter::once(p).chain(except));
    if let Some(p) = names.chain(&l.no_read).chain(&l.read).find(|p| !certain(p)) {
        return Err(io::Error::other(format!("{p:?} has characters that a profile cannot name")));
    }
    let mut v = vec![PROGRAM.into(), "-p".into(), profile(l, network, tty), "--".into()];
    v.extend(argv.iter().cloned());
    Ok(v)
}

fn write_probe(path: &Path) -> Vec<&std::ffi::OsStr> {
    ["/bin/sh", "-c", r#"(echo x > "$1") || exit 73"#, "probe"]
        .into_iter()
        .map(std::ffi::OsStr::new)
        .chain([path.as_os_str()])
        .collect()
}

/// It cannot be used within another sandbox, so it is tried.
pub fn probe() -> Result<Support, Said> {
    let none = Resolved { write: vec![], no_read: vec![], read: vec![] };
    let try_out = |args: &[&std::ffi::OsStr]| {
        let argv = wrap(&none, false, None, &[])?;
        std::process::Command::new(&argv[0]).args(&argv[1..]).args(args).stdin(std::process::Stdio::null()).output()
    };
    let fails = |why: String| Err(Said::new("e.sandbox_does_not_hold").with("why", why));
    match try_out(&["/bin/sh", "-c", "exit 0"].map(std::ffi::OsStr::new)) {
        Err(e) => return fails(format!("{PROGRAM}: {e}")),
        Ok(o) if !o.status.success() => return fails(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        Ok(_) => {}
    }
    // Pass the private probe path as data. Only the expected failed write counts.
    let dir = match tempfile::tempdir() {
        Ok(dir) => dir,
        Err(e) => return fails(e.to_string()),
    };
    let f = dir.path().join("check");
    let held =
        try_out(&write_probe(&f)).is_ok_and(|o| o.status.code() == Some(73)) && matches!(f.try_exists(), Ok(false));
    if !held {
        return fails("it was accepted without effect".into());
    }
    Ok(Support { means: "Seatbelt", signals: true, devices: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_path_is_a_separate_argument() {
        let path = Path::new("/tmp/someone's 작업/check");
        let argv = write_probe(path);
        assert_eq!(argv.last().copied(), Some(path.as_os_str()));
        assert_eq!(argv[2], write_probe(Path::new("/other"))[2]);
    }

    #[test]
    fn the_last_rule_forbids() {
        let l = Resolved {
            write: vec![("/w \"x".into(), vec!["/w \"x/keep".into()])],
            no_read: vec!["/own".into(), "/w \"x/hidden".into()],
            read: vec![],
        };
        let p = profile(&l, false, None);
        let at = |s: &str| p.find(s).unwrap_or_else(|| panic!("no {s} in {p}"));
        let allow = at(r#"(allow file-read* file-read-data file-write* process-exec (subpath "/w \"x"))"#);
        assert!(at(r#"(deny file-read-data (subpath "/own"))"#) < allow, "a directory of its own is inside");
        assert!(allow < at(r#"(deny file-write* (subpath "/w \"x/keep"))"#));
        assert!(allow < p.rfind(r#"(deny file-read-data (subpath "/w \"x/hidden"))"#).unwrap());
        assert!(p.contains(r#"(deny file-write-unlink (literal "/w \"x"))"#), "{p}");
        // A link cannot take the place of what is open.
        let two = [("/a", ""), ("/a/b", ""), ("/c", "")].map(|(p, _)| (p.into(), vec![]));
        let p2 = profile(&Resolved { write: two.into(), no_read: vec![], read: vec![] }, false, None);
        let kept = |d: &str| p2.contains(&format!("(deny file-write-unlink (literal \"{d}\"))"));
        assert!(kept("/a") && kept("/c") && !kept("/a/b"), "{p2}");
        // What opens again after something was closed names the data as well.
        for l in p.lines().skip_while(|l| !l.starts_with("(deny file-read-data")).filter(|l| l.contains("file-read*")) {
            assert!(l.contains("file-read-data"), "{l}");
        }
        assert!(!p.contains("network-outbound") && profile(&l, true, None).contains("network-outbound (remote ip)"));
        assert!(!profile(&l, true, None).contains("(allow network*)"), "sockets of other programs stay closed");
    }

    #[test]
    fn what_a_profile_cannot_name_is_refused() {
        let of = |w: &str, except: &str| Resolved {
            write: vec![(w.into(), vec![except.into()])],
            no_read: vec![],
            read: vec![],
        };
        let start = |l: &Resolved| wrap(l, false, None, &["true".into()]);
        assert!(start(&of("/w", "/w/.env")).is_ok());
        for (w, except) in [("/w", "/w/a\nb"), ("/w\n(allow default)", "/w/x"), ("/w", "/w/\u{7f}")] {
            assert!(start(&of(w, except)).is_err(), "{w:?} {except:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let l = Resolved { no_read: vec![std::ffi::OsStr::from_bytes(b"/w/\xff").into()], ..of("/w", "/w/x") };
            assert!(start(&l).is_err());
        }
        // Another spelling would be the same file once it exists.
        let p = profile(&of("/no such", "/no such/.Env"), false, None);
        assert!(
            p.contains(r#"(deny file-write* (regex #"^/[nN][oO][ ][sS][uU][cC][hH]/[.][eE][nN][vV](/|$)"))"#),
            "{p}"
        );
        assert_eq!(any_case(Path::new("/a\"]é")), r#"(regex #"^/[aA].[\]].*(/|$)")"#);
    }

    #[test]
    fn terminals_are_closed_but_for_its_own() {
        let l = Resolved { write: vec![], no_read: vec![], read: vec![] };
        let (without, with) = (profile(&l, true, None), profile(&l, true, Some(Path::new("/dev/ttys009"))));
        assert!(!without.contains("/dev/tty\"") && without.contains("(deny file-read-data file-write* file-ioctl"));
        let closed = with.find("(deny file-read-data file-write* file-ioctl").unwrap();
        for t in ["/dev/tty", "/dev/ttys009"] {
            assert!(with.find(&format!("file-ioctl (literal \"{t}\")")).is_some_and(|at| at > closed), "{with}");
        }
        assert!(!with.contains("SecurityServer"), "it would open the Keychain");
    }
}
