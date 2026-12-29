//! What a process has from the program that started it, compared between two
//! processes without telling a value. A daemon uses it before it makes room for
//! one that would be started somewhere else.
use crate::{brand, sha256_hex};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};

pub type Vars = BTreeMap<String, OsString>;

/// The variables of this process that are set to something. Windows does not
/// distinguish their case.
pub fn vars() -> Vars {
    let all = std::env::vars_os().filter(|(_, v)| !v.is_empty());
    let name = |n: OsString| n.into_string().ok().map(|n| if cfg!(windows) { n.to_uppercase() } else { n });
    all.filter_map(|(n, v)| Some((name(n)?, v))).collect()
}

/// Whether a variable has to be the same in both, also if only one has it:
/// it decides what HEALIX itself does, how it reaches others or where things are.
pub fn alike(name: &str) -> bool {
    if let Some(n) = name.strip_prefix(brand::ENV_PREFIX).and_then(|n| n.strip_prefix('_')) {
        // These mark a child, or are between the program and its launcher. The
        // home can also be given otherwise, and the directory itself is compared.
        let passing = n == brand::AGENT_CHILD_SUFFIX || n == "PROJECT_DIR" || n == "HOME";
        return !passing && !n.starts_with("NPM_") && !n.starts_with("TEST_");
    }
    const PROXIES: [&str; 4] = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];
    const PLACES: [&str; 9] = [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "CLAUDE_CONFIG_DIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ];
    PLACES.contains(&name) || PROXIES.iter().any(|p| p.eq_ignore_ascii_case(name))
}

/// Different in every terminal, and nothing that settings could mean.
const PASSING: [&str; 5] = ["PWD", "OLDPWD", "SHLVL", "_", "PATH"];

/// The names in `vars` that a text contains as a word, whatever way it has to
/// refer to a variable. Too many do no harm.
pub fn referred(text: &str, vars: &Vars) -> BTreeSet<String> {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let words = text.split(|c| !part(c));
    let words = words.map(|w| if cfg!(windows) { w.to_uppercase() } else { w.into() });
    words.filter(|w: &String| vars.contains_key(w) && !PASSING.contains(&w.as_str())).collect()
}

/// Stands for a value. Only who has the value can make it, and nobody can tell
/// from it which value that is without trying all: `key` is random, used once
/// and known to the two that compare.
pub fn mark(key: &str, name: &str, value: &OsStr) -> String {
    let mut text = format!("{key}\0{name}\0").into_bytes();
    text.extend(value.as_encoded_bytes());
    // Twice, so that nothing can be added to a text that is not known.
    sha256_hex(format!("{key}\0{}", sha256_hex(text)))
}

/// The directories in which programs are found.
pub fn places(vars: &Vars) -> BTreeSet<OsString> {
    let all = vars.get("PATH").map(|p| std::env::split_paths(p).collect::<Vec<_>>()).unwrap_or_default();
    // By components, so that a slash at the end does not count.
    all.iter()
        .map(|p| p.components().collect::<std::path::PathBuf>().into_os_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// What the other one tells of itself.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Told {
    /// The mark of each variable that was asked for, or that it has and that has
    /// to be the same. None if it is not set.
    pub vars: BTreeMap<String, Option<String>>,
    pub places: BTreeSet<String>,
}

/// More than anybody refers to.
const MOST: usize = 500;

/// Answer the question about `names`. `known` are the variables that are to be
/// compared by what this side knows itself. Of others nothing is told, whoever
/// asks. None if there are too many.
pub fn tell(key: &str, names: &[String], known: &BTreeSet<String>, vars: &Vars) -> Option<Told> {
    if names.len() > MOST {
        return None;
    }
    let own = vars.keys().filter(|n| alike(n));
    let all: BTreeSet<&String> = names.iter().chain(known).chain(own).collect();
    let marked = |n: &String| {
        let value = vars.get(n).filter(|_| alike(n) || known.contains(n));
        (n.clone(), value.map(|v| mark(key, n, v)))
    };
    let places = places(vars).iter().map(|p| mark(key, "PATH", p)).collect();
    Some(Told { vars: all.into_iter().map(marked).collect(), places })
}

/// The names of what `vars`, of which `names` were asked for, has and the other
/// one lacks or has otherwise. An answer that is missing counts as different.
pub fn missing(key: &str, names: &[String], vars: &Vars, told: &Told) -> Vec<String> {
    let differs = |n: &&String| {
        let (own, other) = (vars.get(*n).map(|v| mark(key, n, v)), told.vars.get(*n));
        let Some(other) = other else { return true };
        *other != own && (own.is_some() || alike(n))
    };
    let all: BTreeSet<&String> = names.iter().chain(told.vars.keys()).collect();
    let mut out: Vec<String> = all.into_iter().filter(differs).cloned().collect();
    if places(vars).iter().any(|p| !told.places.contains(&mark(key, "PATH", p))) {
        out.push("PATH".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(v: &[(&str, &str)]) -> Vars {
        v.iter().map(|(n, v)| (n.to_string(), v.into())).collect()
    }
    fn path(dirs: &[&str]) -> String {
        std::env::join_paths(dirs).unwrap().into_string().unwrap()
    }
    /// As a daemon and a program do it.
    fn compare(daemon: &[(&str, &str)], other: &[(&str, &str)], text: &str) -> Vec<String> {
        let (daemon, other) = (vars(daemon), vars(other));
        let own = daemon.keys().filter(|n| alike(n)).cloned();
        let names: Vec<String> = referred(text, &daemon).into_iter().chain(own).collect();
        let known = names.iter().cloned().collect();
        missing("k", &names, &daemon, &tell("k", &names, &known, &other).unwrap())
    }

    #[test]
    fn every_way_to_refer_to_a_variable_counts() {
        let all = [("A_KEY", "a"), ("B", "b"), ("HOME", "/h"), ("PWD", "/w"), ("KEY", "k")];
        for text in ["env:A_KEY", "Bearer $A_KEY", "${A_KEY:-x}", "%A_KEY%", "{\"allowedEnvVars\":[\"A_KEY\"]}"] {
            assert_eq!(referred(text, &vars(&all)).into_iter().collect::<Vec<_>>(), ["A_KEY"], "{text}");
        }
        assert!(referred("cd $PWD; echo $C_KEY", &vars(&all)).is_empty());
    }

    #[test]
    fn a_daemon_loses_nothing_that_it_has() {
        let none: Vec<String> = vec![];
        assert_eq!(compare(&[("K", "1")], &[("K", "1")], "env:K"), none);
        assert_eq!(compare(&[("K", "1")], &[("K", "2")], "env:K"), ["K"]);
        assert_eq!(compare(&[("K", "1")], &[], "env:K"), ["K"]);
        assert_eq!(compare(&[], &[("K", "1")], "env:K"), none, "more is no loss");
        assert_eq!(compare(&[("K", "1")], &[], "nothing"), none, "nobody refers to it");
        // These have to be the same in both directions.
        for n in ["HEALIX_CONFIG", "HEALIX_SOCKET", "https_proxy", "NO_PROXY", "HOME"] {
            assert_eq!(compare(&[(n, "1")], &[(n, "1")], ""), none);
            for (a, b) in [(&[(n, "1")][..], &[][..]), (&[], &[(n, "1")]), (&[(n, "1")], &[(n, "2")])] {
                assert_eq!(compare(a, b, ""), [n]);
            }
        }
        for n in
            ["HEALIX_AGENT_CHILD", "HEALIX_NPM_REQUEST", "HEALIX_HOME", "HEALIX_TEST_VERSION", "SSH_AUTH_SOCK", "LANG"]
        {
            assert_eq!(compare(&[(n, "1")], &[(n, "2")], ""), none);
        }
    }

    #[test]
    fn no_directory_of_programs_is_lost() {
        let of = |daemon: &[&str], other: &[&str]| {
            compare(&[("PATH", &path(daemon))], &[("PATH", &path(other))], "echo $PATH")
        };
        assert!(of(&["/a", "/b"], &["/c", "/b/", "/a"]).is_empty());
        assert_eq!(of(&["/a", "/b"], &["/a"]), ["PATH"]);
        assert_eq!(compare(&[("PATH", "/a")], &[], ""), ["PATH"]);
    }

    #[test]
    fn a_mark_tells_nothing_and_an_answer_that_is_missing_is_no_yes() {
        let v = "hunter2".as_ref();
        let m = mark("k", "N", v);
        assert!(!m.contains("hunter2") && m != mark("l", "N", v) && m != mark("k", "M", v));
        let names = ["N".to_string()];
        assert_eq!(missing("k", &names, &vars(&[("N", "x")]), &Told::default()), ["N"]);
        let known = names.iter().cloned().collect();
        let t = tell("k", &names, &known, &vars(&[("N", "hunter2")])).unwrap();
        assert!(!serde_json::to_string(&t).unwrap().contains("hunter2"));
        assert_eq!(missing("other", &names, &vars(&[("N", "hunter2")]), &t), ["N"]);
        // Nobody can ask for something else than this side would compare.
        let t = tell("k", &names, &BTreeSet::new(), &vars(&[("N", "hunter2")])).unwrap();
        assert_eq!(t.vars["N"], None);
        assert!(tell("k", &vec!["N".to_string(); 501], &known, &Vars::new()).is_none());
    }
}
