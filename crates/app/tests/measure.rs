//! Figures of the real program: `cargo xtask measure`. They are reported, not
//! judged, except where something is plainly broken.
mod common;
use common::*;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const HOSTS: usize = 10;

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 10_000.0).round() / 10.0
}
/// Median and slowest of several runs.
fn repeat(what: &str, n: usize, mut f: impl FnMut() -> Duration) {
    let mut v: Vec<Duration> = (0..n).map(|_| f()).collect();
    v.sort();
    println!("measured: {what}: median {} ms, slowest {} ms of {n}", ms(v[n / 2]), ms(v[n - 1]));
}
fn timed(f: impl FnOnce()) -> Duration {
    let t = Instant::now();
    f();
    t.elapsed()
}
/// Processor seconds used and resident MiB.
#[cfg(target_os = "linux")]
fn usage(pid: u32) -> (f64, f64) {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let f: Vec<&str> = stat.rsplit(')').next().unwrap().split_whitespace().collect();
    let ticks: f64 = f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap();
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let kb = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .unwrap()
        .trim()
        .trim_end_matches(" kB")
        .parse::<f64>()
        .unwrap();
    (ticks / 100.0, kb / 1024.0)
}
#[cfg(not(target_os = "linux"))]
fn usage(_: u32) -> (f64, f64) {
    (0.0, 0.0)
}

#[test]
#[ignore = "takes a minute and wants a release build; run `cargo xtask measure`"]
fn measure() {
    let e = Env::new();
    repeat("start of the program (`version`)", 15, || timed(|| drop(e.ok(&["version"]))));
    repeat("`run` without a daemon, model answers at once", 5, || timed(|| drop(e.ok(&["run", "hello"]))));
    repeat("start of the daemon until it accepts clients", 5, || {
        let t = timed(|| drop(e.ok(&["daemon", "start"])));
        e.ok(&["daemon", "stop"]);
        t
    });

    let envs: Vec<Env> = (0..HOSTS).map(|_| Env::new()).collect();
    std::thread::scope(|s| {
        for e in &envs {
            s.spawn(move || {
                e.daemon();
                for n in 0..10 {
                    e.ok(&["session", "create", &format!("s{n}")]);
                }
                for n in 0..100 {
                    e.ok(&[
                        "monitor",
                        "add",
                        &format!("m{n}"),
                        "--tcp",
                        "127.0.0.1:1",
                        "--interval",
                        "10s",
                        "--on-event",
                        "record",
                    ]);
                }
                let mut last = String::new();
                for n in 0..50 {
                    let t = e.json(&["run", "--session", &format!("s{}", n % 10), "--background", "hello"]);
                    last = t["id"].as_str().unwrap().into();
                }
                e.wait_task(&last, "completed");
            });
        }
    });
    let a = &envs[0];
    for (n, e) in envs.iter().enumerate().skip(1) {
        let bridge = format!("'{}' --home '{}' bridge --stdio", BIN, e.home().display());
        a.ok(&["remote", "add", &format!("h{n}"), "--command", &bridge]);
    }
    let pid = |e: &Env| e.json(&["daemon", "status"])["pid"].as_u64().unwrap() as u32;
    repeat("one request to the daemon (`daemon status`)", 15, || timed(|| drop(a.ok(&["daemon", "status"]))));
    repeat("one request through a bridge process", 10, || timed(|| drop(a.ok(&["-r", "h1", "daemon", "status"]))));
    repeat("attach until the session is shown", 10, || {
        let t = Instant::now();
        let mut s = a.tui(&["attach", "s1"]);
        s.wait("local/s1");
        let d = t.elapsed();
        s.send("\x02d");
        s.exit_code();
        d
    });
    let open = || Tui::spawn(&a.home(), &a.work(), &["dashboard", "--view", "sessions"], 140, 40);
    repeat("dashboard until the first screen", 5, || {
        let t = Instant::now();
        let mut d = open();
        d.wait("Sessions");
        let r = t.elapsed();
        d.send("q");
        d.exit_code();
        r
    });
    repeat("dashboard until all 10 hosts and 100 sessions are there", 5, || {
        let t = Instant::now();
        let mut d = open();
        d.wait_until("everything", |s| s.contains("Hosts 10/10") && s.contains("Sessions (100)"));
        let r = t.elapsed();
        d.send("q");
        d.exit_code();
        r
    });

    let d = open();
    d.wait_until("everything", |s| s.contains("Hosts 10/10") && s.contains("Sessions (100)"));
    let dash = d.pid();
    let quiet = usage(dash);
    std::thread::sleep(Duration::from_secs(5));
    let after = usage(dash);
    println!("measured: dashboard at rest: {:.1} % of one processor, {:.0} MiB", (after.0 - quiet.0) * 20.0, after.1);
    let keys = |what: &str| {
        let mut on = false;
        repeat(what, 20, || {
            on = !on;
            // Monitors has 1000 rows, sessions 100.
            let (key, text) = if on { ("5", "Monitors (1000)") } else { ("3", "Sessions (100)") };
            let t = Instant::now();
            d.send(key);
            d.wait(text);
            t.elapsed()
        });
    };
    keys("key until the other view is shown, at rest");

    // About a hundred events per second over all daemons.
    let events = || -> i64 {
        let last = |e: &Env| {
            let s = e.ok(&["--json", "events"]);
            serde_json::from_str::<serde_json::Value>(s.lines().last()?).ok()?["seq"].as_i64()
        };
        envs.iter().filter_map(last).sum()
    };
    let stop = std::sync::atomic::AtomicBool::new(false);
    let before = (events(), usage(dash), usage(pid(a)), Instant::now());
    std::thread::scope(|s| {
        for e in &envs {
            let stop = &stop;
            s.spawn(move || {
                let mut n = 0;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    n += 1;
                    e.ok(&["run", "--session", &format!("s{}", n % 10), "--background", "hello"]);
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
        }
        std::thread::sleep(Duration::from_secs(3));
        keys("key until the other view is shown, under load");
        d.send("3");
        std::thread::sleep(Duration::from_secs(5));
        let secs = before.3.elapsed().as_secs_f64();
        let (u, v) = (usage(dash), usage(pid(a)));
        println!("measured: load of {:.0} events per second for {secs:.0} s", (events() - before.0) as f64 / secs);
        println!(
            "measured: dashboard under load: {:.1} % of one processor, {:.0} MiB",
            (u.0 - before.1.0) / secs * 100.0,
            u.1
        );
        println!(
            "measured: one daemon under load, with 100 monitors: {:.1} % of one processor, {:.0} MiB",
            (v.0 - before.2.0) / secs * 100.0,
            v.1
        );
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    d.wait_until("no gaps", |s| s.contains("Hosts 10/10"));

    // From an action on another host to its line in the dashboard.
    repeat("new session on a host until the dashboard shows it", 5, || {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(101);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut c: Child =
            envs[n % HOSTS].cmd(&["session", "create", &format!("new{n}")]).stdout(Stdio::null()).spawn().unwrap();
        let t = Instant::now();
        d.wait(&format!("Sessions ({n})"));
        let r = t.elapsed();
        c.wait().unwrap();
        r
    });
}
