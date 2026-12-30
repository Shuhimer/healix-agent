//! Measure the two observations around a no-op command on disposable files.
//! cargo run -p healix-agent --example workspace_scan -- 30
use healix_agent::made::{Before, Made, Now};
use std::fs;
use std::time::Instant;

fn main() -> std::io::Result<()> {
    let rounds = std::env::args().nth(1).map_or(30, |s| s.parse::<usize>().expect("rounds"));
    assert!(rounds > 0);
    for count in [1_000, 9_000, 50_000] {
        let mut first = Vec::new();
        let mut repeat = Vec::new();
        for _ in 0..rounds {
            let tmp = tempfile::tempdir()?;
            let root = tmp.path().join("repo");
            let git = root.join(".git");
            fs::create_dir_all(&git)?;
            fs::write(git.join("HEAD"), "ref: refs/heads/main")?;
            let tree = root.join("linked");
            fs::create_dir(&tree)?;
            fs::create_dir_all(git.join("worktrees/linked"))?;
            fs::write(tree.join(".git"), "gitdir: ../.git/worktrees/linked")?;
            fs::write(git.join("worktrees/linked/commondir"), "../..")?;
            let origin = root.join("untracked");
            fs::write(&origin, "untracked")?;
            for n in 0..count / 100 {
                let dir = root.join(n.to_string());
                fs::create_dir(&dir)?;
                for i in 0..100 {
                    fs::write(dir.join(i.to_string()), b"")?;
                }
            }
            for samples in [&mut first, &mut repeat] {
                let start = Instant::now();
                let prior = Before::new(&root, &Made::default());
                let after = prior.after();
                samples.push(start.elapsed().as_micros());
                assert_eq!(after.now(&origin), Now::Other);
            }
        }
        for (label, mut samples) in [("first", first), ("repeat", repeat)] {
            samples.sort_unstable();
            println!(
                "{count} {label} n={rounds} p50={}us p95={}us",
                samples[rounds.div_ceil(2) - 1],
                samples[(rounds * 95).div_ceil(100) - 1],
            );
        }
    }
    Ok(())
}
