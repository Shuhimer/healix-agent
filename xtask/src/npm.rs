//! npm packages: a small one that people install, and one for each system with
//! the program, of which npm picks the right one by `os` and `cpu`.
use crate::package::{tar_gz, version};
use crate::root;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `healix` belongs to somebody else in the npm registry, and names outside of
/// a scope can be refused as spam.
const SCOPE: &str = "@shuhimer";
const NAME: &str = "@shuhimer/healix-agent";
/// npm's names for the systems there are builds for.
const SYSTEMS: &[(&str, &str)] = &[
    ("linux", "x64"),
    ("linux", "arm64"),
    ("darwin", "x64"),
    ("darwin", "arm64"),
    ("win32", "x64"),
    ("win32", "arm64"),
];

fn system(target: &str) -> Result<(&'static str, &'static str)> {
    let os = ["linux", "darwin", "windows"].into_iter().find(|o| target.contains(o)).context("system")?;
    let os = if os == "windows" { "win32" } else { os };
    let cpu = if target.starts_with("aarch64") { "arm64" } else { "x64" };
    SYSTEMS.iter().find(|s| **s == (os, cpu)).copied().context("no npm package for this system")
}

/// Files are named without the scope.
fn file_name(package: &str, version: &str) -> String {
    format!("{}-{version}.tgz", package.rsplit('/').next().unwrap_or(package))
}

fn manifest(system: Option<(&str, &str)>) -> Value {
    let mut m = json!({
        "name": NAME,
        "version": version(),
        "description": "Local-first coding and operations agent for the terminal",
        "license": "Apache-2.0",
        "homepage": "https://github.com/Shuhimer/healix-agent#readme",
        "repository": {"type": "git", "url": "git+https://github.com/Shuhimer/healix-agent.git"},
        "publishConfig": {"access": "public"},
    });
    if let Some((os, cpu)) = system {
        m["name"] = json!(format!("{NAME}-{os}-{cpu}"));
        m["description"] = json!(format!("The {NAME} program for {os} on {cpu}"));
        m["os"] = json!([os]);
        m["cpu"] = json!([cpu]);
        // The program is run where it lies, also by package managers that
        // would otherwise keep it in an archive.
        m["preferUnplugged"] = json!(true);
    } else {
        m["bin"] = json!({"healix": "bin/healix.js"});
        m["engines"] = json!({"node": ">=18"});
        m["keywords"] = json!(["agent", "cli", "coding", "operations", "llm"]);
        m["optionalDependencies"] =
            SYSTEMS.iter().map(|(os, cpu)| (format!("{NAME}-{os}-{cpu}"), json!(version()))).collect();
    }
    m
}

fn write(manifest: &Value, files: Vec<(&str, Vec<u8>, u32)>, dist: &Path) -> Result<PathBuf> {
    let mut all = vec![
        ("package/package.json".into(), serde_json::to_vec_pretty(manifest)?, 0o644),
        ("package/LICENSE".into(), std::fs::read(root().join("LICENSE"))?, 0o644),
    ];
    all.extend(files.into_iter().map(|(n, b, m)| (format!("package/{n}"), b, m)));
    let name = manifest["name"].as_str().context("name")?;
    let p = dist.join(file_name(name, version()));
    std::fs::write(&p, tar_gz(&all)?)?;
    Ok(p)
}

/// The package for people, and the one with this program.
pub fn packages(target: &str, program: &[u8], dist: &Path) -> Result<Vec<PathBuf>> {
    let s = system(target)?;
    let own = manifest(Some(s));
    let about = format!(
        "# {}\n\nPart of [{NAME}](https://www.npmjs.com/package/{NAME}). Install that one.\n",
        own["name"].as_str().unwrap_or("")
    );
    let exe = if s.0 == "win32" { "bin/healix.exe" } else { "bin/healix" };
    let from = root().join("packaging/npm");
    Ok(vec![
        write(&own, vec![(exe, program.to_vec(), 0o755), ("README.md", about.into_bytes(), 0o644)], dist)?,
        write(
            &manifest(None),
            vec![
                ("bin/healix.js", std::fs::read(from.join("healix.js"))?, 0o755),
                ("README.md", std::fs::read(from.join("README.md"))?, 0o644),
            ],
            dist,
        )?,
    ])
}

/// Versions that only the test registry has: the same programs, described as
/// newer ones.
const LATER: [&str; 2] = ["98.0.0", "99.0.0"];

/// The package of this build with another version in its description.
fn relabel(tgz: &[u8], to: &str) -> Result<Vec<u8>> {
    let mut files = vec![];
    for e in tar::Archive::new(flate2::read::GzDecoder::new(tgz)).entries()? {
        let mut e = e?;
        let (name, mode) = (e.path()?.to_string_lossy().into_owned(), e.header().mode()?);
        let mut b = vec![];
        e.read_to_end(&mut b)?;
        if name.ends_with("package.json") {
            b = String::from_utf8(b)?.replace(version(), to).into_bytes();
        }
        if !name.ends_with('/') {
            files.push((name, b, mode));
        }
    }
    tar_gz(&files)
}

/// A registry with the packages in `dist`. Those for other systems are listed,
/// but asking for their contents is noted and fails. The newest version is
/// what `newest` says.
fn registry(dist: PathBuf, newest: Arc<Mutex<&'static str>>) -> Result<(String, Arc<Mutex<Vec<String>>>)> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", l.local_addr()?);
    let mut known: HashMap<String, Value> = HashMap::new();
    for m in std::iter::once(manifest(None)).chain(SYSTEMS.iter().map(|s| manifest(Some(*s)))) {
        let name = m["name"].as_str().context("name")?.to_string();
        let mut all = serde_json::Map::new();
        for n in [version()].into_iter().chain(LATER) {
            let mut v: Value = serde_json::from_str(&m.to_string().replace(version(), n))?;
            v["dist"] = json!({"tarball": format!("{url}/-/{}", file_name(&name, n))});
            all.insert(n.into(), v);
        }
        known.insert(name.clone(), json!({"name": name, "versions": all}));
    }
    let missing = Arc::new(Mutex::new(vec![]));
    let log = missing.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut r = BufReader::new(s);
            let mut first = String::new();
            let _ = r.read_line(&mut first);
            let mut line = String::new();
            while r.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let path = first.split(' ').nth(1).unwrap_or("").trim_start_matches('/').to_string();
            let path = path.replace("%2f", "/").replace("%2F", "/");
            let body = match path.strip_prefix("-/") {
                Some(f) if f.ends_with(".tgz") && !f.contains('/') => {
                    let later = LATER.iter().find(|v| f.ends_with(&format!("-{v}.tgz")));
                    let own = later.map_or(f.to_string(), |v| f.replace(v, version()));
                    let b = std::fs::read(dist.join(own)).ok();
                    b.and_then(|b| later.map_or(Some(b.clone()), |v| relabel(&b, v).ok()))
                }
                _ => known.get(&path).map(|v| {
                    let mut v = v.clone();
                    v["dist-tags"] = json!({"latest": *newest.lock().unwrap()});
                    v.to_string().into_bytes()
                }),
            };
            let status = if body.is_some() { "200 OK" } else { "404 Not Found" };
            if body.is_none() && path.ends_with(".tgz") {
                log.lock().unwrap().push(path);
            }
            let body = body.unwrap_or_default();
            let kind = if first.contains(".tgz") { "application/octet-stream" } else { "application/json" };
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let mut s = r.into_inner();
            let _ = s.write_all(head.as_bytes()).and_then(|()| s.write_all(&body));
        }
    });
    Ok((url, missing))
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// Install with the real npm, from a registry on this machine.
pub fn test() -> Result<()> {
    let tmp = std::env::temp_dir().join(format!("healix npm 한글 {}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let r = steps(&tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    r?;
    println!("npm: install, use, upgrade and removal work on this machine");
    Ok(())
}

fn steps(tmp: &Path) -> Result<()> {
    let newest = Arc::new(Mutex::new(version()));
    let (url, missing) = registry(root().join("dist"), newest.clone())?;
    let (prefix, home) = (tmp.join("prefix"), tmp.join("home"));
    // npm does not create the directory for programs' packages on Windows.
    std::fs::create_dir_all(&prefix)?;
    let step = |s: &str| println!("- {s}");
    let npm = |args: &[&str]| -> Result<()> {
        let o = Command::new(if cfg!(windows) { "npm.cmd" } else { "npm" })
            .args(args)
            .args(["--global", "--no-audit", "--no-fund", "--no-update-notifier", "--registry", &url, "--prefix"])
            .arg(&prefix)
            .env("npm_config_cache", tmp.join("cache"))
            .env("npm_config_noproxy", "127.0.0.1")
            // It has to work where install scripts are forbidden.
            .env("npm_config_ignore_scripts", "true")
            .current_dir(tmp)
            .output()
            .context("npm")?;
        ensure!(o.status.success(), "npm {args:?}: {}", text(&o));
        Ok(())
    };
    let bin = if cfg!(windows) { prefix.join("healix.cmd") } else { prefix.join("bin/healix") };
    let raw = |args: &[&str]| {
        Command::new(&bin)
            .args(args)
            .env("HEALIX_HOME", &home)
            .env("npm_config_registry", &url)
            .env("npm_config_cache", tmp.join("cache"))
            // Answers about versions are cached otherwise.
            .env("npm_config_prefer_online", "true")
            .env("npm_config_noproxy", "127.0.0.1")
            .output()
            .with_context(|| bin.display().to_string())
    };
    let healix = |args: &[&str]| -> Result<String> {
        let o = raw(args)?;
        ensure!(o.status.success(), "healix {args:?}: {}", text(&o));
        Ok(text(&o))
    };
    step("install");
    npm(&["install", NAME])?;
    ensure!(missing.lock().unwrap().is_empty(), "asked for other systems: {missing:?}");
    let modules = prefix.join(if cfg!(windows) { "node_modules" } else { "lib/node_modules" });
    let mut found = vec![];
    for d in [modules.join(SCOPE), modules.join(NAME).join("node_modules").join(SCOPE)] {
        let names = std::fs::read_dir(d).into_iter().flatten().flatten();
        found.extend(
            names.map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("healix-agent-")),
        );
    }
    ensure!(found.len() == 1, "exactly one program belongs on this machine: {found:?}");
    let v = healix(&["version"])?;
    ensure!(v.contains(version()) && !v.contains("unknown"), "wrong version or no commit: {v}");
    let o = raw(&["no-such-command"])?;
    ensure!(o.status.code() == Some(2), "the exit code is lost: {:?}", o.status);
    step("use, with a daemon that outlives the command");
    healix(&["init", "--yes", "--provider", "none"])?;
    healix(&["daemon", "start"])?;
    healix(&["session", "create", "kept"])?;
    step("upgrade");
    // Windows does not replace a program that is running.
    if cfg!(windows) {
        healix(&["daemon", "stop"])?;
    }
    npm(&["install", "--force", NAME])?;
    healix(&["daemon", "restart"]).or_else(|_| healix(&["daemon", "start"]))?;
    ensure!(healix(&["session", "list"])?.contains("kept"), "the upgrade lost a session");
    step("update by itself");
    let installed = || -> Result<String> {
        let m = std::fs::read(modules.join(NAME).join("package.json"))?;
        Ok(serde_json::from_slice::<Value>(&m)?["version"].as_str().unwrap_or("").into())
    };
    ensure!(healix(&["update", "--check"])?.contains("newest"), "there is nothing newer yet");
    *newest.lock().unwrap() = LATER[0];
    ensure!(healix(&["update", "--check"])?.contains(LATER[0]), "the new version is not seen");
    ensure!(installed()? == version(), "--check must not install");
    if cfg!(windows) {
        ensure!(raw(&["update"])?.status.code() == Some(2), "a running daemon is in the way on Windows");
    }
    let t = healix(&["update", "--restart"])?;
    ensure!(installed()? == LATER[0], "{} is installed: {t}", installed()?);
    ensure!(healix(&["session", "list"])?.contains("kept"), "the update lost a session");
    healix(&["daemon", "stop"])?;
    if cfg!(unix) {
        step("update after the end of the work");
        background(&bin, &modules, &raw, &|a| npm(a).map(drop), &installed)?;
        // The program was replaced by a stand-in.
        npm(&["install", "--force", NAME])?;
        step("signals reach the program");
        signal(&bin, &home)?;
    }
    step("remove");
    npm(&["uninstall", NAME])?;
    ensure!(!bin.exists(), "{} is still there", bin.display());
    ensure!(home.join("config/settings.json").exists(), "removal must keep configuration and data");
    Ok(())
}

/// What happens after interactive work, which needs a terminal: a stand-in
/// for the program asks for the update.
fn background(
    bin: &Path,
    modules: &Path,
    raw: &dyn Fn(&[&str]) -> Result<Output>,
    npm: &dyn Fn(&[&str]) -> Result<()>,
    installed: &dyn Fn() -> Result<String>,
) -> Result<()> {
    let own = format!("{NAME}-{}/bin/healix", std::env::consts::OS.replace("macos", "darwin"));
    let cpu = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let own = own.replace("/bin", &format!("-{cpu}/bin"));
    let program = [modules.join(NAME).join("node_modules").join(&own), modules.join(&own)]
        .into_iter()
        .find(|p| p.exists())
        .context("program")?;
    let stand_in = |request: serde_json::Value| -> Result<()> {
        std::fs::remove_file(&program)?;
        std::fs::write(&program, format!("#!/bin/sh\necho '{request}' > \"$HEALIX_NPM_REQUEST\"\nexit 7\n"))?;
        Command::new("chmod").arg("755").arg(&program).status()?;
        Ok(())
    };
    // "Update now": the new version does what was asked for.
    stand_in(serde_json::json!({"version": LATER[1], "wait": true, "then": ["version"]}))?;
    let o = raw(&[])?;
    // The stand-in's own exit code stays; what follows is the real program.
    let said = String::from_utf8_lossy(&o.stdout).contains("protocol");
    ensure!(o.status.code() == Some(7) && said && installed()? == LATER[1], "not started again: {o:?}");
    npm(&["install", &format!("{NAME}@{}", LATER[0])])?;
    stand_in(serde_json::json!({"version": LATER[1], "wait": false}))?;
    ensure!(raw(&[])?.status.code() == Some(7), "the exit code is lost");
    let start = Instant::now();
    while !(installed().is_ok_and(|v| v == LATER[1]) && bin.exists()) {
        ensure!(start.elapsed() < Duration::from_secs(60), "the update did not arrive");
        std::thread::sleep(Duration::from_millis(200));
    }
    // npm still tidies up for a moment.
    std::thread::sleep(Duration::from_secs(2));
    Ok(())
}

/// A supervisor stops the process it started, which is the launcher.
fn signal(bin: &Path, home: &Path) -> Result<()> {
    let mut c = Command::new(bin)
        .args(["daemon", "run"])
        .env("HEALIX_HOME", home)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let start = Instant::now();
    let up = || {
        let o = Command::new(bin).args(["daemon", "status"]).env("HEALIX_HOME", home).output();
        o.is_ok_and(|o| o.status.success())
    };
    while !up() {
        ensure!(start.elapsed() < Duration::from_secs(30), "the daemon does not answer");
        std::thread::sleep(Duration::from_millis(200));
    }
    Command::new("kill").args(["-TERM", &c.id().to_string()]).status()?;
    let mut err = String::new();
    c.stderr.take().context("stderr")?.read_to_string(&mut err)?;
    let s = c.wait()?;
    ensure!(s.success(), "not an orderly end: {s}: {err}");
    ensure!(!up(), "the program outlived its launcher");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_release_target_has_a_package() {
        let deps = manifest(None)["optionalDependencies"].clone();
        let wf = std::fs::read_to_string(root().join(".github/workflows/package.yml")).unwrap();
        let targets: Vec<_> = wf
            .lines()
            .filter_map(|l| l.split("target: ").nth(1)?.split(' ').next())
            .filter(|t| t.contains('-'))
            .collect();
        assert_eq!(targets.len(), SYSTEMS.len());
        for t in targets {
            let m = manifest(Some(system(t).unwrap()));
            assert_eq!(deps[m["name"].as_str().unwrap()], m["version"], "{t}");
        }
        assert!(system("riscv64gc-unknown-freebsd").is_err());
    }
}
