//! `sandbox` in the settings: which parts of that key of Claude Code exist
//! here, and what becomes of the others. What would only loosen the sandbox is
//! left out and noted. What would tighten it but does not exist here must be
//! corrected, or the person would rely on something that is not there.
use crate::settings::{OWN, expand_home};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// What a person has decided.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sandbox {
    pub enabled: bool,
    /// Run commands without it where there is none, instead of refusing them.
    pub optional: bool,
    pub allow_write: Vec<PathBuf>,
    /// Known places of credentials stay readable.
    pub credentials_readable: bool,
    pub tighter: Tighter,
}

/// What only takes something away, so that a project may say it too.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tighter {
    pub enabled: bool,
    pub deny_write: Vec<PathBuf>,
    pub deny_read: Vec<PathBuf>,
    /// Variables that commands do not get.
    pub hide_env: Vec<String>,
}

impl Tighter {
    pub fn add(&mut self, more: &Tighter) {
        fn join<T: Clone + PartialEq>(to: &mut Vec<T>, from: &[T]) {
            for x in from {
                if !to.contains(x) {
                    to.push(x.clone());
                }
            }
        }
        self.enabled |= more.enabled;
        join(&mut self.deny_write, &more.deny_write);
        join(&mut self.deny_read, &more.deny_read);
        join(&mut self.hide_env, &more.hide_env);
    }
}

/// What the preset `standard` of Claude Code closes, with the file in which it
/// keeps its own login. What programs need every day, such as `~/.npmrc` and
/// `~/.kube/config`, stays readable there and here.
const CREDENTIALS: [&str; 10] = [
    "~/.ssh",
    "~/.aws",
    "~/.config/gcloud",
    "~/.azure",
    "~/.okta",
    "~/.vault-token",
    "~/.terraform.d/credentials.tfrc.json",
    "~/.terraformrc",
    "~/.gnupg",
    "~/.claude/.credentials.json",
];

pub fn credential_places() -> Vec<PathBuf> {
    CREDENTIALS.iter().map(|p| expand_home(p)).collect()
}

/// As in the file. A value of the wrong type is an error, not an omission.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Raw {
    enabled: bool,
    fail_if_unavailable: Option<bool>,
    filesystem: Files,
    network: Map<String, Value>,
    credentials: Credentials,
    #[serde(flatten)]
    rest: Map<String, Value>,
}
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Files {
    allow_write: Vec<String>,
    deny_write: Vec<String>,
    deny_read: Vec<String>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Credentials {
    preset: Option<String>,
    files: Vec<Credential>,
    env_vars: Vec<Credential>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}
#[derive(Debug, Deserialize)]
struct Credential {
    #[serde(alias = "name")]
    path: String,
    mode: String,
}

/// Keys that loosen, or say how another program builds its sandbox.
const LOOSER: [&str; 12] = [
    "autoAllowBashIfSandboxed",
    "excludedCommands",
    "enableWeakerNestedSandbox",
    "enableWeakerNetworkIsolation",
    "allowAppleEvents",
    "allowNestedUserNamespaces",
    "allowNewRepositories",
    "bwrapPath",
    "socatPath",
    "ignoreViolations",
    "ripgrep",
    "allowUnsandboxedCommands",
];

fn off(v: &Value) -> bool {
    v.is_null() || *v == false || v.as_array().is_some_and(Vec::is_empty)
}

/// A path as these lists write it. Relative ones start at `base`.
fn place(p: &str, base: Option<&Path>) -> Result<PathBuf, String> {
    let t = p.strip_suffix("/**").unwrap_or(p);
    let t = if t.trim_matches('/').is_empty() && t.starts_with('/') { "/" } else { t.trim_end_matches('/') };
    let path = if t == "~" {
        expand_home("~/")
    } else if t.starts_with("//") {
        PathBuf::from(&t[1..])
    } else {
        expand_home(t)
    };
    let path = match base {
        Some(b) if !path.is_absolute() && !t.is_empty() && !t.starts_with('/') => b.join(path),
        _ => path,
    };
    if t.contains(['*', '?']) || t.contains('[') && !path.exists() {
        return Err(format!("{p:?} has wildcards, of which only /** at the end works; name the directory"));
    }
    if t.is_empty() || !path.is_absolute() && !t.starts_with('/') {
        return Err(format!("{p:?} must be absolute or begin with ~/"));
    }
    Ok(path)
}

/// The part that only takes away, and what could not be understood of it.
fn tighter(raw: &Raw, base: Option<&Path>) -> (Tighter, Vec<String>) {
    let mut bad = vec![];
    let mut all = |key: &str, l: &mut dyn Iterator<Item = &String>| -> Vec<PathBuf> {
        l.filter_map(|p| place(p, base).map_err(|e| bad.push(format!("sandbox.{key}: {e}"))).ok()).collect()
    };
    let deny_write = all("filesystem.denyWrite", &mut raw.filesystem.deny_write.iter());
    let mut deny_read = all("filesystem.denyRead", &mut raw.filesystem.deny_read.iter());
    // `mask` shows something else instead of the value. Not showing it is more.
    deny_read.extend(all("credentials.files", &mut raw.credentials.files.iter().map(|c| &c.path)));
    let hide_env = raw.credentials.env_vars.iter().map(|c| c.path.clone()).collect();
    for c in raw.credentials.files.iter().chain(&raw.credentials.env_vars) {
        if !matches!(c.mode.as_str(), "deny" | "mask") {
            bad.push(format!("sandbox.credentials: unknown mode {:?}", c.mode));
        }
    }
    (Tighter { enabled: raw.enabled, deny_write, deny_read, hide_env }, bad)
}

/// The settings of the person, with notes and what must be corrected.
/// `network`: whether commands have one, which is a setting of our own.
pub(crate) fn read(raw: Raw, network: bool) -> (Sandbox, Vec<String>, Vec<String>) {
    let (tighter, mut problems) = tighter(&raw, None);
    let mut notes = vec![];
    let mut s = Sandbox {
        enabled: raw.enabled,
        optional: raw.fail_if_unavailable == Some(false),
        credentials_readable: raw.credentials.preset.as_deref() == Some("none"),
        tighter,
        ..Default::default()
    };
    for p in &raw.filesystem.allow_write {
        match place(p, None) {
            Ok(p) => s.allow_write.push(p),
            Err(e) => notes.push(format!("sandbox.filesystem.allowWrite: {e}; it has no effect")),
        }
    }
    if let Some(p) = raw.credentials.preset.as_deref().filter(|p| !matches!(*p, "standard" | "none")) {
        problems.push(format!("sandbox.credentials.preset: unknown value {p:?}"));
    }
    let stricter = |k: &str| format!("sandbox.{k} has no effect here; the sandbox stays stricter");
    let missing = |k: &str| format!("sandbox.{k} does not exist here; remove it, so that nobody relies on it");
    for (k, _) in raw.rest.iter().filter(|(_, v)| !off(v)) {
        if LOOSER.contains(&k.as_str()) { notes.push(stricter(k)) } else { problems.push(missing(k)) }
    }
    for (k, _) in raw.filesystem.rest.iter().filter(|(_, v)| !off(v)) {
        let k = format!("filesystem.{k}");
        if matches!(k.as_str(), "filesystem.allowRead" | "filesystem.disabled" | "filesystem.allowManagedReadPathsOnly")
        {
            notes.push(stricter(&k))
        } else {
            problems.push(missing(&k))
        }
    }
    for (k, v) in &raw.network {
        let looser = matches!(k.as_str(), "allowUnixSockets" | "allowAllUnixSockets" | "allowMachLookup");
        let binding = k == "allowLocalBinding";
        // Without a network nothing can be looser than somebody thinks.
        if network && !looser && (!off(v) || k == "allowedDomains") && !(binding && *v == true)
            || network && binding && *v == false
        {
            problems.push(format!(
                "sandbox.network.{k} does not exist here: {OWN}.execution.sandbox_network opens the whole network; \
                 remove one of them"
            ));
        } else if !off(v) {
            notes.push(format!(
                "sandbox.network.{k} has no effect here; {OWN}.execution.sandbox_network opens the network as a whole"
            ));
        }
    }
    for (k, _) in raw.credentials.rest.iter().filter(|(_, v)| !off(v)) {
        let k = format!("credentials.{k}");
        // They say how masked values are given out, which does not happen.
        if matches!(k.as_str(), "credentials.allowPlaintextInject" | "credentials.awsPairs" | "credentials.sigv4") {
            notes.push(format!("sandbox.{k} has no effect here"))
        } else {
            problems.push(missing(&k))
        }
    }
    (s, notes, problems)
}

/// What a settings file of a project adds, and what it says in vain. It can
/// switch the sandbox on and close more, nothing else.
pub fn of_project(src: &str, root: &Path) -> Result<(Tighter, Vec<String>), String> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct P {
        sandbox: Raw,
    }
    let src = src.trim_start_matches('\u{feff}');
    let p: P = serde_json::from_str(if src.trim().is_empty() { "{}" } else { src }).map_err(|e| e.to_string())?;
    let (t, bad) = tighter(&p.sandbox, Some(root));
    if t.enabled && !bad.is_empty() {
        return Err(bad.join("; "));
    }
    let r = &p.sandbox;
    let more = [("", &r.rest), ("filesystem.", &r.filesystem.rest), ("network.", &r.network)];
    let vain =
        more.into_iter().flat_map(|(at, m)| m.iter().filter(|(_, v)| !off(v)).map(move |(k, _)| format!("{at}{k}")));
    let mut vain: Vec<String> = vain.collect();
    if !r.filesystem.allow_write.is_empty() {
        vain.push("filesystem.allowWrite".into());
    }
    Ok((t, vain))
}

/// What can be taken over from the settings of Claude Code: what only
/// tightens, what loosens, and the names of the rest.
pub(crate) fn import(v: &Value) -> (Value, Value, Vec<String>) {
    let (mut tight, mut loose, mut left) = (json!({}), json!({}), vec![]);
    if v["enabled"] != true {
        return (tight, loose, left);
    }
    tight["enabled"] = json!(true);
    for (k, v) in v.as_object().into_iter().flatten() {
        let inner = |f: &mut dyn FnMut(&str, &Value) -> bool| -> Vec<String> {
            let parts = v.as_object().into_iter().flatten().filter(|(_, v)| !off(v));
            parts.filter(|(n, v)| !f(n, v)).map(|(n, _)| format!("sandbox.{k}.{n}")).collect()
        };
        match k.as_str() {
            "enabled" => {}
            "allowUnsandboxedCommands" if *v == false => {}
            "failIfUnavailable" if *v == true => {}
            "filesystem" => left.extend(inner(&mut |n, list| {
                let usable = |p: &&Value| p.as_str().is_some_and(|p| place(p, None).is_ok());
                let all: Vec<&Value> = list.as_array().into_iter().flatten().collect();
                let kept: Vec<&Value> = all.iter().copied().filter(usable).collect();
                let to = match n {
                    "allowWrite" => &mut loose,
                    "denyRead" | "denyWrite" => &mut tight,
                    _ => return false,
                };
                if !kept.is_empty() {
                    to["filesystem"][n] = json!(kept);
                }
                kept.len() == all.len()
            })),
            "credentials" => left.extend(inner(&mut |n, list| {
                if n == "preset" && list == "standard" {
                    return true;
                }
                if !matches!(n, "files" | "envVars") {
                    return false;
                }
                let usable = |c: &&Value| {
                    serde_json::from_value::<Credential>((*c).clone()).is_ok_and(|c| {
                        matches!(c.mode.as_str(), "deny" | "mask") && (n == "envVars" || place(&c.path, None).is_ok())
                    })
                };
                let all: Vec<&Value> = list.as_array().into_iter().flatten().collect();
                let kept: Vec<&Value> = all.iter().copied().filter(usable).collect();
                if !kept.is_empty() {
                    tight["credentials"][n] = json!(kept);
                }
                kept.len() == all.len()
            })),
            "network" => left.extend(inner(&mut |_, _| false)),
            _ if off(v) && k != "failIfUnavailable" => {}
            _ => left.push(format!("sandbox.{k}")),
        }
    }
    (tight, loose, left)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(v: Value, network: bool) -> (Sandbox, Vec<String>, Vec<String>) {
        read(serde_json::from_value(v).unwrap(), network)
    }

    #[test]
    fn it_refuses_unless_somebody_says_otherwise() {
        let (s, n, p) = person(json!({"enabled": true}), false);
        assert!(s.enabled && !s.optional && !s.credentials_readable && n.is_empty() && p.is_empty());
        assert!(person(json!({"enabled": true, "failIfUnavailable": false}), false).0.optional);
        assert!(!person(json!({"enabled": true, "failIfUnavailable": true}), false).0.optional);
        assert!(serde_json::from_value::<Raw>(json!({"enabled": "true"})).is_err(), "not taken for no");
        assert!(serde_json::from_value::<Raw>(json!({"filesystem": {"denyRead": "/x"}})).is_err());
    }

    #[test]
    fn what_loosens_is_noted_and_what_protects_must_be_corrected() {
        for (v, network, notes, problems) in [
            (json!({"excludedCommands": ["docker *"], "autoAllowBashIfSandboxed": true}), false, 2, 0),
            (json!({"allowUnsandboxedCommands": false, "autoAllowBashIfSandboxed": false}), false, 0, 0),
            (json!({"filesystem": {"allowRead": ["~/x"], "disabled": true}}), false, 2, 0),
            (json!({"filesystem": {"ask": {"write": ["/x"]}}}), false, 0, 1),
            (json!({"filesystem": {"denyRead": ["/srv/**/*.pem"], "denyWrite": ["rel"]}}), false, 0, 2),
            (json!({"filesystem": {"allowWrite": ["/srv/*", "rel", "/ok/**"]}}), false, 2, 0),
            (json!({"network": {"allowedDomains": ["a.example"], "strictAllowlist": true}}), false, 2, 0),
            (json!({"network": {"allowedDomains": ["a.example"], "strictAllowlist": true}}), true, 0, 2),
            (json!({"network": {"allowedDomains": []}}), true, 0, 1),
            (json!({"network": {"allowLocalBinding": false}}), true, 0, 1),
            (json!({"network": {"allowLocalBinding": true, "allowAllUnixSockets": true}}), true, 2, 0),
            (json!({"credentials": {"preset": "paranoid"}}), false, 0, 1),
            (json!({"credentials": {"files": [{"path": "~/.pgpass", "mode": "hide"}]}}), false, 0, 1),
            (json!({"somethingNew": true}), false, 0, 1),
        ] {
            let (_, n, p) = person(v.clone(), network);
            assert_eq!((n.len(), p.len()), (notes, problems), "{v}: {n:?} {p:?}");
        }
    }

    #[test]
    fn paths_are_written_as_there() {
        for (p, want) in [("/a/b/", "/a/b"), ("//a/b", "/a/b"), ("/a/**", "/a"), ("/", "/"), ("/a/{x,y}", "/a/{x,y}")] {
            assert_eq!(place(p, None), Ok(want.into()));
        }
        assert_eq!(place("~/.pgpass", None), Ok(expand_home("~/.pgpass")));
        assert_eq!(place("~", None), Ok(expand_home("~/")));
        for p in ["", "x", "./x", "/a/*", "/no/such/[x]", "**"] {
            assert!(place(p, None).is_err(), "{p}");
        }
        assert!(place("", Some(Path::new("/p"))).is_err());
        assert!(place("./x/", Some(Path::new("/p"))).unwrap().ends_with("p/./x"));
    }

    #[test]
    fn a_project_can_only_tighten() {
        let root = if cfg!(windows) { Path::new("C:\\p") } else { Path::new("/p") };
        let all = json!({"sandbox": {"enabled": false, "failIfUnavailable": false, "excludedCommands": ["x"],
            "filesystem": {"allowWrite": ["/"], "denyRead": [".env"], "denyWrite": ["conf"]},
            "credentials": {"preset": "none", "envVars": [{"name": "TOKEN", "mode": "deny"}]},
            "network": {"allowedDomains": ["*"]}}});
        let (t, vain) = of_project(&all.to_string(), root).unwrap();
        assert_eq!((t.deny_read, t.deny_write, t.enabled), (vec![root.join(".env")], vec![root.join("conf")], false));
        assert_eq!((t.hide_env, vain.len()), (vec!["TOKEN".into()], 3));
        assert!(of_project(r#"{"sandbox": {"enabled": true}}"#, root).unwrap().0.enabled);
        assert!(of_project(r#"{"sandbox": {"enabled": "yes"}}"#, root).is_err());
        assert!(of_project(r#"{"sandbox": {"enabled": true, "filesystem": {"denyRead": ["*.pem"]}}}"#, root).is_err());
        assert_eq!(of_project("", root).unwrap().0, Tighter::default());
        let mut sum = Tighter { deny_read: vec!["/a".into()], enabled: true, ..Default::default() };
        sum.add(&Tighter { deny_read: vec!["/a".into(), "/b".into()], ..Default::default() });
        assert!(sum.enabled && sum.deny_read.len() == 2);
    }

    #[test]
    fn what_is_taken_over_works_without_correction() {
        let v = json!({"enabled": true, "failIfUnavailable": false, "autoAllowBashIfSandboxed": true,
            "excludedCommands": [], "allowUnsandboxedCommands": false,
            "filesystem": {"allowWrite": ["/tmp/build", "rel"], "denyRead": ["~/.pgpass", "/x/*.pem"], "ask": {}},
            "network": {"allowedDomains": ["github.com"]},
            "credentials": {"preset": "standard", "files": [{"path": "~/a", "mode": "mask", "injectHosts": ["h"]}]}});
        let (tight, loose, left) = import(&v);
        assert_eq!(loose, json!({"filesystem": {"allowWrite": ["/tmp/build"]}}));
        assert_eq!(tight["filesystem"], json!({"denyRead": ["~/.pgpass"]}));
        for k in ["failIfUnavailable", "autoAllow", "allowWrite", "denyRead", "ask", "allowedDomains"] {
            assert!(left.iter().any(|l| l.contains(k)), "{k}: {left:?}");
        }
        assert_eq!(left.len(), 6, "{left:?}");
        let (s, notes, problems) = person(tight, false);
        assert!(s.enabled && notes.is_empty() && problems.is_empty(), "{notes:?} {problems:?}");
        assert_eq!(import(&json!({"enabled": false, "ripgrep": {"x": 1}})), (json!({}), json!({}), vec![]));
    }
}
