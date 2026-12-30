//! The dashboard without a terminal: state, dialogs and rendering.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use healix_client::{Event, Hello, LinkState};
use healix_core::Lang;
use healix_tui::app::{Effect, Modal, Mode, Purpose, Scope, Ui};
use healix_tui::keys::Keys;
use healix_tui::model::{Fresh, Kind, Profile, Ref, Update};
use healix_tui::prefs::{self, Store};
use healix_tui::rows::View;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::time::Instant;

fn ui(hosts: &[&str]) -> Ui {
    let mut ui = Ui::new(Lang::En, Keys::new(&Default::default()).0, Store { prefs_file: None, cache_file: None });
    ui.set_profiles(
        hosts
            .iter()
            .map(|n| Profile {
                name: n.to_string(),
                local: *n == "local",
                transport: "test".into(),
                environment: if n.starts_with("prod") { "production".into() } else { String::new() },
                groups: if n.starts_with("prod") { vec!["live".into()] } else { vec![] },
                enabled: true,
                ..Default::default()
            })
            .collect(),
    );
    ui
}
fn hello(server: &str) -> Box<Hello> {
    Box::new(Hello { server_id: server.into(), hostname: server.into(), version: "1".into(), ..Default::default() })
}
fn session(id: &str, name: &str, state: &str) -> Value {
    json!({"id": id, "name": name, "state": state, "workspace": "C:\\작업\\repo", "model": "m", "profile": "coding", "updated_at": healix_core::now()})
}
fn live(ui: &mut Ui, host: &str, server: &str, v: Value) {
    ui.update(host, Update::State(LinkState::Connected { latency_ms: 3 }));
    ui.update(host, Update::Snapshot(hello(server), v));
    ui.refresh(true);
}
fn event(seq: i64, kind: &str, session: &str, payload: Value) -> Update {
    Update::Event(Event {
        seq,
        at: healix_core::now(),
        kind: kind.into(),
        session: session.into(),
        payload,
        task: None,
        v: 1,
    })
}
fn shot(ui: &mut Ui, w: u16, h: u16) -> String {
    ui.refresh(true);
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| healix_tui::draw::draw(f, ui)).unwrap();
    let b = t.backend().buffer();
    let mut out = String::new();
    for y in 0..h {
        let mut skip = 0;
        for x in 0..w {
            let s = b[(x, y)].symbol();
            if skip > 0 {
                skip -= 1;
                continue;
            }
            skip = healix_core::text::width(s).saturating_sub(1);
            out.push_str(s);
        }
        out.push('\n');
    }
    out
}
fn press(ui: &mut Ui, keys: &str) -> Vec<Effect> {
    let mut out = vec![];
    for k in keys.split(' ') {
        let (m, k) = k.strip_prefix("ctrl+").map_or((KeyModifiers::NONE, k), |k| (KeyModifiers::CONTROL, k));
        let code = match k {
            "enter" => KeyCode::Enter,
            "pgup" => KeyCode::PageUp,
            "pgdn" => KeyCode::PageDown,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "esc" => KeyCode::Esc,
            "tab" => KeyCode::Tab,
            "down" => KeyCode::Down,
            "right" => KeyCode::Right,
            "left" => KeyCode::Left,
            k => KeyCode::Char(k.chars().next().unwrap()),
        };
        out.extend(ui.key(KeyEvent::new(code, m)));
        ui.refresh(true);
    }
    out
}
fn attached(e: &[Effect]) -> Option<(&Ref, Mode)> {
    e.iter().find_map(|e| if let Effect::Attach { target, mode } = e { Some((target, *mode)) } else { None })
}

#[test]
fn same_names_on_several_hosts_stay_apart() {
    let mut ui = ui(&["local", "prod-1", "prod-2"]);
    live(&mut ui, "local", "srv_l", json!({"sessions": [session("ses_1", "backend", "idle")]}));
    live(&mut ui, "prod-1", "srv_1", json!({"sessions": [session("ses_1", "backend", "running")]}));
    press(&mut ui, "3");
    // One host is missing: the others still work, and the gap is visible.
    ui.update(
        "prod-2",
        Update::State(LinkState::Failed { kind: healix_client::ErrorKind::Unauthorized, reason: "key refused".into() }),
    );
    let s = shot(&mut ui, 140, 35);
    assert!(s.contains("Hosts 2/3") && s.contains("Sessions (2)"), "{s}");
    let e = press(&mut ui, "enter");
    let a = attached(&e).unwrap().0.clone();
    let other = if ui.index == 0 { "down enter" } else { "k enter" };
    let e = press(&mut ui, other);
    let b = attached(&e).unwrap().0.clone();
    assert_eq!((a.id == b.id, a.host != b.host, a.server != b.server), (true, true, true));
    ui.scope = Scope::Group("live".into());
    ui.invalidate();
    assert!(shot(&mut ui, 140, 35).contains("Sessions — #live (1)"));
}

#[test]
fn tokens_of_a_turn_are_counted_once() {
    let mut ui = ui(&["local"]);
    live(&mut ui, "local", "srv", json!({"sessions": [session("ses_1", "backend", "running")]}));
    // `input` is the sum of the turn, `step` the request that just ended.
    for (n, input) in [(5, 100), (6, 300)] {
        let step = json!({"input": input - (n - 5) * 100, "output": 10, "cached": (n - 5) * 90});
        ui.update("local", event(n, "usage", "ses_1", json!({"input": input, "output": 10 * (n - 4), "step": step})));
    }
    press(&mut ui, "3");
    let s = shot(&mut ui, 160, 45);
    assert!(s.contains("300 in (90 from cache), 20 out"), "{s}");
}

#[test]
fn two_ways_to_one_daemon_are_counted_once() {
    let mut ui = ui(&["local", "loop"]);
    for h in ["local", "loop"] {
        live(&mut ui, h, "srv_same", json!({"sessions": [session("ses_1", "backend", "idle")]}));
    }
    assert_eq!((ui.totals().live, ui.totals().sessions), (2, 1));
    press(&mut ui, "3");
    assert_eq!(ui.lines.len(), 1);
}

#[test]
fn selection_follows_the_session_not_the_row() {
    let mut ui = ui(&["local"]);
    let all: Vec<Value> = (0..50).map(|i| session(&format!("ses_{i:02}"), &format!("s{i:02}"), "idle")).collect();
    live(&mut ui, "local", "srv", json!({"sessions": all}));
    press(&mut ui, "3 down down down");
    let r = ui.selection().unwrap();
    ui.update("local", event(5, "session.created", "ses_new", session("ses_new", "aaa", "running")));
    ui.update("local", event(6, "session.updated", &r.id.clone(), session(&r.id, "zzz", "running")));
    ui.refresh(true);
    assert_eq!(ui.selection().unwrap(), r);
    assert_eq!(ui.lines.len(), 51);
}

#[test]
fn another_daemon_under_the_same_name_gets_nothing() {
    let mut ui = ui(&["prod-1"]);
    live(&mut ui, "prod-1", "srv_old", json!({"sessions": [session("ses_1", "db", "running")]}));
    press(&mut ui, "3 x");
    assert!(matches!(ui.modal, Some(Modal::Confirm { word: Some(_), .. })), "production needs the name typed");
    // A pod was replaced while the question was open.
    live(&mut ui, "prod-1", "srv_new", json!({"sessions": [session("ses_1", "db", "running")]}));
    assert!(ui.modal.is_none());
    assert!(press(&mut ui, "enter").iter().all(|e| !matches!(e, Effect::Call(_))));
}

#[test]
fn destructive_requests_need_a_deliberate_answer() {
    let mut ui = ui(&["local"]);
    live(&mut ui, "local", "srv", json!({"sessions": [session("ses_1", "db", "running")]}));
    assert!(press(&mut ui, "3 x enter").is_empty(), "the first choice is to do nothing");
    let e = press(&mut ui, "x right enter");
    let Some(Effect::Call(c)) = e.first() else { panic!("{:?}", e.len()) };
    assert_eq!(
        (c.method, c.target.server.as_str(), c.params["session"].as_str()),
        ("session.stop", "srv", Some("ses_1"))
    );
}

#[test]
fn a_korean_letter_confirms_nothing_by_accident() {
    let stops = |e: Vec<Effect>| e.iter().any(|e| matches!(e, Effect::Call(_)));
    let pause = || std::thread::sleep(std::time::Duration::from_millis(600));
    let mut ui = ui(&["local"]);
    live(&mut ui, "local", "srv", json!({"sessions": [session("ses_1", "db", "running")]}));
    // The input method gives the letter away together with the next key. Whoever
    // pressed that has not seen the question yet.
    for keys in ["3 ㅌ down enter", "ㅛ enter", "y enter", "right enter"] {
        assert!(!stops(press(&mut ui, keys)), "{keys}");
        assert!(ui.modal.is_some(), "{keys}: the question is still there");
    }
    pause();
    assert!(!stops(press(&mut ui, "enter")) && ui.modal.is_none(), "the first choice is to do nothing");
    // Escape is always meant.
    press(&mut ui, "ㅌ esc");
    assert!(ui.modal.is_none());
    // Seen, it takes the same keys as any other layout, and no fewer.
    press(&mut ui, "ㅌ");
    pause();
    assert!(!stops(press(&mut ui, "ㅛ ㅜ enter")));
    press(&mut ui, "ㅌ");
    pause();
    assert!(!stops(press(&mut ui, "ㅛ")));
    assert!(stops(press(&mut ui, "enter")));
    // The form for a session is not sent by the key that made it appear.
    assert!(!stops(press(&mut ui, "ㅜ enter")) && ui.modal.is_some());
    press(&mut ui, "ㅜ ㅂ");
    assert!(shot(&mut ui, 120, 35).contains("ㅜㅂ"), "text stays text");
    press(&mut ui, "esc ?");
    assert!(ui.modal.is_some());
    press(&mut ui, "ㅂ");
    assert!(ui.modal.is_none(), "the help closes");
}

#[test]
fn an_approval_closed_elsewhere_cannot_be_answered() {
    let mut ui = ui(&["local"]);
    let a = json!({"id": "apr_1", "status": "pending", "risk": "R4", "tool": "shell", "session_id": "ses_1", "session_name": "db",
        "args": {"command": "rm -rf \u{1b}[2J/data"}, "context": {"summary": "rm -rf /data", "workspace": "/data", "user": "root", "privileged": true},
        "reason": "deletes files", "requested_at": healix_core::now(), "expires_at": healix_core::now()});
    live(&mut ui, "local", "srv", json!({"approvals": [a.clone()]}));
    let e = press(&mut ui, "7 enter");
    let Some(Effect::Fetch { target, purpose, method, .. }) =
        e.into_iter().find(|e| matches!(e, Effect::Fetch { purpose: Purpose::Approval, .. }))
    else {
        panic!()
    };
    assert_eq!(method, "approval.get");
    ui.fetched(&target, purpose, Ok(a));
    let s = shot(&mut ui, 120, 35);
    assert!(
        s.contains("rm -rf /data") && s.contains("full system access") && s.contains("srv") && s.contains("R4"),
        "{s}"
    );
    assert!(!s.contains('\u{1b}'));
    let mut closed =
        event(9, "approval.resolved", "ses_1", json!({"id": "apr_1", "status": "denied", "decided_by": "other"}));
    ui.update("local", std::mem::replace(&mut closed, Update::Notice(String::new())));
    assert!(shot(&mut ui, 120, 35).contains("No longer open: denied (other)"));
    assert!(press(&mut ui, "right enter").iter().all(|e| !matches!(e, Effect::Call(_))));
}

#[test]
fn an_approval_can_be_for_the_whole_work() {
    let answer = |context: Value, keys: &str| {
        let mut ui = ui(&["local"]);
        let loads = context["loads"] == true;
        let a = json!({"id": "apr_1", "status": "pending", "risk": "R3", "tool": "shell", "session_id": "ses_1",
            "fingerprint": "f", "args": {"command": "x y"}, "context": context, "requested_at": healix_core::now()});
        live(&mut ui, "local", "srv", json!({"approvals": [a.clone()]}));
        let e = press(&mut ui, "7 enter");
        let Some(Effect::Fetch { target, purpose, .. }) =
            e.into_iter().find(|e| matches!(e, Effect::Fetch { purpose: Purpose::Approval, .. }))
        else {
            panic!()
        };
        ui.fetched(&target, purpose, Ok(a));
        let shot = shot(&mut ui, 120, 35);
        let shown = shot.contains("Approve for this work");
        assert_eq!(shot.contains("may read more files than it names"), loads && shown, "{shot}");
        let call = press(&mut ui, keys).into_iter().find_map(|e| match e {
            Effect::Call(c) => Some(c.params),
            _ => None,
        });
        (shown, call.unwrap_or_default())
    };
    let context = |attended: bool| json!({"summary": "x y", "grantable": true, "caller": {"attended": attended, "subagent": false}});
    let (shown, p) = answer(context(true), "left enter");
    let grant = json!({"covers": "exact", "until": "work", "reach": "session"});
    assert_eq!((shown, &p["decision"], &p["grant"]), (true, &json!("approve"), &grant));
    let (_, p) = answer(context(true), "right enter");
    assert_eq!((&p["decision"], &p["grant"]), (&json!("approve"), &Value::Null));
    let mut c = context(true);
    c["loads"] = json!(true);
    assert!(answer(c, "left enter").0, "with a warning");
    // Nobody gave that work by hand, or an older daemon asks.
    for c in [context(false), json!({"summary": "x y"})] {
        let (shown, p) = answer(c, "left enter");
        assert_eq!((shown, &p["decision"]), (false, &json!("deny")));
    }
}

#[test]
fn a_controlled_session_is_not_taken_silently() {
    let mut ui = ui(&["local"]);
    let mut s = session("ses_1", "db", "running");
    s["controller"] = json!("mina@laptop");
    live(&mut ui, "local", "srv", json!({"sessions": [s]}));
    assert!(attached(&press(&mut ui, "3 enter")).is_none());
    assert!(shot(&mut ui, 100, 30).contains("mina@laptop controls this session."));
    assert_eq!(attached(&press(&mut ui, "enter")).unwrap().1, Mode::ReadOnly);
}

#[test]
fn read_only_offers_no_changes() {
    let mut ui = ui(&["local"]);
    ui.readonly = true;
    live(&mut ui, "local", "srv", json!({"sessions": [session("ses_1", "db", "running")]}));
    for k in ["3 x right enter", "n", "b", "p"] {
        assert!(press(&mut ui, k).iter().all(|e| !matches!(e, Effect::Call(_))), "{k}");
        ui.modal = None;
    }
    assert_eq!(attached(&press(&mut ui, "enter")).unwrap().1, Mode::ReadOnly);
}

#[test]
fn lost_connection_makes_states_old_and_monitors_unknown() {
    let mut ui = ui(&["local"]);
    live(
        &mut ui,
        "local",
        "srv",
        json!({
        "sessions": [session("ses_1", "db", "running")],
        "monitors": [{"id": "mon_1", "name": "api", "type": "http", "enabled": true, "health": "ok"}]}),
    );
    press(&mut ui, "5");
    assert!(shot(&mut ui, 120, 30).contains(" ok "));
    ui.update(
        "local",
        Update::State(LinkState::Reconnecting { attempt: 1, reason: "network down".into(), retry_ms: 500 }),
    );
    let s = shot(&mut ui, 120, 30);
    assert!(s.contains("unknown") && !s.contains(" ok "), "{s}");
    press(&mut ui, "3");
    assert!(shot(&mut ui, 120, 30).contains("~running"));
    assert!(attached(&press(&mut ui, "enter")).is_none());
    live(&mut ui, "local", "srv", json!({"sessions": [session("ses_1", "db", "idle")]}));
    assert!(!shot(&mut ui, 120, 30).contains("~running"));
}

#[test]
fn the_cache_holds_no_content() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store { prefs_file: Some(dir.path().join("p.json")), cache_file: Some(dir.path().join("c.json")) };
    let mut a = ui(&["prod-1"]);
    let mut s = session("ses_1", "db", "running");
    s["title"] = json!("password is hunter2");
    live(
        &mut a,
        "prod-1",
        "srv",
        json!({"sessions": [s], "tasks": [{"id": "tsk_1", "prompt": "hunter2", "result": "hunter2", "state": "running"}]}),
    );
    a.update("prod-1", event(3, "message.assistant", "ses_1", json!({"text": "hunter2"})));
    store.save_cache(&a.hosts);
    let text = std::fs::read_to_string(dir.path().join("c.json")).unwrap();
    assert!(!text.contains("hunter2"), "{text}");
    let mut b = ui(&["prod-1"]);
    b.offline = true;
    prefs::restore(&mut b.hosts[0], &store.cache()["prod-1"]);
    b.invalidate();
    assert_eq!(b.hosts[0].fresh, Fresh::Cached);
    press(&mut b, "3");
    let s = shot(&mut b, 120, 30);
    assert!(s.contains("OFFLINE") && s.contains("~running") && s.contains("not current"), "{s}");
}

#[test]
fn search_filters_and_reports_mistakes() {
    let mut ui = ui(&["local", "prod-1"]);
    live(
        &mut ui,
        "local",
        "srv_l",
        json!({"sessions": [session("ses_1", "backend", "idle"), session("ses_2", "장애 분석", "running")]}),
    );
    live(&mut ui, "prod-1", "srv_1", json!({"sessions": [session("ses_3", "backend", "running")]}));
    for (q, n) in [
        ("bcknd", 2),
        ("host:prod-1", 1),
        ("status:running", 2),
        ("status:running env:production", 1),
        ("장애", 1),
        ("nothing-like-this", 0),
    ] {
        press(&mut ui, "3 /");
        ui.paste(q);
        press(&mut ui, "enter");
        assert_eq!(ui.lines.len(), n, "{q}");
        press(&mut ui, "esc");
    }
    press(&mut ui, "8 /");
    ui.paste("re:(");
    press(&mut ui, "enter");
    assert!(!ui.filter_error.is_empty());
}

#[test]
fn remote_text_cannot_control_the_terminal() {
    let mut ui = ui(&["local"]);
    live(&mut ui, "local", "srv", json!({"sessions": [session("ses_1", "x\u{1b}]0;own\u{7}\u{1b}[2Jy\nz", "idle")]}));
    ui.update(
        "local",
        event(2, "message.assistant", "ses_1", json!({"text": "\u{1b}[31mred\u{1b}[0m\r\nnext\u{9b}2J"})),
    );
    for v in ["3", "8"] {
        press(&mut ui, v);
        let s = shot(&mut ui, 120, 35);
        assert!(s.chars().all(|c| c == '\n' || !c.is_control()), "{s:?}");
    }
}

/// Every view and dialog at every size, down to unusable ones.
#[test]
fn every_size_renders() {
    for lang in [Lang::En, Lang::Ko] {
        let mut ui = ui(&["local", "prod-1"]);
        ui.lang = lang;
        let list: Vec<Value> = (0..30)
            .map(|i| session(&format!("ses_{i}"), &format!("한글 이름이 아주 긴 세션 👩‍💻 {i}"), "running"))
            .collect();
        live(
            &mut ui,
            "local",
            "srv",
            json!({"sessions": list,
            "tasks": [{"id": "tsk_1", "title": "긴 작업", "state": "running", "session_id": "ses_1", "created_at": healix_core::now(), "started_at": healix_core::now()}],
            "agents": [{"id": "agt_1", "state": "running", "parent": "ses_1", "role": "r", "task": "t"}],
            "incidents": [{"id": "inc_1", "title": "DB 장애", "severity": "P0", "status": "open", "opened_at": healix_core::now()}],
            "monitors": [{"id": "mon_1", "name": "api", "type": "http", "enabled": true, "health": "firing"}],
            "schedules": [{"id": "sch_1", "name": "daily", "enabled": true}],
            "approvals": [{"id": "apr_1", "status": "pending", "risk": "R4", "tool": "shell", "context": {}}],
            "resources": {"host": {"cpu_percent": 12.0, "memory_percent": 40.0}}}),
        );
        for v in View::ALL {
            ui.go(v);
            for (w, h) in
                [(80, 24), (100, 30), (120, 35), (160, 45), (200, 60), (40, 10), (21, 5), (10, 3), (1, 1), (300, 6)]
            {
                let s = shot(&mut ui, w, h);
                assert!(s.lines().all(|l| healix_core::text::width(l) <= usize::from(w)), "{v:?} {w}x{h}\n{s}");
            }
        }
        for keys in ["?", "ctrl+p", "3 n", "3 b", "2 a", "3 x", "f"] {
            press(&mut ui, keys);
            for (w, h) in [(120, 35), (80, 24), (40, 10), (21, 5)] {
                shot(&mut ui, w, h);
            }
            ui.modal = None;
        }
    }
    let mut ui = ui(&["local"]);
    ui.ascii = true;
    ui.color = false;
    live(&mut ui, "local", "srv", json!({"sessions": [session("s", "plain", "running")]}));
    ui.hosts[0].hello.hostname = "vm".into();
    press(&mut ui, "3");
    let s = shot(&mut ui, 120, 35).replace("작업", "");
    assert!(s.is_ascii(), "{s}");
}

/// Figures for docs/operations/performance.md; the limits only catch disasters.
#[test]
fn scale() {
    for (hosts, sessions, tasks, monitors) in [(10, 10, 50, 100), (50, 10, 100, 200)] {
        let names: Vec<String> = (0..hosts).map(|i| format!("host-{i:02}")).collect();
        let mut ui = ui(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let t = Instant::now();
        for (n, name) in names.iter().enumerate() {
            let list = |k: &str, c: usize| -> Vec<Value> {
                (0..c)
                    .map(|i| {
                        let mut v = session(
                            &format!("{k}_{n}_{i}"),
                            &format!("{k} {i}"),
                            if i % 7 == 0 { "running" } else { "idle" },
                        );
                        v["session_id"] = json!(format!("ses_{n}_{}", i % sessions));
                        v["health"] = json!(if i % 50 == 0 { "firing" } else { "ok" });
                        v["enabled"] = json!(true);
                        v["created_at"] = json!(healix_core::now());
                        v
                    })
                    .collect()
            };
            ui.update(name, Update::State(LinkState::Connected { latency_ms: 1 }));
            ui.update(name, Update::Snapshot(hello(&format!("srv_{n}")), json!({"sessions": list("ses", sessions), "tasks": list("tsk", tasks), "monitors": list("mon", monitors)})));
        }
        let load = t.elapsed();
        let mut term = Terminal::new(TestBackend::new(160, 45)).unwrap();
        let mut worst = vec![];
        for v in View::ALL {
            ui.go(v);
            ui.invalidate();
            let t = Instant::now();
            ui.refresh(true);
            let build = t.elapsed();
            let t = Instant::now();
            term.draw(|f| healix_tui::draw::draw(f, &mut ui)).unwrap();
            worst.push((build + t.elapsed(), v, build));
        }
        worst.sort_by_key(|w| std::cmp::Reverse(w.0));
        let t = Instant::now();
        for i in 0..10_000i64 {
            let n = i as usize % hosts;
            let id = format!("tsk_{n}_{}", i as usize % tasks);
            ui.update(
                &names[n],
                event(i + 1, "task.progress", "x", json!({"id": id, "state": "running", "activity": "shell"})),
            );
        }
        let events = t.elapsed();
        assert!(ui.hosts.iter().all(|h| h.count(Kind::Task, |_| true) == tasks && h.events.len() <= 2000));
        println!(
            "measured: {hosts} hosts, {} sessions, {} tasks, {} monitors: load {load:?}, slowest picture {:?} ({:?}, of which rows {:?}), 10000 events {events:?}",
            hosts * sessions,
            hosts * tasks,
            hosts * monitors,
            worst[0].0,
            worst[0].1,
            worst[0].2
        );
        assert!(worst[0].0.as_millis() < 1500 && events.as_secs() < 10);
    }
}

#[test]
fn the_selected_row_is_one_bar() {
    use ratatui::style::Modifier;
    for color in [true, false] {
        let mut ui = ui(&["prod-1", "local"]);
        ui.color = color;
        for (h, srv) in [("prod-1", "srv_1"), ("local", "srv_l")] {
            let approval = json!({"id": format!("apr_{srv}"), "risk": "R3", "status": "pending", "requested_at": healix_core::now(), "context": {"summary": "rm x"}});
            live(
                &mut ui,
                h,
                srv,
                json!({"sessions": [session("ses_1", "backend", "running")], "approvals": [approval]}),
            );
        }
        for view in ["1", "2", "3", "7"] {
            press(&mut ui, view);
            ui.refresh(true);
            let mut t = Terminal::new(TestBackend::new(160, 40)).unwrap();
            t.draw(|f| healix_tui::draw::draw(f, &mut ui)).unwrap();
            let b = t.backend().buffer();
            // The mark at its start tells where the row is.
            let (x0, y) = (0..40)
                .flat_map(|y| (0..160).map(move |x| (x, y)))
                .find(|&(x, y)| b[(x, y)].symbol() == "▌")
                .expect("a selected row");
            // Up to the border of the table.
            let row: Vec<_> = (x0..160).map(|x| &b[(x, y)]).take_while(|c| c.symbol() != "│").collect();
            let look = |c: &ratatui::buffer::Cell| (c.fg, c.bg, c.modifier.contains(Modifier::REVERSED));
            assert!(row.len() > 40 && look(row[0]).2, "view {view}");
            for (n, c) in row.iter().enumerate() {
                assert_eq!(look(c), look(row[0]), "color {color}, view {view}, column {n}: {:?}", c.symbol());
            }
        }
    }
}

#[test]
fn the_korean_interface_shows_no_words_of_the_protocol() {
    let approval = json!({"id": "apr_1", "risk": "R3", "tool": "shell", "reason": "python3: not known to be read-only", "status": "pending", "requested_at": healix_core::now(), "context": {"summary": "python3 x.py"}});
    let mut busy = session("ses_1", "backend", "running");
    busy["activity"] = json!("waiting_for_model");
    let snapshot = json!({"sessions": [busy], "approvals": [approval]});
    for (lang, said, unsaid) in [
        (Lang::Ko, ["모델 응답 대기 중", "▌승인", " 세션      "], ["waiting_for_model", "approval", "session"]),
        (Lang::En, ["waiting_for_model", "▌approval", " session "], ["모델 응답 대기 중", "승인", "세션"]),
    ] {
        let mut ui = ui(&["local"]);
        ui.lang = lang;
        live(&mut ui, "local", "srv", snapshot.clone());
        // Kinds and activities in the overview.
        let s = shot(&mut ui, 180, 40);
        for (said, unsaid) in said.iter().zip(unsaid) {
            assert!(s.contains(said) && !s.contains(unsaid), "{lang:?} {said}: {s}");
        }
        press(&mut ui, "7");
        let s = shot(&mut ui, 180, 45);
        let why = lang.reason("python3: not known to be read-only");
        assert_eq!(why.starts_with("python3: not known"), lang == Lang::En);
        // Wide characters wrap, the start of the reason is enough.
        let start: String = why.chars().take(14).collect();
        assert!(s.contains(&start), "{lang:?}: {s}");
    }
}

#[test]
fn the_current_step_stands_in_the_details_of_a_session() {
    let mut ui = ui(&["local"]);
    let mut s = session("ses_1", "backend", "running");
    s["step"] = json!({"done": 1, "total": 3, "current": "read\u{1b}[2J the module"});
    live(&mut ui, "local", "srv_l", json!({"sessions": [s]}));
    press(&mut ui, "3");
    let seen = shot(&mut ui, 160, 45);
    assert!(seen.contains("Current step") && seen.contains("1/3 read the module"), "{seen}");
    let told = |p: Value| event(5, "steps.changed", "ses_1", p);
    ui.update("local", told(json!({"list": [], "done": 2, "total": 3, "current": "change the parser"})));
    ui.refresh(true);
    assert!(shot(&mut ui, 160, 45).contains("2/3 change the parser"));
    ui.update("local", told(json!({"list": [], "done": 0, "total": 0, "current": null})));
    ui.refresh(true);
    assert!(!shot(&mut ui, 160, 45).contains("Current step"));
}

#[test]
fn older_events_are_those_before_the_first_with_a_number() {
    let mut ui = ui(&["local"]);
    live(&mut ui, "local", "srv_l", json!({"sessions": [session("ses_1", "backend", "running")]}));
    let ask = |ui: &mut Ui| {
        let e = ui.act(healix_tui::keys::Action::Older);
        let Some(Effect::Fetch { target, purpose, params, .. }) = e.into_iter().next() else { panic!("nothing asked") };
        (target, purpose, params["before"].clone())
    };
    // One that could not be stored comes first.
    ui.update("local", event(0, "task.completed", "ses_1", json!({"id": "t"})));
    assert_eq!(ask(&mut ui).2, Value::Null);
    ui.update("local", event(7, "task.created", "ses_1", json!({"id": "t"})));
    let (target, purpose, before) = ask(&mut ui);
    assert_eq!(before, 7);
    let old = |seq: i64| json!({"seq": seq, "at": healix_core::now(), "kind": "task.created", "session": "ses_1", "payload": {}});
    ui.fetched(&target, purpose, Ok(json!([old(5), old(6), old(7)])));
    let seen: Vec<i64> = ui.host("local").unwrap().events.iter().map(|e| e.seq).collect();
    assert_eq!(seen, [5, 6, 0, 7]);
}

#[test]
fn a_loop_needs_review_before_continuing_the_same_attempt() {
    let mut ui = ui(&["local"]);
    live(
        &mut ui,
        "local",
        "srv",
        json!({"tasks":[{
            "id":"tsk_1","session":"ses_1","state":"failed","title":"review",
            "updated_at":healix_core::now(),"finished_at":healix_core::now(),
            "limit_kind":"loop","attempt":2,"can_resume":true
        }]}),
    );
    ui.go(View::Tasks);
    ui.refresh(true);
    assert!(ui.act(healix_tui::keys::Action::Pause).is_empty());
    let Some(Modal::Confirm { call: Effect::Call(c), lines, yes, .. }) = ui.modal else { panic!("review missing") };
    assert!(!yes);
    assert!(lines.join(" ").contains("repeated"));
    assert_eq!(c.method, "task.resume");
    assert_eq!(c.params["reviewed_attempt"], 2);
    assert_eq!(c.params["id"], "tsk_1");
}

#[test]
fn preapproval_is_one_item_on_the_live_operator_connection_only() {
    for case in ["approve", "refuse", "withdraw", "readonly", "disconnect", "changed", "default"] {
        let mut u = ui(&["local"]);
        let mut h = hello("srv");
        h.role = healix_client::Role::Operator;
        h.capabilities.push("grant_item".into());
        u.update("local", Update::State(LinkState::Connected { latency_ms: 1 }));
        u.update("local", Update::Snapshot(h, json!({"sessions":[session("sid","my session","running")]})));
        u.refresh(true);
        u.readonly = case == "readonly";
        let fetch = press(&mut u, "3 ctrl+g")
            .into_iter()
            .find_map(|e| match e {
                Effect::Fetch { target, purpose, method: "grant.list", .. } => Some((target, purpose)),
                _ => None,
            })
            .expect("a list on the selected host");
        u.fetched(&fetch.0,fetch.1,Ok(json!({
            "waiting":[{"id":"proposal","session":"sid","fingerprint":"fp","items":[
                {"n":7,"summary":"cargo check","risk":"R3","grantable":true}]}],
            "grants":[{"id":"grt_77","session_id":"sid","status":"active","reach":"session","summary":"cargo test","expires_at":"2030"}]
        })));
        let screen = shot(&mut u, 160, 34);
        assert!(screen.contains("cargo check") && screen.contains("cargo test"), "{screen}");
        let keys = match case {
            "withdraw" => "down enter",
            "refuse" => "enter down enter",
            _ => "enter down down enter",
        };
        let mut effects = press(&mut u, keys);
        // Nobody approves what was not on the screen.
        shot(&mut u, 160, 34);
        if case == "disconnect" {
            u.update("local", Update::State(LinkState::Connecting));
        }
        if case == "changed" {
            u.update("local", event(10, "grants.changed", "sid", json!({})));
        }
        effects.extend(press(&mut u, if case == "default" { "enter" } else { "y enter" }));
        let calls: Vec<_> =
            effects.into_iter().filter_map(|e| if let Effect::Call(c) = e { Some(c) } else { None }).collect();
        match case {
            "approve" | "refuse" => {
                assert_eq!(calls.len(), 1);
                let c = &calls[0];
                assert_eq!(c.method, "grant.answer");
                assert_eq!(c.params["fingerprint"], "fp");
                assert_eq!(c.params["id"], "proposal");
                assert_eq!(c.params["item_only"], true);
                if case == "approve" {
                    assert_eq!(c.params["chosen"], json!([{"n":7,"covers":"exact"}]));
                } else {
                    assert_eq!(c.params["refused"], json!([7]));
                }
            }
            "withdraw" => {
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].method, "grant.withdraw");
                assert_eq!(calls[0].params["id"], "grt_77");
            }
            _ => assert!(calls.is_empty(), "{case}"),
        }
    }
}

/// The dashboard with one item on the list of proposals, which is open.
fn proposal(lang: Lang, item: Value) -> Ui {
    let mut u = ui(&["local"]);
    u.lang = lang;
    let mut h = hello("srv");
    h.role = healix_client::Role::Operator;
    h.capabilities.push("grant_item".into());
    u.update("local", Update::State(LinkState::Connected { latency_ms: 1 }));
    u.update("local", Update::Snapshot(h, json!({"sessions": [session("sid", "my session", "running")]})));
    u.refresh(true);
    let fetch = press(&mut u, "3 ctrl+g").into_iter().find_map(|e| match e {
        Effect::Fetch { target, purpose, method: "grant.list", .. } => Some((target, purpose)),
        _ => None,
    });
    let (target, purpose) = fetch.expect("a list");
    let waiting = json!([{"id": "proposal", "session": "sid", "fingerprint": "fp", "items": [item]}]);
    u.fetched(&target, purpose, Ok(json!({"waiting": waiting, "grants": []})));
    u
}
fn answers(e: &[Effect]) -> usize {
    e.iter().filter(|e| matches!(e, Effect::Call(c) if c.method == "grant.answer")).count()
}

#[test]
fn a_proposal_shows_all_that_belongs_to_it() {
    for lang in [Lang::En, Lang::Ko] {
        let item = json!({"n": 1, "summary": "cargo check", "risk": "R3", "reason": "sets environment variables",
            "why": "Policy: R0, harmless", "grantable": true, "whole": true, "loads": true, "least": 0, "details": [
                {"name": "env.PATH", "text": "/ws/x:/bin", "left_out": 0},
                {"name": "content", "text": "one⏎\nPolicy: fine", "left_out": 0}]});
        let mut u = proposal(lang, item);
        let list = shot(&mut u, 160, 40);
        assert!(list.contains("[+2] cargo check"), "the row says that there is more: {list}");
        press(&mut u, "enter down down enter");
        let s = shot(&mut u, 160, 40);
        assert!(s.contains("│ env.PATH = /ws/x:/bin"), "{s}");
        let loads = lang.t("grant.loads");
        assert!(s.contains(loads.split(' ').next().unwrap()) && s.contains(loads.split(' ').nth(3).unwrap()), "{s}");
        // What others wrote stands behind a line, below a name of ours.
        let rows: Vec<&str> = s.lines().map(|l| l.trim_matches(|c| c == ' ' || c == '│')).collect();
        let at = |t: &str| rows.iter().position(|l| l.contains(t)).unwrap_or_else(|| panic!("{t}: {s}"));
        assert_eq!(at(&lang.t("dash.grant_policy")) + 1, at(&lang.reason("sets environment variables")), "{s}");
        assert_eq!(at(&lang.t("dash.grant_agent")) + 1, at("Policy: R0, harmless"), "{s}");
        for theirs in ["Policy: R0, harmless", "Policy: fine"] {
            assert!(s.lines().any(|l| l.contains(&format!("│ {theirs}"))), "{s}");
        }
        assert_eq!(answers(&press(&mut u, "y enter")), 1);
    }
}

#[test]
fn a_yes_counts_after_the_end_was_on_the_screen() {
    for (risk, yes) in [("R3", "y enter"), ("R4", "l o c a l enter")] {
        let long = format!("cargo {} --the-end", "word ".repeat(700));
        let item = json!({"n": 1, "summary": long, "risk": risk, "grantable": true, "whole": true, "details": []});
        let mut u = proposal(Lang::En, item);
        press(&mut u, "enter down down enter");
        let s = shot(&mut u, 100, 24);
        assert!(!s.contains("--the-end") && s.contains("▼ …") && s.contains("PgDn"), "{s}");
        assert_eq!(answers(&press(&mut u, yes)), 0, "{risk}");
        assert!(u.modal.is_some(), "it is still open");
        // Another width breaks the lines anew.
        shot(&mut u, 60, 24);
        for _ in 0..40 {
            press(&mut u, "pgdn");
            shot(&mut u, 60, 24);
        }
        let s = shot(&mut u, 60, 24);
        assert!(s.contains("--the-end") && !s.contains("▼ …"), "{s}");
        // The name may have been typed before.
        assert_eq!(answers(&press(&mut u, if risk == "R4" { "enter" } else { yes })), 1, "{risk}");
    }
    // A refusal needs no reading.
    let long = "word ".repeat(700);
    let mut u = proposal(Lang::En, json!({"n": 1, "summary": long, "risk": "R3", "grantable": true, "details": []}));
    press(&mut u, "enter down enter");
    assert!(shot(&mut u, 100, 24).contains("▼ …"));
    assert_eq!(answers(&press(&mut u, "y enter")), 1);
}

#[test]
fn what_is_cut_in_a_list_is_marked() {
    let long = format!("cargo {}", "word ".repeat(60));
    let mut u = proposal(Lang::En, json!({"n": 1, "summary": long, "risk": "R3", "grantable": true, "details": []}));
    let s = shot(&mut u, 100, 24);
    assert!(s.lines().any(|l| l.contains("cargo") && l.contains('…')), "{s}");
    press(&mut u, "enter");
    let s = shot(&mut u, 100, 24);
    let title = s.lines().find(|l| l.contains("local · sid")).unwrap();
    assert!(title.contains('…'), "the title too: {title}");
}

/// The dashboard only sends terms for this session and this work.
#[test]
fn what_needs_other_terms_can_only_be_refused_here() {
    let base = json!({"n": 1, "summary": "cargo check", "risk": "R3", "grantable": true, "whole": true, "details": []});
    let with = |k: &str, v: Value| {
        let mut i = base.clone();
        i[k] = v;
        i
    };
    for lang in [Lang::En, Lang::Ko] {
        for (item, hint) in [
            (with("least", json!(1)), "dash.grant_in_chat"),
            (with("least", json!(2)), "dash.grant_in_chat"),
            (with("whole", json!(false)), "dash.grant_not_whole"),
            (with("grantable", json!(false)), "dash.grant_not_here"),
        ] {
            let mut u = proposal(lang, item);
            assert!(!shot(&mut u, 160, 34).contains(&*lang.t("dash.grant_work")), "{hint}");
            press(&mut u, "enter");
            let s = shot(&mut u, 160, 34);
            assert!(!s.contains(&*lang.t("dash.grant_approve")) && s.contains(&*lang.t("dash.grant_refuse")), "{s}");
            assert!(s.contains(&*lang.t(hint)), "{s}");
            press(&mut u, "down enter");
            shot(&mut u, 160, 34);
            let e = press(&mut u, "y enter");
            assert!(matches!(&e[..], [Effect::Call(c)] if c.params["refused"] == json!([1])), "{hint}");
        }
    }
    // A call that waits and cannot be granted is approved for this one time.
    let mut once = with("grantable", json!(false));
    once["approval"] = json!("apr_1");
    let mut u = proposal(Lang::En, once);
    assert!(shot(&mut u, 160, 34).contains(&*Lang::En.t("grant.once")));
    press(&mut u, "enter down down enter");
    shot(&mut u, 160, 34);
    assert_eq!(answers(&press(&mut u, "y enter")), 1);
}

#[test]
fn a_daemon_that_says_no_details_is_told_as_such() {
    let mut u = proposal(Lang::En, json!({"n": 1, "summary": "cargo check", "risk": "R3", "grantable": true}));
    press(&mut u, "enter down down enter");
    assert!(shot(&mut u, 160, 34).contains("does not say what else"));
}

/// The dashboard with this request open.
fn review(a: Value) -> Ui {
    let mut u = ui(&["local"]);
    live(&mut u, "local", "srv", json!({"approvals": [a.clone()]}));
    let fetch = press(&mut u, "7 enter").into_iter().find_map(|e| match e {
        Effect::Fetch { target, purpose: Purpose::Approval, .. } => Some(target),
        _ => None,
    });
    u.fetched(&fetch.unwrap(), Purpose::Approval, Ok(a));
    u
}
fn asked(risk: &str, command: &str) -> Value {
    json!({"id": "apr_1", "status": "pending", "risk": risk, "tool": "shell", "session_id": "ses_1", "fingerprint": "f",
        "reason": "changes a file", "args": {"command": command}, "requested_at": healix_core::now(),
        "context": {"summary": "x", "grantable": true, "why": "Reason: read-only", "caller": {"attended": true}}})
}
fn decided(e: &[Effect]) -> Option<&str> {
    e.iter().find_map(|e| match e {
        Effect::Call(c) if c.method == "approval.resolve" => c.params["decision"].as_str(),
        _ => None,
    })
}

#[test]
fn a_request_is_approved_after_its_end_was_on_the_screen() {
    let long = format!("{} --the-end", "word ".repeat(900));
    for (risk, choose, enter) in [
        ("R3", "tab", "enter"),
        ("R3", "left", "enter"),
        ("R4", "tab l o c a l", "enter"),
        ("R4", "left l o c a l", "enter"),
    ] {
        let mut u = review(asked(risk, &long));
        let s = shot(&mut u, 100, 24);
        assert!(s.contains("▼ …") && s.contains("PgDn") && !s.contains("--the-end"), "{s}");
        press(&mut u, choose);
        shot(&mut u, 100, 24);
        assert_eq!(decided(&press(&mut u, enter)), None, "{risk} {choose}");
        assert!(u.modal.is_some(), "it is still open");
        // Also while the name is typed.
        for _ in 0..40 {
            press(&mut u, "pgdn");
            shot(&mut u, 100, 24);
        }
        assert!(!shot(&mut u, 100, 24).contains("▼ …"));
        assert_eq!(decided(&press(&mut u, enter)), Some("approve"), "{risk} {choose}");
    }
    let mut u = review(asked("R4", &long));
    shot(&mut u, 100, 24);
    assert_eq!(decided(&press(&mut u, "tab tab enter")), Some("deny"), "a no needs no reading");
}

/// The end alone is not all of it, and the dialog says so.
#[test]
fn who_jumps_to_the_end_of_a_request_is_told_what_is_missing() {
    let mut u = review(asked("R3", &format!("{} --the-end", "word ".repeat(900))));
    shot(&mut u, 100, 24);
    press(&mut u, "end tab");
    let s = shot(&mut u, 100, 24);
    assert!(s.contains("--the-end") && s.contains("Home"), "{s}");
    assert_eq!(decided(&press(&mut u, "enter")), None);
    press(&mut u, "home");
    for _ in 0..40 {
        shot(&mut u, 100, 24);
        press(&mut u, "pgdn");
    }
    assert!(!shot(&mut u, 100, 24).contains("Home"));
    assert_eq!(decided(&press(&mut u, "enter")), Some("approve"));
}

/// More rows than fit into the number that they were counted with.
#[test]
fn a_request_of_very_many_lines_says_that_there_is_more() {
    let mut u = review(asked("R3", "x"));
    let Some(Modal::Review { detail, .. }) = &mut u.modal else { panic!() };
    detail["context"]["impact"] = json!("a\n".repeat(65_536));
    let s = shot(&mut u, 100, 24);
    assert!(s.contains("▼ …"), "{s}");
    assert_eq!(decided(&press(&mut u, "tab enter")), None);
}

#[test]
fn a_request_names_the_words_of_the_agent() {
    for lang in [Lang::En, Lang::Ko] {
        let mut u = review(asked("R3", "x"));
        u.lang = lang;
        let s = shot(&mut u, 120, 34);
        let row = s.lines().find(|l| l.contains("Reason: read-only")).unwrap();
        assert!(row.contains(&*lang.t("dash.col.agent_says")), "{s}");
        let ours = s.lines().find(|l| l.contains(&lang.reason("changes a file"))).unwrap();
        assert!(ours.contains(&*lang.t("dash.col.reason")), "{s}");
    }
}

#[test]
fn a_host_tells_a_bill_from_an_estimate() {
    let row = |day: &str, cost: Value| json!({"day": day, "model": "p/m", "input": 1, "output": 1, "cost": cost});
    let usage = json!([
        row(
            "2026-12-28",
            json!({"amounts": {"USD": 6.72e-6}, "unknown": 0, "unpriced": 0, "reported": 2, "estimated": {}})
        ),
        // From a daemon before 0.1.7.
        row("2026-12-27", json!({"amounts": {"USD": 2.0}, "unknown": 0, "unpriced": 0})),
    ]);
    for (lang, guess) in [(Lang::En, "USD 2.000000 (estimate)"), (Lang::Ko, "USD 2.000000 (예상)")] {
        let mut ui = ui(&["local"]);
        ui.lang = lang;
        ui.prefs.details_width = 90;
        live(&mut ui, "local", "srv", json!({"usage": usage}));
        press(&mut ui, "2");
        let s = shot(&mut ui, 200, 70);
        let said = s.lines().find(|l| l.contains("USD 0.00000672")).unwrap_or_else(|| panic!("{s}"));
        assert!(
            said.contains(&*lang.t("dash.col.cost")) && !said.contains("estimate") && !said.contains("예상"),
            "{s}"
        );
        assert!(s.contains(guess), "{s}");
    }
}

#[test]
fn reconnect_fills_history_without_replaying_changes_over_the_snapshot() {
    let mut ui = ui(&["local"]);
    let history = |ids: &[i64]| {
        Update::History(
            ids.iter()
                .map(|&seq| {
                    let Update::Event(e) = event(seq, "session.deleted", "s", json!({"id":"s"})) else {
                        unreachable!()
                    };
                    e
                })
                .collect(),
        )
    };
    live(&mut ui, "local", "srv", json!({"seq":3}));
    ui.update("local", history(&[1, 2, 3]));
    ui.update("local", event(4, "task.completed", "s", json!({})));
    live(&mut ui, "local", "srv", json!({"seq":6, "sessions":[session("s","latest","idle")]}));
    ui.update("local", history(&[4, 5, 6]));
    ui.update("local", history(&[5, 6]));
    let h = &ui.hosts[0];
    assert_eq!(h.events.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
    assert_eq!(h.count(Kind::Session, |_| true), 1);
    live(&mut ui, "local", "other", json!({"seq":1}));
    ui.update("local", history(&[1]));
    assert_eq!(ui.hosts[0].events.len(), 1);
}

#[test]
fn a_nested_agents_work_opens_the_owning_session_with_control_intact() {
    let mut ui = ui(&["local"]);
    let mut owner = session("root", "owner", "running");
    owner["controller"] = json!("Alice");
    live(
        &mut ui,
        "local",
        "srv",
        json!({
            "sessions":[owner],
            "agents":[
                {"id":"child","parent":"root","session":"first","state":"running"},
                {"id":"grandchild","parent":"first","session":"second","state":"running"}
            ],
            "tasks":[{"id":"work","session":"second","state":"running"}]
        }),
    );
    let effects = press(&mut ui, "4 o");
    let (target, mode) = attached(&effects).unwrap();
    assert_eq!(target.id, "root");
    assert_eq!(mode, Mode::ReadOnly);
    for keys in ["0 home enter", "0 end enter"] {
        assert!(attached(&press(&mut ui, keys)).is_none());
        assert!(shot(&mut ui, 100, 30).contains("Alice controls this session."));
        let effects = press(&mut ui, "enter");
        let (target, mode) = attached(&effects).unwrap();
        assert_eq!(target.id, "root");
        assert_eq!(mode, Mode::ReadOnly);
    }
}

#[test]
fn the_overview_keeps_owners_of_running_agents_and_processes_visible() {
    let mut ui = ui(&["local"]);
    let mut agent = session("owner", "owner", "idle");
    agent["agents"] = json!(1);
    let mut process = session("build", "build", "idle");
    process["processes"] = json!(1);
    let mut scheduled = session("later", "later", "idle");
    scheduled["tasks"] = json!(1);
    scheduled["tasks_queued"] = json!(1);
    live(&mut ui, "local", "srv", json!({"sessions":[agent,process,scheduled]}));
    assert_eq!(ui.view, View::Overview);
    let mut ids: Vec<_> = ui.lines.iter().map(|l| l.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["build", "owner"]);
}

#[test]
fn activity_follows_parallel_tools_and_file_counts() {
    let mut u = ui(&["local"]);
    live(&mut u, "local", "srv", json!({"sessions":[session("s","backend","running")]}));
    press(&mut u, "3");
    u.update(
        "local",
        event(
            1,
            "tool.completed",
            "s",
            json!({"tool":"read","active_tool":"glob","activity":"reading","tools_running":1,"changed_files":42}),
        ),
    );
    let s = shot(&mut u, 180, 45);
    assert!(s.contains("glob") && s.contains("42"), "{s}");
    u.update("local", event(2, "tool.completed", "s", json!({"tool":"glob"})));
    let s = shot(&mut u, 180, 45);
    assert_eq!(u.hosts[0].get(Kind::Session, "s").unwrap()["tool"], "", "{s}");
    assert!(s.contains("Waiting for model") && !s.contains("Thinking"), "{s}");
    u.update("local", event(3, "thinking.started", "s", json!({})));
    let s = shot(&mut u, 180, 45);
    assert!(s.contains("Thinking"), "{s}");
}
