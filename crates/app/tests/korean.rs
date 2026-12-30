//! With the interface in Korean, no sentence of the program is in English.
mod common;
use common::{Env, Tui};

const KOREAN: &str = "[language]\ninterface = 'ko'";

/// Words that are names, in every language. A new name of a tool or setting
/// stands alone and passes without being listed here.
const NAMES: &[&str] = &[
    "Claude Code",
    "Ubuntu",
    "Linux",
    "Windows Service",
    "Model Context Protocol",
    "Agent2Agent",
    "A titled talk",
    "Hello! I heard you.",
    "Alt Enter",
    "Shift Tab",
    "git worktree",
    "default, off, command",
    "echo ok",
    "Which color",
    "ask me",
];

/// Programs that `doctor` finds. Which ones depends on the machine.
const PROGRAMS: &[&str] = &["bash", "sh", "zsh", "pwsh", "powershell", "cmd"];

fn hangul(c: char) -> bool {
    matches!(c, '\u{ac00}'..='\u{d7a3}' | '\u{3130}'..='\u{318f}')
}

/// The longest row of English words of a line, without what is written as
/// code, a path, a flag or a name.
fn words_in_a_row(line: &str) -> usize {
    let mut line = line.to_string();
    for n in NAMES {
        line = line.replace(n, "·");
    }
    // Code, and what a model or a person wrote.
    let parts: Vec<&str> = line.split('`').step_by(2).collect();
    let (mut most, mut row) = (0, 0);
    for w in parts.join(" · ").split(' ') {
        let w = w.trim_matches(|c: char| "()[]:;,.?!'\"".contains(c));
        let word = w.len() > 1 && w.chars().all(|c| c.is_ascii_alphabetic() || c == '\'') && !PROGRAMS.contains(&w);
        row = if word { row + 1 } else { 0 };
        most = most.max(row);
    }
    most
}

#[track_caller]
fn korean(what: &str, shown: &str) {
    if std::env::var_os("HEALIX_SHOW").is_some() {
        println!("===== {what}\n{shown}");
    }
    let english: Vec<&str> = shown
        .lines()
        .filter(|l| {
            let n = words_in_a_row(l);
            n >= 3 || n == 2 && !l.chars().any(hangul)
        })
        .collect();
    if std::env::var_os("HEALIX_SHOW").is_none() {
        assert!(
            english.is_empty(),
            "{what}: English in the Korean interface:\n{}\n--- of ---\n{shown}",
            english.join("\n")
        );
    } else if !english.is_empty() {
        println!("##### ENGLISH {what}\n{}", english.join("\n"));
    }
}

#[test]
fn the_check_finds_english_and_passes_names() {
    for bad in ["the daemon is not running", "LAST RESULT", "오류: no such task here", "Approve this?"] {
        let n = words_in_a_row(bad);
        assert!(n >= 3 || n == 2 && !bad.chars().any(hangul), "{bad}");
    }
    for good in ["ID  R2  ses_0a1", "healix.language.interface", "`session undo` 로 되돌립니다", "/home/a b/c"] {
        let n = words_in_a_row(good);
        assert!(n < 2 || n == 2 && good.chars().any(hangul), "{good}");
    }
}

fn out(e: &Env, args: &[&str]) -> String {
    let o = e.run(args);
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn commands_of_the_command_line_answer_in_korean() {
    let e = Env::with(KOREAN);
    e.daemon();
    out(&e, &["run", "hi"]);
    for args in [
        &["status"][..],
        &["session", "list"],
        &["tasks"],
        &["clients"],
        &["approval", "list"],
        &["grant", "list"],
        &["grant", "report"],
        &["workspace", "list"],
        &["process", "list"],
        &["agent", "list"],
        &["agent", "definitions"],
        &["monitor", "list"],
        &["schedule", "list"],
        &["incident", "list"],
        &["report", "list"],
        &["notification", "list"],
        &["learning", "list"],
        &["policy", "status"],
        &["policy", "pause"],
        &["policy", "resume"],
        &["memory", "files"],
        &["memory", "search", "x"],
        &["mcp", "list"],
        &["hooks"],
        &["usage"],
        &["config", "validate"],
        &["provider", "list"],
        &["model", "list"],
        &["remote", "list"],
        &["a2a", "list"],
        &["data", "check"],
        &["daemon", "status"],
        &["daemon", "start"],
        &["session", "show", "nothing"],
        &["task", "show", "nothing"],
        &["approval", "show", "nothing"],
        &["session", "delete", "nothing"],
        &["grant", "show", "nothing"],
        &["grant", "withdraw", "nothing"],
        &["grant", "add", "ls"],
        &["workspace", "show", "nothing"],
        &["monitor", "show", "nothing"],
        &["monitor", "add", "m"],
        &["schedule", "add", "s"],
        &["incident", "show", "nothing"],
        &["skill", "show", "nothing"],
        &["remote", "show", "nothing"],
        &["memory", "allow", "nothing"],
        &["init"],
    ] {
        korean(&args.join(" "), &out(&e, args));
    }
}

#[test]
fn a_conversation_is_in_korean() {
    let e = Env::with(KOREAN);
    e.daemon();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 80, 200);
    korean("start", &t.wait("›"));
    for command in [
        "/help",
        "hi",
        "/status",
        "/session",
        "/sessions",
        "/tasks",
        "/jobs",
        "/clients",
        "/workspace",
        "/context",
        "/memory",
        "/agents",
        "/hooks",
        "/grants",
        "/approvals",
        "/monitor",
        "/schedule",
        "/incidents",
        "/report",
        "/skills",
        "/mcp",
        "/a2a",
        "/remotes",
        "/diff",
        "/undo",
        "/redo",
        "/commands",
        "/compact show",
        "/compact",
        "/model",
        "/permissions",
        "/steps",
        "/usage",
        "/doctor",
        "/foreground",
        "/cancel",
        "/pause",
        "/resume x",
        "/logs nothing",
        "/grants withdraw nothing",
        "/memory delete nothing",
        "/nosuch",
        "/session show",
        "/copy 9",
        "/export",
        "!echo ok",
        "ask me",
    ] {
        t.line("/clear");
        std::thread::sleep(std::time::Duration::from_millis(500));
        t.line(command);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        // The next /clear can otherwise become part of the previous
        // command under load. Require each lookup to have finished.
        match command {
            "/logs nothing" => {
                t.wait("작업 \"nothing\"이(가) 없습니다");
            }
            "/grants withdraw nothing" => {
                t.wait("사전 승인 \"nothing\"이(가) 없습니다");
            }
            _ => {}
        }
        korean(command, &t.screen());
        if ["/model", "/permissions", "ask me"].contains(&command) {
            t.send("\x1b");
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
}

#[test]
fn the_dashboard_is_in_korean() {
    let e = Env::with(KOREAN);
    e.daemon();
    out(&e, &["run", "hi"]);
    let t = Tui::spawn(&e.home(), &e.work(), &["dashboard"], 80, 40);
    std::thread::sleep(std::time::Duration::from_secs(3));
    korean("overview", &t.screen());
    for key in ["2", "3", "4", "5", "6", "7", "8", "?", "\x1b", "3", " ", "n", "\x1b", ":"] {
        t.send(key);
        std::thread::sleep(std::time::Duration::from_millis(700));
        korean(&format!("key {key:?}"), &t.screen());
    }
}

/// What a project's files get wrong is listed in Korean, and `events` says
/// what happened in Korean.
#[test]
fn lists_of_problems_and_events_are_in_korean() {
    let e = Env::with(KOREAN);
    let put = |file: &str, text: &str| {
        let file = e.work().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    put(".claude/skills/broken.md", "---\nname: broken\n---\nDo it.\n");
    put(".claude/commands/empty.md", "");
    put(".claude/agents/nameless.md", "---\nname: nameless\n---\nWork.\n");
    put(".mcp.json", r#"{"mcpServers": {"web": {"type": "sse", "url": "http://localhost:1"}}}"#);
    put(".claude/settings.json", r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "sh big.sh"}]}]}}"#);
    put("big.sh", &"#".repeat(5 << 20));
    e.daemon();
    out(&e, &["run", "hi"]);
    out(&e, &["mcp", "approve", "web", "--yes"]);
    let cases = [
        (&["skill", "list"][..], "description이 필요합니다", "description is required"),
        (&["commands"], "명령에 내용이 없습니다", "the command has no text"),
        (&["agent", "definitions"], "설명이 없습니다", "it has no description"),
        (&["mcp", "list"], "전송 방식은", "invalid"),
        (&["hooks"], "MiB를 넘습니다", "MiB of files"),
        (&["events"], "세션 생성", "session.created"),
    ];
    for (args, said, english) in cases {
        let shown = out(&e, args);
        assert!(shown.contains(said) && !shown.contains(english), "{args:?}:\n{shown}");
    }
    // JSON keeps the English text.
    let v = e.json(&["agent", "definitions"]);
    assert_eq!(v["left"][0]["detail"], "it has no description", "{v}");
}

#[test]
fn json_output_stays_in_english() {
    let e = Env::with(KOREAN);
    e.daemon();
    for args in [
        &["--json", "init"][..],
        &["--json", "run", ""],
        &["--json", "grant", "add", "ls"],
        &["--json", "provider", "test", "nope"],
        &["--json", "session", "show", "nothing"],
        &["--json", "doctor"],
    ] {
        // The directories of the test have Korean names.
        let shown = out(&e, args).replace("한글", "").replace("작업", "");
        assert!(!shown.chars().any(hangul), "{args:?}: {shown}");
        // It tells which language is set.
        assert!(!args.contains(&"doctor") || shown.contains("ko (configured)"), "{shown}");
    }
}

#[test]
fn invalid_numbers_and_web_addresses_explain_the_expected_input() {
    let e = Env::with(KOREAN);
    for (args, hint) in [
        (&["session", "list", "--limit", "many"][..], "정수"),
        (&["task", "list", "--limit", "18446744073709551616"], "18446744073709551615"),
        (&["run", "--max-steps", "4294967296", "hi"], "4294967295"),
        (&["web", "--port", "65536"], "65535"),
        (&["web", "--host", "localhost"], "127.0.0.1"),
    ] {
        let o = e.run(args);
        let shown = String::from_utf8(o.stderr).unwrap();
        assert_eq!(o.status.code(), Some(2), "{args:?} {shown}");
        assert!(o.stdout.is_empty());
        assert!(shown.contains(hint), "{args:?} {shown}");
        korean(&args.join(" "), &shown);

        let o = e.cmd(&["--json"]).args(args).output().unwrap();
        assert_eq!(o.status.code(), Some(2));
        assert!(o.stderr.is_empty());
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["code"], 2);
        let error = v["error"].as_str().unwrap();
        assert!(error.contains("invalid value") && !error.chars().any(hangul), "{error}");
    }
}

#[test]
fn provider_diagnostics_keep_the_detail_and_json_contract() {
    let e = Env::with(KOREAN);
    std::fs::write(e.dir.path().join("script.json"), r#"[{"when":"","error":"auth"}]"#).unwrap();
    for args in [&["provider", "test", "mock"][..], &["doctor", "--online"]] {
        let shown = out(&e, args);
        assert!(shown.contains("인증 실패") && shown.contains("simulated"), "{args:?} {shown}");
        assert!(!shown.contains("authentication failed"), "{shown}");
    }
    let machine = e.run(&["--json", "provider", "test", "mock"]);
    assert_eq!(machine.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&machine.stdout).unwrap();
    assert_eq!(v[0]["ok"], false);
    assert_eq!(v[0]["error"], "authentication failed: simulated");
}

#[test]
fn unknown_model_points_to_the_list_in_korean() {
    let e = Env::with(KOREAN);
    let shown = out(&e, &["model", "select", "mock/"]);
    assert!(shown.contains("mock/") && shown.contains("model list") && shown.contains("모델"), "{shown}");
    assert!(!shown.contains("unknown provider"), "{shown}");
    let machine = e.run(&["--json", "model", "select", "mock/"]);
    assert_eq!(machine.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&machine.stdout).unwrap();
    assert_eq!(v["error"], "not configured: unknown provider or model in \"mock/\"");
}

#[test]
fn settings_errors_explain_the_problem_without_changing_the_file() {
    let e = Env::with(KOREAN);
    let path = e.home().join("config/settings.json");
    let original = std::fs::read(&path).unwrap();
    for (key, value, hint, english) in [
        ("healix.version", "999", "999", "newer than this program supports"),
        ("healix.model.provider.bad", "false", "객체", "is not an object"),
        ("healix.model", "false", "설정", "invalid configuration"),
    ] {
        let args = ["config", "set", key, value];
        let o = e.run(&args);
        let shown = String::from_utf8(o.stderr).unwrap();
        assert_eq!(o.status.code(), Some(1), "{shown}");
        assert!(shown.contains(hint) && shown.contains("설정") && !shown.contains(english), "{shown}");
        let o = e.cmd(&["--json"]).args(args).output().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["code"], 1);
        assert!(v["error"].as_str().unwrap().contains(english), "{v}");
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
}

#[test]
fn usage_after_an_extra_argument_labels_options_in_korean() {
    let e = Env::with(KOREAN);
    let o = e.run(&["task", "logs", "nothing", "/clear"]);
    let shown = String::from_utf8(o.stderr).unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(shown.contains("사용법") && shown.contains("[옵션]") && shown.contains("/clear"), "{shown}");
    korean("task logs nothing /clear", &shown);
}
