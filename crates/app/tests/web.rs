mod common;
use common::Env;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

fn request(addr: &str, host: &str, origin: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(stream,"POST /login HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    let mut s = String::new();
    stream.read_to_string(&mut s).unwrap();
    s
}

/// A login as the browser keeps it.
struct Login {
    addr: String,
    cookie: String,
    key: String,
}

fn status(answer: &str) -> &str {
    answer.split_whitespace().nth(1).unwrap_or_default()
}

fn sign_in(e: &Env) -> Login {
    let info = e.json(&["web", "login"]);
    let url = info["url"].as_str().unwrap();
    let addr = url.strip_prefix("http://").unwrap().to_owned();
    let answer = request(&addr, &addr, url, info["code"].as_str().unwrap());
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let cookie = head.lines().find_map(|l| l.strip_prefix("set-cookie: ")).expect(head);
    Login { addr, cookie: cookie.split(';').next().unwrap().into(), key: body.into() }
}

/// What the server says to a socket with these headers. One that it accepts is returned open.
fn socket(l: &Login, headers: &[(&str, &str)]) -> (String, TcpStream) {
    let mut s = TcpStream::connect(&l.addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut text = format!(
        "GET /ws HTTP/1.1\r\nHost: {0}\r\nOrigin: http://{0}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n",
        l.addr
    );
    for (k, v) in headers {
        text.push_str(&format!("{k}: {v}\r\n"));
    }
    s.write_all(format!("{text}\r\n").as_bytes()).unwrap();
    let mut head = vec![];
    let mut b = [0; 1];
    while !head.ends_with(b"\r\n\r\n") && matches!(s.read(&mut b), Ok(1)) {
        head.push(b[0]);
    }
    (String::from_utf8(head).unwrap(), s)
}

fn post(l: &Login, path: &str, headers: &str) -> String {
    let mut s = TcpStream::connect(&l.addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "POST {path} HTTP/1.1\r\nHost: {0}\r\nOrigin: http://{0}\r\nContent-Length: 0\r\n{headers}\r\n", l.addr)
        .unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    text
}

/// Every program on another port of 127.0.0.1 gets the cookie from the browser.
#[test]
fn a_cookie_alone_or_with_another_sessions_key_opens_nothing() {
    let e = Env::with("[web]\nenabled=true\nport=0");
    e.daemon();
    let a = sign_in(&e);
    let b = sign_in(&e);
    let cookie = ("Cookie", a.cookie.as_str());
    let own = format!("healix, healix.key.{}", a.key);
    let other = format!("healix, healix.key.{}", b.key);
    let secret = a.cookie.split_once('=').unwrap().1;
    for (what, headers) in [
        ("no key", vec![cookie]),
        ("only the name", vec![cookie, ("Sec-WebSocket-Protocol", "healix")]),
        ("an empty key", vec![cookie, ("Sec-WebSocket-Protocol", "healix, healix.key.")]),
        ("the key of another session", vec![cookie, ("Sec-WebSocket-Protocol", &other)]),
        ("the cookie as the key", vec![cookie, ("Sec-WebSocket-Protocol", &format!("healix, healix.key.{secret}"))]),
        ("the key without the name", vec![cookie, ("Sec-WebSocket-Protocol", &own[8..])]),
        ("two keys", vec![cookie, ("Sec-WebSocket-Protocol", &format!("{own}, healix.key.{}", b.key))]),
        ("the key twice", vec![cookie, ("Sec-WebSocket-Protocol", &format!("{own}, healix.key.{}", a.key))]),
        ("two headers", vec![cookie, ("Sec-WebSocket-Protocol", &own), ("Sec-WebSocket-Protocol", "healix")]),
        ("no cookie", vec![("Sec-WebSocket-Protocol", &own)]),
    ] {
        let (head, _) = socket(&a, &headers);
        assert_eq!(status(&head), "401", "{what}");
        assert!(!head.contains(&a.key) && !head.contains(&b.key));
    }
    let (head, _open) = socket(&a, &[cookie, ("Sec-WebSocket-Protocol", &own)]);
    assert_eq!(status(&head), "101");
    let answers: Vec<_> = head.lines().filter(|l| l.to_lowercase().starts_with("sec-websocket-protocol")).collect();
    assert_eq!(answers, ["sec-websocket-protocol: healix"], "the key is never sent back");
    // Nor does the cookie alone end a session or ask about one.
    let (c, k) = (format!("Cookie: {}\r\n", a.cookie), format!("X-Healix-Key: {}\r\n", a.key));
    for path in ["/session", "/logout"] {
        for headers in [c.clone(), k.clone(), format!("{c}X-Healix-Key: {}\r\n", b.key), format!("{c}{k}{k}")] {
            assert_eq!(status(&post(&a, path, &headers)), "401", "{path}");
        }
        assert_eq!(status(&post(&a, path, &format!("{c}{k}"))), "204", "{path}");
    }
    assert_eq!(status(&post(&a, "/session", &format!("{c}{k}"))), "401", "signed out");
    assert_eq!(status(&socket(&a, &[cookie, ("Sec-WebSocket-Protocol", &own)]).0), "401");
}

#[test]
fn silent_connections_and_open_sessions_do_not_keep_a_person_out() {
    let e = Env::with("[web]\nenabled=true\nport=0");
    e.daemon();
    let l = sign_in(&e);
    let protocol = format!("healix, healix.key.{}", l.key);
    let headers = [("Cookie", l.cookie.as_str()), ("Sec-WebSocket-Protocol", protocol.as_str())];
    let open: Vec<_> = (0..32)
        .map(|n| {
            let (head, s) = socket(&l, &headers);
            assert_eq!(status(&head), "101", "socket {n}");
            s
        })
        .collect();
    // As many as may be open. A further one is told so, and nobody else is affected.
    assert_eq!(status(&socket(&l, &headers).0), "503");
    let silent: Vec<_> = (0..80).map(|_| TcpStream::connect(&l.addr).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(300));
    let begun = std::time::Instant::now();
    let next = sign_in(&e);
    assert!(begun.elapsed() < Duration::from_secs(8), "it waited for the silent ones to run out");
    drop(open);
    let ok = (0..50).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        let protocol = format!("healix, healix.key.{}", next.key);
        status(&socket(&next, &[("Cookie", &next.cookie), ("Sec-WebSocket-Protocol", &protocol)]).0) == "101"
    });
    assert!(ok, "closed sockets give their places back");
    drop(silent);
}

#[test]
fn wrong_codes_do_not_spend_the_attempts_of_a_right_one() {
    let e = Env::with("[web]\nenabled=true\nport=0");
    e.daemon();
    let info = e.json(&["web", "login"]);
    let (url, code) = (info["url"].as_str().unwrap(), info["code"].as_str().unwrap());
    let addr = url.strip_prefix("http://").unwrap();
    let wrong: Vec<_> = (0..12).map(|_| request(addr, addr, url, &"0".repeat(64))).collect();
    assert_eq!(status(&wrong[0]), "401");
    assert_eq!(status(&wrong[11]), "429");
    assert_eq!(status(&request(addr, addr, url, code)), "200");
    assert_eq!(status(&request(addr, addr, url, code)), "429", "a used code is a wrong one");
    for _ in 0..10 {
        sign_in(&e);
    }
}

#[test]
fn off_by_default_and_project_files_cannot_enable_web() {
    let e = Env::new();
    std::fs::create_dir_all(e.work().join(".claude")).unwrap();
    std::fs::write(e.work().join(".claude/settings.json"), r#"{"healix":{"web":{"enabled":true,"port":0}}}"#).unwrap();
    e.daemon();
    assert_eq!(e.json(&["daemon", "status"])["web"]["state"], "off");
    assert!(!e.run(&["web", "login"]).status.success());
}

#[test]
fn a_busy_port_does_not_stop_the_daemon() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let e = Env::with(&format!("[web]\nenabled=true\nport={port}"));
    e.daemon();
    let info = e.json(&["daemon", "status"]);
    assert_eq!(info["running"], true);
    assert_eq!(info["web"]["state"], "failed");
    assert!(info["web"]["reason"].is_string());
}

#[test]
fn only_a_local_operator_can_issue_a_single_use_login() {
    let e = Env::with("[web]\nenabled=true\nport=0");
    e.daemon();
    let v = e.json(&["web", "status"]);
    let url = v["url"].as_str().unwrap();
    let a = url.strip_prefix("http://").unwrap();
    assert!(a.starts_with("127.0.0.1:"));
    assert!(!e.cmd(&["web", "login"]).env("HEALIX_AGENT_CHILD", "1").output().unwrap().status.success());
    let login = e.json(&["web", "login"]);
    let code = login["code"].as_str().unwrap();
    assert!(!request(a, a, url, "").starts_with("HTTP/1.1 2"));
    assert!(!request(a, a, "https://other.example", code).starts_with("HTTP/1.1 2"));
    assert!(!request(a, "other.example", url, code).starts_with("HTTP/1.1 2"));
    let res = request(a, a, url, code).to_lowercase();
    assert!(res.starts_with("http/1.1 200") && res.contains("httponly") && res.contains("samesite=strict"));
    assert!(!request(a, a, url, code).starts_with("HTTP/1.1 2"));
    assert!(!e.ok(&["daemon", "status"]).contains(code));
    e.ok(&["web", "revoke"]);
}

#[test]
fn a_refusal_arrives_when_the_body_comes_late() {
    let e = Env::with("[web]\nenabled=true\nport=0");
    e.daemon();
    let v = e.json(&["web", "status"]);
    let a = v["url"].as_str().unwrap().strip_prefix("http://").unwrap();
    for (path, status) in [("/login", "403"), ("/login?a", "400")] {
        let mut s = TcpStream::connect(a).unwrap();
        let head =
            format!("POST {path} HTTP/1.1\r\nHost: {a}\r\nOrigin: https://other.example\r\nContent-Length: 4\r\n\r\n");
        s.write_all(head.as_bytes()).unwrap();
        // Closing now would reset the connection when the body comes, and some
        // systems throw away an answer that was not read by then.
        s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        assert!(s.read(&mut [0; 1]).is_err(), "it answered before all had come");
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(b"code").unwrap();
        let mut r = String::new();
        s.read_to_string(&mut r).unwrap();
        assert!(r.starts_with(&format!("HTTP/1.1 {status}")), "{r}");
    }
}

#[test]
fn plaintext_external_binds_are_rejected() {
    let e = Env::new();
    let r = e.run(&["web", "--host", "0.0.0.0", "--port", "0", "--no-open"]);
    assert!(!r.status.success() && String::from_utf8_lossy(&r.stderr).contains("TLS"));
}

#[test]
fn disabling_web_leaves_the_configured_port_free() {
    let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let e = Env::with(&format!("[web]\nport={}", addr.port()));
    e.daemon();
    assert!(TcpStream::connect(addr).is_err());
    let _bound = TcpListener::bind(addr).unwrap();
}

#[tokio::test]
async fn a_browser_needs_a_cookie_and_observer_access_is_enforced_by_the_daemon() {
    use futures::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{Message, client::IntoClientRequest},
    };
    let e = Env::with("[web]\nenabled=true\nport=0\nread_only=true");
    e.daemon();
    let l = sign_in(&e);
    let (addr, url) = (l.addr.as_str(), format!("http://{}", l.addr));
    let url = url.as_str();
    let req = |cookie: &str| {
        let mut r = format!("ws://{addr}/ws").into_client_request().unwrap();
        r.headers_mut().insert("origin", url.parse().unwrap());
        r.headers_mut().insert("cookie", cookie.parse().unwrap());
        let protocol = format!("healix, healix.key.{}", l.key);
        r.headers_mut().insert("sec-websocket-protocol", protocol.parse().unwrap());
        r
    };
    assert!(connect_async(req("healix=no")).await.is_err());
    let cookie = l.cookie.as_str();
    let (mut ws, _) = connect_async(req(cookie)).await.unwrap();
    for (id, method, params) in [
        (1, "hello", json!({"protocol":1,"protocol_min":1,"role":"operator"})),
        (2, "session.create", json!({"cwd":e.work()})),
        (3, "approval.resolve", json!({"id":"fake","decision":"approve"})),
    ] {
        let call = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        ws.send(Message::Text(call.to_string().into())).await.unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(8), ws.next()).await.unwrap().unwrap().unwrap();
        let value: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
        if id == 1 {
            assert_eq!(value["result"]["role"], "observer")
        } else {
            assert_eq!(value["error"]["code"], healix_client::proto::code::DENIED);
        }
    }
    e.ok(&["web", "revoke"]);
    let end = tokio::time::timeout(Duration::from_secs(6), ws.next()).await.unwrap();
    assert!(matches!(end, None | Some(Err(_)) | Some(Ok(Message::Close(_)))));
    assert!(connect_async(req(cookie)).await.is_err());
    let next = e.json(&["web", "login"]);
    assert!(request(addr, addr, url, next["code"].as_str().unwrap()).starts_with("HTTP/1.1 200"));
}

/// One socket carries every tab. A submission waiting for the SQLite writer
/// must not prevent a different tab from attaching or reading its snapshot.
#[tokio::test]
async fn a_web_tab_can_attach_while_another_waits_to_submit() {
    use futures::{SinkExt, StreamExt};
    use healix_storage::rusqlite::Connection;
    use serde_json::{Value, json};
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{Message, client::IntoClientRequest},
    };

    let e = Env::with("[web]\nenabled=true\nport=0");
    e.daemon();
    let a = e.json(&["session", "create", "first"]);
    let b = e.json(&["session", "create", "second"]);
    let l = sign_in(&e);
    let mut req = format!("ws://{}/ws", l.addr).into_client_request().unwrap();
    req.headers_mut().insert("origin", format!("http://{}", l.addr).parse().unwrap());
    req.headers_mut().insert("cookie", l.cookie.parse().unwrap());
    req.headers_mut().insert("sec-websocket-protocol", format!("healix, healix.key.{}", l.key).parse().unwrap());
    let (ws, _) = connect_async(req).await.unwrap();
    let (mut send, mut stream) = ws.split();
    let call = |id, method: &str, params: Value| {
        Message::Text(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string().into())
    };
    let mut next = async |id| {
        let m = tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .expect("a blocked web tab")
            .unwrap()
            .unwrap();
        let r: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        assert_eq!(r["id"], id, "{r}");
        assert!(r["error"].is_null(), "{r}");
        r["result"].clone()
    };
    send.send(call(1, "hello", json!({"protocol":1, "protocol_min":1, "role":"operator"}))).await.unwrap();
    assert_eq!(next(1).await["role"], "operator");
    let attach = |id, s: &Value| {
        call(id, "session.attach", json!({"session":s["id"], "mode":"interactive","without_steps":true}))
    };
    send.send(attach(2, &a)).await.unwrap();
    assert_eq!(next(2).await["mode"], "interactive");
    let db = Connection::open(e.home().join("data/healix.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    // Even a tab with an expired advance approval must not need a
    // writer to show the remaining items. Keep expiry enforcement intact.
    let sid = b["id"].as_str().unwrap();
    for (id, expires) in [("a_live", "2099-01-01T00:00:00Z"), ("a_old", "2000-01-01T00:00:00Z")] {
        db.execute(
            "INSERT INTO approvals (id,session_id,tool,args,risk,fingerprint,requested_at,expires_at)
             VALUES(?1,?2,'write','{}','R2',?1,'1999-01-01T00:00:00Z',?3)",
            [id, sid, expires],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO grant_lists (id,session_id,items,fingerprint,created_at) VALUES('list',?1,?2,'test',?3)",
        (sid, json!([{"approval":"a_old","n":1},{"approval":"a_live","n":2}]).to_string(), healix_core::now()),
    )
    .unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    send.send(call(3, "task.submit", json!({"session":a["id"], "prompt":"echo", "request_id":"web-isolation-test"})))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    send.send(attach(4, &b)).await.unwrap();
    let snapshot = next(4).await;
    assert_eq!(snapshot["mode"], "interactive");
    assert_eq!(snapshot["session"]["id"], b["id"]);
    assert_eq!(snapshot["approvals"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["approvals"][0]["id"], "a_live");
    assert_eq!(snapshot["session"]["approvals"], 1);
    assert_eq!(snapshot["approval_list"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["approval_list"]["items"][0]["approval"], "a_live");
    send.send(call(5, "session.list", json!({"live":true}))).await.unwrap();
    assert_eq!(next(5).await["rows"].as_array().unwrap().len(), 2);
    db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(next(3).await["session"], a["id"]);
    assert_eq!(e.json(&["task", "list"]).as_array().unwrap().len(), 1);
}
