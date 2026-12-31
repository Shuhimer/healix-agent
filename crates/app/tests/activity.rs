//! The inspector owns navigation, never the draft or the running task.
mod common;
use common::*;

#[test]
fn inspect_and_return_to_an_unsent_draft() {
    let e = Env::new();
    let t = e.tui(&["--standalone"]);
    t.wait("? keys");
    t.send("unfinished");
    t.wait("unfinished");
    t.send("\x0f");
    t.wait("Activity");
    assert!(t.alternate());
    t.send("\r\x1b");
    t.wait("unfinished");
    assert!(!t.alternate());
}

#[test]
fn move_an_operator_command_from_the_inspector_and_stop_the_job() {
    let e = Env::new();
    let t = e.tui(&["--standalone"]);
    t.wait("? keys");
    t.line(if cfg!(windows) { "!ping -n 61 127.0.0.1" } else { "!sleep 60" });
    t.wait("Running");
    t.wait("Ctrl+O details");
    t.send("\x0f");
    t.wait("b background");
    t.send("b");
    t.wait_until("background job", |s| s.contains("proc_") && s.contains("x stop"));
    t.send("x");
    t.wait("y confirm");
    t.send("y");
    // The confirmation itself already hides "x stop". Sending Esc in
    // that frame can combine with the preceding y in a terminal input batch.
    t.wait_until("job stopped", |s| {
        !s.contains("x stop")
            && !s.contains("y confirm")
            && s.lines()
                .any(|line| line.contains("proc_") && (line.contains(" · Failed") || line.contains(" · Completed")))
    });
    // Check that the inspector still handles input after the process exits.
    // Wait for a fresh frame with the stopped job selected before leaving.
    t.send("\r");
    t.wait_until("selected stopped job", |s| {
        s.lines().any(|line| line.contains("> proc_") && (line.contains(" · Failed") || line.contains(" · Completed")))
    });
    t.send("\x1b");
    t.wait("? keys");
    assert!(!t.alternate());
}

#[test]
fn quiet_children_keep_time_after_the_parent_replies() {
    let e = Env::with("[agent]\nauto_title=false");
    std::fs::write(
        e.dir.path().join("script.json"),
        r#"[
        {"when":"delegate","step":0,"tool_calls":[{"name":"tool_search","arguments":{"query":"agent_spawn"}}]},
        {"when":"delegate","step":1,"tool_calls":[
          {"name":"agent_spawn","arguments":{"role":"alpha","task":"stay quiet one"}},
          {"name":"agent_spawn","arguments":{"role":"beta","task":"stay quiet two"}}]},
        {"when":"stay quiet","until":"release","text":"child finished"},
        {"when":"","text":"parent finished"}
    ]"#,
    )
    .unwrap();
    let t = e.tui(&["--standalone"]);
    t.wait("? keys");
    t.line("delegate");
    t.wait("parent finished");
    let seconds = |s: &str| {
        s.lines()
            .filter_map(|line| {
                let (_, n) = line.split_once("Running · (")?;
                n.split_once("s)")?.0.parse::<u64>().ok()
            })
            .collect::<Vec<_>>()
    };
    let before = seconds(&t.wait_until("two running children", |s| seconds(s).len() == 2));
    let start = std::time::Instant::now();
    t.wait_until("both elapsed times advance without input", |s| {
        assert!(start.elapsed().as_secs() < 6, "{s}");
        let now = seconds(s);
        now.len() == 2 && now.iter().zip(&before).all(|(n, old)| *n >= old + 2)
    });
    std::fs::write(e.dir.path().join("release"), "").unwrap();
}

#[test]
fn answer_emphasis_and_links_keep_destinations_visible() {
    for mono in [false, true] {
        let e = Env::with(if mono { "[ui]\ntheme='mono'" } else { "" });
        std::fs::write(
            e.dir.path().join("script.json"),
            r#"[{"when":"","text":"*기울임* [문서](https://example.org/a(b))\n```\n*literal* [raw](./path)\n```"}]"#,
        )
        .unwrap();
        let t = Tui::spawn_with(&e.home(), &e.work(), &["--standalone"], 100, 30, |cmd| {
            cmd.env_remove("NO_COLOR");
        });
        t.wait("? keys");
        t.line("markdown");
        let s = t.wait("*literal* [raw](./path)");
        if mono {
            assert!(s.contains("*기울임* [문서](https://example.org/a(b))"), "{s}");
        } else {
            assert!(s.contains("기울임 문서 (https://example.org/a(b))"), "{s}");
            #[cfg(unix)]
            assert!(t.has_written("\x1b[3m기울임"));
        }
    }
}
