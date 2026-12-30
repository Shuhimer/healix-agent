//! A bounded multi-turn check. Never include model output or provider errors in the report.
use super::*;
use std::collections::HashSet;

#[derive(Default)]
struct Conversation {
    session: Option<String>,
    receipts: HashSet<String>,
}

impl Conversation {
    fn accept(&mut self, v: &Value, expected: &str) -> Result<()> {
        ensure!(v["state"] == "completed" && v["pending_save"] != true, "turn incomplete or not saved");
        ensure!(v["result_truncated"] == false, "incomplete answer");
        let id = |key: &str| v[key].as_str().filter(|s| !s.is_empty()).context("missing receipt");
        let session = id("session")?;
        ensure!(self.session.as_deref().is_none_or(|s| s == session), "session changed");
        ensure!(self.receipts.insert(id("task")?.to_owned()), "duplicate task");
        ensure!(v["result"].as_str().map(str::trim) == Some(expected), "wrong recall or turn number");
        self.session.get_or_insert_with(|| session.to_owned());
        Ok(())
    }
}

pub(super) fn run(exe: &Path, config: &Value, count: u32, report: &mut Report) -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("healix-endurance-").tempdir()?;
    let p = Program { exe: exe.into(), home: tmp.path().join("home"), dir: tmp.path().join("work") };
    std::fs::create_dir_all(&p.home)?;
    std::fs::create_dir_all(&p.dir)?;
    std::fs::write(p.home.join("settings.json"), config.to_string())?;
    ensure!(p.start(&["daemon", "start"]).output()?.status.success(), "could not start test daemon");
    let mut chat = Conversation::default();
    let mut previous = [0; 5];
    for n in 1..=count {
        let prompt = if n == 1 {
            "Turn 001. Remember the marker MOSS-714. Reply only MOSS-714/001. Never use tools.".to_owned()
        } else {
            format!(
                "Turn {n:03}. Reply only with the original marker, a slash and this three-digit turn number. No tools."
            )
        };
        let mut args = vec!["--json", "run"];
        if let Some(id) = &chat.session {
            args.extend(["--session", id]);
        }
        args.push(&prompt);
        let (status, seconds, value) = turn(&p, &args)?;
        let result = match status {
            None => Err(anyhow::anyhow!("turn timed out")),
            Some(s) if !s.success() => Err(anyhow::anyhow!("command failed")),
            Some(_) => chat.accept(&value, &format!("MOSS-714/{n:03}")),
        };
        let failed = result.is_err();
        // Read cumulative counters from the isolated daemon. Steps are
        // not request counts and open approvals exclude resolved ones.
        let usage = p.json(&["usage"]).map_err(|_| anyhow::anyhow!("usage unavailable"))?;
        let rows = usage["usage"].as_array().context("missing usage")?;
        let sum = |key: &str| rows.iter().filter_map(|r| r[key].as_u64()).sum::<u64>();
        let approvals =
            p.json(&["approval", "list", "--all"]).map_err(|_| anyhow::anyhow!("approval list unavailable"))?;
        let asked = approvals.as_array().context("missing approvals")?.len() as u64;
        let totals = [sum("requests"), sum("input"), sum("cached"), sum("output"), asked];
        let mut delta = [0; 5];
        for (i, total) in totals.iter().enumerate() {
            delta[i] = total.checked_sub(previous[i]).context("usage counters decreased")?;
        }
        previous = totals;
        let [requests, input, cached, output, asked] = delta;
        println!("turn {n}/{count} in {seconds:.2}s");
        report.runs.push(Run {
            case: format!("recall-{n:03}"),
            problem: result.err().map(|e| e.to_string()),
            seconds,
            input,
            output,
            requests,
            cached,
            asked,
            ..Run::default()
        });
        if failed {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_replay_session_switch_and_incomplete_answers() {
        let mut chat = Conversation::default();
        let mut v = json!({"session":"s","task":"a","result":"first","state":"completed","result_truncated":false});
        chat.accept(&v, "first").unwrap();
        assert!(chat.accept(&v, "first").is_err());
        v["task"] = json!("b");
        for (key, value) in [
            ("session", json!("other")),
            ("pending_save", json!(true)),
            ("result_truncated", json!(true)),
            ("state", json!("failed")),
        ] {
            let mut bad = v.clone();
            bad[key] = value;
            assert!(chat.accept(&bad, "first").is_err());
        }
        v["result"] = json!("private model text");
        assert!(!chat.accept(&v, "next").unwrap_err().to_string().contains("private"));
    }
}
