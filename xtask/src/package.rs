//! Release files: archive, deb, rpm, MSI, checksums and bill of materials.
use crate::{output, root, run};
use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const NAME: &str = "healix";

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Where cargo puts what it builds.
fn built() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root().join("target"), |d| root().join(d))
}

/// Fixed or taken from the environment, so that the same input gives the same bytes.
fn epoch() -> u64 {
    std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .or_else(|| output("git", &["log", "-1", "--format=%ct"]))
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_700_000_000)
}

/// Files of every package besides the executable: source, name, mode.
fn extras(windows: bool) -> Vec<(&'static str, &'static str, u32)> {
    let mut v = vec![
        ("LICENSE", "LICENSE", 0o644),
        ("README.md", "README.md", 0o644),
        ("CHANGELOG.md", "CHANGELOG.md", 0o644),
        ("docs/installation/README.md", "INSTALL.md", 0o644),
        ("examples/settings.json", "settings.example.json", 0o644),
    ];
    if windows {
        v.extend([("scripts/install.ps1", "install.ps1", 0o644), ("scripts/uninstall.ps1", "uninstall.ps1", 0o644)]);
    } else {
        v.extend([("scripts/install.sh", "install.sh", 0o755), ("scripts/uninstall.sh", "uninstall.sh", 0o755)]);
    }
    v
}

pub fn package(target: Option<&str>, no_build: bool) -> Result<()> {
    let host = output("rustc", &["-vV"])
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("host: ").map(String::from)))
        .context("rustc")?;
    let target = target.unwrap_or(&host);
    let windows = target.contains("windows");
    let arch = target.split('-').next().unwrap_or("x86_64");
    if !no_build {
        let mut c = Command::new("cargo");
        c.args(["build", "--release", "--locked", "-p", "healix", "--target", target]).current_dir(root());
        if let Some(commit) = output("git", &["describe", "--always", "--dirty", "--abbrev=12", "--exclude=*"]) {
            c.env("HEALIX_COMMIT", commit);
        }
        ensure!(c.status().context("cannot run cargo")?.success(), "cargo build failed");
    }
    let exe = built().join(target).join("release").join(if windows { "healix.exe" } else { "healix" });
    let exe = if exe.exists() || target != host {
        exe
    } else {
        built().join("release").join(exe.file_name().context("name")?)
    };
    let bytes = std::fs::read(&exe).with_context(|| format!("{} is not built", exe.display()))?;
    let dist = root().join("dist");
    std::fs::create_dir_all(&dist)?;

    let os = if windows {
        "windows"
    } else if target.contains("darwin") {
        "macos"
    } else {
        "linux"
    };
    let base = format!("{NAME}-v{}-{os}-{arch}", version());
    let mut files: Vec<(String, Vec<u8>, u32)> =
        vec![(format!("{NAME}{}", if windows { ".exe" } else { "" }), bytes.clone(), 0o755)];
    for (src, name, mode) in extras(windows) {
        files.push((name.into(), std::fs::read(root().join(src)).with_context(|| src.to_string())?, mode));
    }
    // Completions come from the program itself, if it runs here.
    for (shell, name) in
        [("bash", "healix.bash"), ("zsh", "_healix"), ("fish", "healix.fish"), ("powershell", "healix.ps1")]
    {
        if let Ok(o) = Command::new(&exe).args(["completions", shell]).output()
            && o.status.success()
        {
            files.push((format!("completions/{name}"), o.stdout, 0o644));
        }
    }
    let mut made = vec![];
    if windows {
        let p = dist.join(format!("{base}.zip"));
        zip(&p, &files)?;
        made.push(p);
        if output("wix", &["--version"]).is_some() {
            made.push(msi(&exe, arch, &dist, &base)?);
        } else {
            println!("no MSI: the WiX tool is not installed");
        }
    } else {
        let p = dist.join(format!("{base}.tar.gz"));
        let inside: Vec<_> = files.iter().map(|(n, b, m)| (format!("{base}/{n}"), b.clone(), *m)).collect();
        std::fs::write(&p, tar_gz(&inside)?)?;
        made.push(p);
        if os == "linux" {
            made.push(deb(&files, arch, &dist)?);
        }
        if os != "linux" {
            // The archive and npm are the ways to install here.
        } else if output("rpmbuild", &["--version"]).is_some() {
            made.push(rpm(&files, arch, &dist)?);
        } else {
            println!("no RPM: rpmbuild is not installed");
        }
    }
    made.extend(crate::npm::packages(target, &bytes, &dist)?);
    let sbom = dist.join(format!("{base}.cdx.json"));
    std::fs::write(&sbom, serde_json::to_string_pretty(&bill_of_materials(target)?)?)?;
    made.push(sbom);
    // One checksum file for everything in dist.
    let mut names: Vec<PathBuf> = std::fs::read_dir(&dist)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && !p.ends_with("SHA256SUMS"))
        .collect();
    names.sort();
    let mut sums = String::new();
    for p in names {
        sums += &format!("{}  {}\n", sha256(&std::fs::read(&p)?), p.file_name().context("name")?.to_string_lossy());
    }
    std::fs::write(dist.join("SHA256SUMS"), sums)?;
    for p in made {
        println!("{:>9} KiB  {}", p.metadata()?.len() / 1024, p.strip_prefix(root()).unwrap_or(&p).display());
    }
    Ok(())
}

fn sha256(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn tar_gz(files: &[(String, Vec<u8>, u32)]) -> Result<Vec<u8>> {
    let mut t = tar::Builder::new(GzEncoder::new(vec![], Compression::best()));
    // dpkg creates no directory that is not listed.
    let mut dirs = std::collections::BTreeSet::new();
    for (name, ..) in files {
        let parents = Path::new(name).ancestors().skip(1).filter(|p| !p.as_os_str().is_empty());
        dirs.extend(parents.map(|p| format!("{}/", p.display())));
    }
    let dirs = dirs.into_iter().map(|d| (d, &[][..], 0o755, tar::EntryType::Directory));
    let files = files.iter().map(|(n, b, m)| (n.clone(), &b[..], *m, tar::EntryType::Regular));
    for (name, data, mode, kind) in dirs.chain(files) {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(kind);
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_mtime(epoch());
        h.set_uid(0);
        h.set_gid(0);
        h.set_username("root")?;
        h.set_groupname("root")?;
        t.append_data(&mut h, name, data)?;
    }
    Ok(t.into_inner()?.finish()?)
}

fn zip(path: &Path, files: &[(String, Vec<u8>, u32)]) -> Result<()> {
    let mut z = zip::ZipWriter::new(std::fs::File::create(path)?);
    for (name, data, _) in files {
        z.start_file(
            name,
            zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )?;
        z.write_all(data)?;
    }
    z.finish()?;
    Ok(())
}

/// Where the system packages put things.
fn system_layout(files: &[(String, Vec<u8>, u32)]) -> Vec<(String, Vec<u8>, u32)> {
    files
        .iter()
        .filter_map(|(n, b, m)| {
            let to = match n.as_str() {
                "healix" => "usr/bin/healix".to_string(),
                "completions/healix.bash" => "usr/share/bash-completion/completions/healix".into(),
                "completions/_healix" => "usr/share/zsh/site-functions/_healix".into(),
                "completions/healix.fish" => "usr/share/fish/vendor_completions.d/healix.fish".into(),
                "install.sh" | "uninstall.sh" | "completions/healix.ps1" => return None,
                n => format!("usr/share/doc/healix/{n}"),
            };
            Some((to, b.clone(), *m))
        })
        .collect()
}

const SUMMARY: &str = "Local-first coding and operations agent";

fn deb(files: &[(String, Vec<u8>, u32)], arch: &str, dist: &Path) -> Result<PathBuf> {
    let arch = match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => a,
    };
    let layout = system_layout(files);
    let size: usize = layout.iter().map(|f| f.1.len()).sum::<usize>() / 1024;
    let control = format!(
        "Package: {NAME}\nVersion: {}\nArchitecture: {arch}\nMaintainer: HEALIX contributors <noreply@users.noreply.github.com>\nInstalled-Size: {size}\n\
         Recommends: git, openssh-client\nSection: utils\nPriority: optional\nHomepage: {}\nDescription: {SUMMARY}\n \
         Works on code and systems from the command line, alone or with a\n background daemon that keeps sessions, monitors and incidents.\n",
        version(),
        env!("CARGO_PKG_REPOSITORY")
    );
    let dotted =
        |v: &[(String, Vec<u8>, u32)]| v.iter().map(|(n, b, m)| (format!("./{n}"), b.clone(), *m)).collect::<Vec<_>>();
    let parts = [
        ("debian-binary", b"2.0\n".to_vec()),
        ("control.tar.gz", tar_gz(&dotted(&[("control".into(), control.into_bytes(), 0o644)]))?),
        ("data.tar.gz", tar_gz(&dotted(&layout))?),
    ];
    let mut ar = b"!<arch>\n".to_vec();
    for (n, b) in parts {
        writeln!(ar, "{n:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`", epoch(), 0, 0, "100644", b.len())?;
        ar.extend(&b);
        if b.len() % 2 == 1 {
            ar.push(b'\n');
        }
    }
    let p = dist.join(format!("{NAME}_{}_{arch}.deb", version()));
    std::fs::write(&p, ar)?;
    Ok(p)
}

fn rpm(files: &[(String, Vec<u8>, u32)], arch: &str, dist: &Path) -> Result<PathBuf> {
    let top = root().join("target/rpm");
    let _ = std::fs::remove_dir_all(&top);
    let tree = top.join("tree");
    let mut list = String::from("%dir /usr/share/doc/healix\n");
    for (n, b, m) in system_layout(files) {
        let p = tree.join(&n);
        std::fs::create_dir_all(p.parent().context("parent")?)?;
        std::fs::write(&p, b)?;
        list += &format!("%attr({m:o},root,root) /{n}\n");
    }
    let spec = top.join("healix.spec");
    std::fs::write(
        &spec,
        format!(
            "Name: {NAME}\nVersion: {}\nRelease: 1\nSummary: {SUMMARY}\nLicense: Apache-2.0\nURL: {}\nAutoReqProv: no\n%global debug_package %{{nil}}\n%global __os_install_post %{{nil}}\n\
             %description\nWorks on code and systems from the command line, alone or with a background\ndaemon that keeps sessions, monitors and incidents.\n\
             %install\ncp -a {}/. %{{buildroot}}/\n%files\n{list}",
            version(),
            env!("CARGO_PKG_REPOSITORY"),
            tree.display()
        ),
    )?;
    let (t, d) = (format!("_topdir {}", top.display()), format!("{arch}-linux"));
    run("rpmbuild", &["-bb", "--quiet", "--target", &d, "--define", &t, &spec.display().to_string()])?;
    let name = format!("{NAME}-{}-1.{arch}.rpm", version());
    let to = dist.join(&name);
    std::fs::copy(top.join("RPMS").join(arch).join(&name), &to)?;
    Ok(to)
}

fn msi(exe: &Path, arch: &str, dist: &Path, base: &str) -> Result<PathBuf> {
    let p = dist.join(format!("{base}.msi"));
    let (v, e) = (format!("Version={}", version()), format!("Exe={}", exe.display()));
    let arch = if arch == "aarch64" { "arm64" } else { "x64" };
    run(
        "wix",
        &["build", "packaging/windows/healix.wxs", "-arch", arch, "-d", &v, "-d", &e, "-o", &p.display().to_string()],
    )?;
    Ok(p)
}

/// CycloneDX, from the locked dependency graph of this target.
fn bill_of_materials(target: &str) -> Result<Value> {
    let m = output("cargo", &["metadata", "--format-version", "1", "--locked", "--filter-platform", target])
        .context("cargo metadata")?;
    let m: Value = serde_json::from_str(&m)?;
    // Only what ends up in the executable.
    let nodes: std::collections::HashMap<&str, &Value> = m["resolve"]["nodes"]
        .as_array()
        .context("nodes")?
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let pkgs: Vec<&Value> = m["packages"].as_array().context("packages")?.iter().collect();
    let start = pkgs.iter().find(|p| p["name"] == NAME).and_then(|p| p["id"].as_str()).context("the application")?;
    let (mut seen, mut todo) = (std::collections::BTreeSet::new(), vec![start]);
    while let Some(id) = todo.pop() {
        if seen.insert(id) {
            for d in nodes.get(id).and_then(|n| n["deps"].as_array()).into_iter().flatten() {
                if d["dep_kinds"].as_array().is_some_and(|k| k.iter().any(|k| k["kind"].is_null())) {
                    todo.extend(d["pkg"].as_str());
                }
            }
        }
    }
    let mut parts: Vec<Value> = pkgs
        .iter()
        .filter(|p| p["source"].is_string() && p["id"].as_str().is_some_and(|i| seen.contains(i)))
        .map(|p| {
            let (n, v) = (p["name"].as_str().unwrap_or(""), p["version"].as_str().unwrap_or(""));
            json!({"type": "library", "name": n, "version": v, "purl": format!("pkg:cargo/{n}@{v}"), "bom-ref": format!("{n}@{v}"),
                "licenses": p["license"].as_str().map(|l| json!([{"expression": l.replace('/', " OR ")}]))})
        })
        .collect();
    parts.sort_by_key(|p| p["bom-ref"].to_string());
    ensure!(parts.len() > 50, "the bill of materials looks incomplete");
    Ok(json!({"bomFormat": "CycloneDX", "specVersion": "1.5", "version": 1,
        "metadata": {"component": {"type": "application", "name": NAME, "version": version(), "bom-ref": NAME}, "properties": [{"name": "target", "value": target}]},
        "components": parts}))
}

/// Install as a person would, in a directory that is removed afterwards.
pub fn test_install(archive: Option<PathBuf>) -> Result<()> {
    let dist = root().join("dist");
    let ending = if cfg!(windows) { ".zip" } else { ".tar.gz" };
    let archive = match archive {
        Some(a) => a,
        None => {
            let mut v: Vec<_> = std::fs::read_dir(&dist)?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.to_string_lossy().ends_with(ending))
                .collect();
            v.sort_by_key(|p| p.metadata().and_then(|m| m.modified()).ok());
            v.pop().context("no archive in dist; run `cargo xtask package`")?
        }
    };
    let name = archive.file_name().context("name")?.to_string_lossy().into_owned();
    let sums = std::fs::read_to_string(archive.with_file_name("SHA256SUMS")).context("SHA256SUMS")?;
    ensure!(
        sums.contains(&format!("{}  {name}", sha256(&std::fs::read(&archive)?))),
        "{name} does not match its checksum"
    );
    let tmp = std::env::temp_dir().join(format!("healix install 한글 {}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let r = steps(&archive, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    r?;
    println!("{name}: install, use, upgrade, rollback and removal work on this machine");
    Ok(())
}

fn steps(archive: &Path, tmp: &Path) -> Result<()> {
    let (unpacked, prefix, home) = (tmp.join("unpacked"), tmp.join("prefix"), tmp.join("home"));
    std::fs::create_dir_all(&unpacked)?;
    let script = |name: &str, args: &[&str]| -> Result<String> {
        let dir = if cfg!(windows) {
            unpacked.clone()
        } else {
            std::fs::read_dir(&unpacked)?.flatten().next().context("empty archive")?.path()
        };
        let mut c = if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(dir.join(format!("{name}.ps1")));
            c
        } else {
            let mut c = Command::new("sh");
            c.arg(dir.join(format!("{name}.sh")));
            c
        };
        let o = c.args(args).env("HEALIX_HOME", &home).output()?;
        let t = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        ensure!(o.status.success(), "{name} {args:?}: {t}");
        Ok(t)
    };
    if cfg!(windows) {
        zip::ZipArchive::new(std::fs::File::open(archive)?)?.extract(&unpacked)?;
    } else {
        tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(archive)?)).unpack(&unpacked)?;
    }
    let p = prefix.display().to_string();
    let place: Vec<&str> = if cfg!(windows) { vec!["-Prefix", &p, "-NoPath"] } else { vec!["--prefix", &p] };
    let bin = if cfg!(windows) { prefix.join("healix.exe") } else { prefix.join("bin/healix") };
    // Each step is named, so that one that hangs can be found.
    let step = |s: &str| println!("- {s}");
    let healix = |args: &[&str]| -> Result<String> {
        let o = Command::new(&bin)
            .args(args)
            .env("HEALIX_HOME", &home)
            .output()
            .with_context(|| bin.display().to_string())?;
        ensure!(
            o.status.success(),
            "healix {args:?}: {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    };
    step("install");
    script("install", &place)?;
    ensure!(healix(&["version"])?.contains(version()), "wrong version");
    healix(&["init", "--yes", "--provider", "none"])?;
    healix(&["config", "validate"])?;
    healix(&["daemon", "start"])?;
    healix(&["session", "create", "유지"])?;
    step("upgrade with a running daemon");
    // An upgrade with the daemon running keeps configuration and data.
    script("install", &place)?;
    if healix(&["daemon", "status"]).is_err() {
        healix(&["daemon", "start"])?;
    }
    ensure!(healix(&["session", "list"])?.contains("유지"), "the upgrade lost a session");
    healix(&["daemon", "stop"])?;
    step("rollback");
    let mut back = place.clone();
    back.push(if cfg!(windows) { "-Rollback" } else { "--rollback" });
    script("install", &back)?;
    ensure!(healix(&["version"])?.contains(version()), "the rollback does not run");
    step("remove");
    script("uninstall", &place)?;
    if bin.exists() {
        bail!("{} is still there", bin.display());
    }
    ensure!(home.join("config/settings.json").exists(), "removal must keep configuration and data");
    step("purge");
    let mut purge = place.clone();
    purge.push(if cfg!(windows) { "-Purge" } else { "--purge" });
    script("uninstall", &purge)?;
    ensure!(!home.join("config/settings.json").exists(), "purge must remove the data");
    Ok(())
}
