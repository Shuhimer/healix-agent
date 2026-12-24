//! Development automation: `cargo xtask <command>`.
//!
//! Every command that checks something fails if there was nothing to check.
mod harness;
mod npm;
mod package;
#[cfg(all(test, unix))]
mod scripts;
#[cfg(all(test, windows))]
mod scripts_windows;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Parser)]
#[command(name = "cargo xtask", about = "Development automation")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args)]
struct Remote {
    /// Also run against the cluster named by HEALIX_TEST_KUBECONFIG
    #[arg(long)]
    kubernetes: bool,
    /// Skip the part that needs an OpenSSH server
    #[arg(long)]
    no_ssh: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Which tools are present and what each is for
    Doctor,
    /// Fetch everything needed to build offline afterwards
    Bootstrap,
    /// Format; with --check only report
    Fmt {
        #[arg(long)]
        check: bool,
    },
    /// Compiler and Clippy warnings are errors
    Lint {
        /// Another target, e.g. x86_64-pc-windows-gnu
        #[arg(long)]
        target: Option<String>,
    },
    /// Unit tests
    Test,
    /// Tests of whole crates, without the executable
    TestIntegration,
    /// The real executable, daemon and terminal
    TestE2e,
    /// Session isolation, forks, workspaces, control
    TestSessions,
    /// Daemon life cycle and command line
    TestDaemon,
    /// Attach, detach, replay
    TestAttach,
    /// Background tasks, queues, dependencies
    TestBackground,
    /// Crashes, restarts, interrupted work
    TestRecovery,
    /// Real SSH, and a real cluster with --kubernetes
    TestRemote(Remote),
    /// Shells, processes, terminals, encodings of this platform
    TestPlatform,
    /// Everything about the dashboard but scale
    TestDashboard,
    TestDashboardRender,
    TestDashboardAttach,
    TestDashboardRemote,
    TestDashboardRecovery,
    /// Release build with many hosts, sessions and events
    TestDashboardScale,
    /// The real service manager. Installs and removes a service on this machine;
    /// on macOS the one of the user, or with sudo that of the machine
    TestService,
    /// Monitors, schedules, incidents, remediation, learning
    TestOperations,
    /// Unattended run under load; reports memory and lost events
    Soak {
        #[arg(long, default_value_t = 60)]
        seconds: u64,
        /// Let one daemon live through all of it, to see whether its memory grows
        #[arg(long)]
        no_kills: bool,
    },
    /// Start, attach and input times, memory and processor use of a release build
    Measure,
    /// Consistency of tasks, state and documents
    HarnessCheck,
    /// Format, lint, all tests, documents
    Verify,
    /// Build release files into dist/
    Package {
        #[arg(long)]
        target: Option<String>,
        /// Use the executable that is already built
        #[arg(long)]
        no_build: bool,
    },
    /// Install, upgrade, roll back and remove a package in a temporary place
    TestInstall {
        /// Archive; the newest in dist/ by default
        archive: Option<PathBuf>,
    },
    /// Install the npm packages in dist/ with the real npm, from a local registry
    TestNpm,
    /// Progress from .harness
    Status,
}

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("workspace").to_path_buf()
}

pub fn run(program: &str, args: &[&str]) -> Result<()> {
    eprintln!("$ {program} {}", args.join(" "));
    let s = Command::new(program)
        .args(args)
        .current_dir(root())
        .status()
        .with_context(|| format!("cannot run {program}"))?;
    ensure!(s.success(), "{program} {} failed ({s})", args.first().unwrap_or(&""));
    Ok(())
}

pub fn output(program: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(program).args(args).current_dir(root()).stdin(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// `cargo test`, failing if no test matched.
fn tests(args: &[&str]) -> Result<usize> {
    eprintln!("$ cargo test {}", args.join(" "));
    let start = Instant::now();
    let o = Command::new("cargo")
        .args(["test", "--no-fail-fast"])
        .args(args)
        .current_dir(root())
        .stderr(Stdio::inherit())
        .output()?;
    let out = String::from_utf8_lossy(&o.stdout);
    let passed: usize = out
        .lines()
        .filter_map(|l| l.strip_prefix("test result: "))
        .filter_map(|l| l.split(" passed").next()?.rsplit(' ').next()?.parse::<usize>().ok())
        .sum();
    if !o.status.success() {
        print!("{out}");
        bail!("tests failed");
    }
    for l in out.lines().filter(|l| l.starts_with("measured:")) {
        println!("{l}");
    }
    ensure!(passed > 0, "no test matched: {}", args.join(" "));
    println!("{passed} tests passed in {:.0}s", start.elapsed().as_secs_f32());
    Ok(passed)
}

fn main() -> Result<()> {
    let app = |t: &'static str| ["-p", "healix", "--test", t];
    match Cli::parse().cmd {
        Cmd::Doctor => doctor()?,
        Cmd::Bootstrap => {
            doctor()?;
            run("cargo", &["fetch", "--locked"])?;
        }
        Cmd::Fmt { check: true } => run("cargo", &["fmt", "--all", "--check"])?,
        Cmd::Fmt { check: false } => run("cargo", &["fmt", "--all"])?,
        Cmd::Lint { target } => lint(target.as_deref())?,
        Cmd::Test => {
            tests(&["--workspace", "--lib", "--bins"])?;
        }
        Cmd::TestIntegration => {
            for p in ["healix-agent", "healix-providers", "healix-server", "healix-ops", "healix-tui"] {
                tests(&["-p", p, "--tests"])?;
            }
        }
        Cmd::TestE2e => {
            // All of them, so that a new file is not forgotten in CI.
            tests(&["-p", "healix", "--tests"])?;
        }
        Cmd::TestSessions => {
            tests(&["-p", "healix-server", "--test", "sessions", "--test", "person", "--test", "plan"])?;
            tests(&["-p", "healix", "--test", "person", "--test", "plan"])?;
            tests(&["-p", "healix-server", "--test", "tasks", "sessions_delegate"])?;
        }
        Cmd::TestDaemon => {
            tests(&["-p", "healix", "--test", "sessions", "configuration_and_diagnosis"])?;
            tests(&["-p", "healix", "--test", "sessions", "daemon"])?;
            tests(&["-p", "healix", "--test", "operations", "safe_mode"])?;
        }
        Cmd::TestAttach => {
            tests(&["-p", "healix-server", "--test", "sessions", "replayed"])?;
            tests(&["-p", "healix-server", "--test", "sessions", "observers"])?;
            tests(&["-p", "healix-server", "--test", "sessions", "reconnect"])?;
            tests(&["-p", "healix", "--test", "sessions", "detach"])?;
            tests(&["-p", "healix", "--test", "sessions", "watchers"])?;
        }
        Cmd::TestBackground => {
            tests(&["-p", "healix-server", "--test", "tasks"])?;
            tests(&["-p", "healix", "--test", "sessions", "background"])?;
        }
        Cmd::TestRecovery => {
            tests(&["-p", "healix-server", "--test", "tasks", "restart"])?;
            tests(&["-p", "healix-server", "--test", "tasks", "crash"])?;
            tests(&["-p", "healix-agent", "--test", "loop", "interrupted"])?;
            tests(&["-p", "healix-ops", "--test", "engine", "restart"])?;
            tests(&["-p", "healix-ops", "--test", "engine", "interrupted"])?;
            tests(&["-p", "healix-ops", "--test", "engine", "crash"])?;
            tests(&["-p", "healix", "--test", "operations", "killed"])?;
        }
        Cmd::TestRemote(r) => {
            tests(&["-p", "healix-client", "--lib"])?;
            tests(&["-p", "healix", "--test", "sessions", "transport"])?;
            if !r.no_ssh {
                let t = if cfg!(windows) { "ssh_windows" } else { "ssh" };
                tests(&["-p", "healix", "--test", t, "--", "--ignored"])?;
            }
            if r.kubernetes {
                tests(&["-p", "healix", "--test", "kubernetes", "--", "--ignored"])?;
            }
        }
        Cmd::TestPlatform => {
            tests(&["-p", "healix-platform"])?;
            tests(&["-p", "healix-agent", "--lib", "command"])?;
        }
        Cmd::TestDashboard => {
            tests(&["-p", "healix-tui", "--lib"])?;
            tests(&["-p", "healix-tui", "--test", "dashboard", "--", "--skip", "scale"])?;
            tests(&app("dashboard"))?;
        }
        Cmd::TestDashboardRender => {
            tests(&["-p", "healix-tui", "--test", "dashboard", "every_size"])?;
            tests(&["-p", "healix-tui", "--test", "dashboard", "control_the_terminal"])?;
        }
        Cmd::TestDashboardAttach => {
            tests(&["-p", "healix", "--test", "dashboard", "attach"])?;
        }
        Cmd::TestDashboardRemote => {
            tests(&["-p", "healix", "--test", "dashboard", "hosts"])?;
            tests(&["-p", "healix-tui", "--test", "dashboard", "hosts"])?;
            tests(&["-p", "healix-tui", "--test", "dashboard", "daemon"])?;
        }
        Cmd::TestDashboardRecovery => {
            tests(&["-p", "healix-tui", "--test", "dashboard", "lost_connection"])?;
            tests(&["-p", "healix", "--test", "dashboard", "offline"])?;
            tests(&["-p", "healix-server", "--test", "sessions", "without_gaps"])?;
        }
        Cmd::TestDashboardScale => {
            tests(&["--release", "-p", "healix-tui", "--test", "dashboard", "scale", "--", "--nocapture"])?;
        }
        Cmd::TestService => {
            tests(&["-p", "healix", "--test", "service", "--", "--ignored"])?;
        }
        Cmd::TestOperations => {
            tests(&["-p", "healix-ops"])?;
            tests(&app("operations"))?;
        }
        Cmd::Soak { seconds, no_kills } => {
            // The test reads its duration from the environment.
            let s = Command::new("cargo")
                .args(["test", "--release", "-p", "healix", "--test", "soak", "--", "--ignored", "--nocapture"])
                .env("HEALIX_SOAK_SECS", seconds.to_string())
                .env("HEALIX_SOAK_KILLS", if no_kills { "0" } else { "1" })
                .current_dir(root())
                .status()?;
            ensure!(s.success(), "the soak test failed");
        }
        Cmd::Measure => {
            tests(&["--release", "-p", "healix", "--test", "measure", "--", "--ignored", "--nocapture"])?;
        }
        Cmd::HarnessCheck => harness::check()?,
        Cmd::Verify => verify()?,
        Cmd::Package { target, no_build } => package::package(target.as_deref(), no_build)?,
        Cmd::TestInstall { archive } => package::test_install(archive)?,
        Cmd::TestNpm => npm::test()?,
        Cmd::Status => harness::status()?,
    }
    Ok(())
}

fn lint(target: Option<&str>) -> Result<()> {
    let mut a = vec!["clippy", "--workspace", "--all-targets", "--locked"];
    let dir;
    if let Some(t) = target {
        // Its own directory, so that switching targets rebuilds nothing.
        dir = format!("target/{t}-check");
        a.extend(["--target", t, "--target-dir", &dir]);
    }
    a.extend(["--", "-D", "warnings"]);
    run("cargo", &a)
}

fn verify() -> Result<()> {
    let start = Instant::now();
    run("cargo", &["fmt", "--all", "--check"])?;
    lint(None)?;
    tests(&["--workspace"])?;
    harness::check()?;
    println!(
        "verified in {:.0}s on {}-{}",
        start.elapsed().as_secs_f32(),
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    println!("not covered here: real SSH (test-remote), a real cluster, packages (test-install), other platforms");
    Ok(())
}

fn doctor() -> Result<()> {
    let mut missing = vec![];
    for (program, args, needed, why) in [
        ("rustc", &["--version"][..], true, "compiler"),
        ("cargo", &["clippy", "--version"], true, "lint"),
        ("cargo", &["fmt", "--version"], true, "format"),
        ("git", &["--version"], true, "workspaces and their tests"),
        ("cc", &["--version"], cfg!(unix), "SQLite and ring"),
        ("ssh", &["-V"], false, "test-remote"),
        ("kubectl", &["version", "--client"], false, "test-remote --kubernetes"),
        ("x86_64-w64-mingw32-gcc", &["--version"], false, "checking Windows code on Linux"),
        ("musl-gcc", &["-v"], false, "static Linux executables"),
        ("rpmbuild", &["--version"], false, "RPM package"),
        ("npm", &["--version"], false, "test-npm"),
        ("wix", &["--version"], false, "MSI package (Windows)"),
    ] {
        let o = Command::new(program).args(args).stdin(Stdio::null()).output().ok().filter(|o| o.status.success());
        let text = o.as_ref().map(|o| [&o.stdout[..], &o.stderr[..]].concat());
        let line = text.as_ref().map(|t| String::from_utf8_lossy(t).lines().next().unwrap_or("").to_string());
        let mark = if line.is_some() {
            "ok"
        } else if needed {
            "MISSING"
        } else {
            "absent"
        };
        println!("{mark:<8} {program:<24} {:<44} {why}", line.unwrap_or_default());
        if needed && o.is_none() {
            missing.push(program);
        }
    }
    if cfg!(unix) && !["/usr/sbin/sshd", "/usr/bin/sshd", "/usr/local/sbin/sshd"].iter().any(|p| Path::new(p).exists())
    {
        println!("absent   sshd                                                                  test-remote");
    }
    ensure!(missing.is_empty(), "missing: {}", missing.join(", "));
    Ok(())
}
