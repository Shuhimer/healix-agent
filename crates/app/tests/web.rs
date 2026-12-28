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
    assert!(res.starts_with("http/1.1 204") && res.contains("httponly") && res.contains("samesite=strict"));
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
    let info = e.json(&["web", "login"]);
    let url = info["url"].as_str().unwrap();
    let addr = url.strip_prefix("http://").unwrap();
    let req = |cookie: &str| {
        let mut r = format!("ws://{addr}/ws").into_client_request().unwrap();
        r.headers_mut().insert("origin", url.parse().unwrap());
        r.headers_mut().insert("cookie", cookie.parse().unwrap());
        r
    };
    assert!(connect_async(req("healix=no")).await.is_err());
    let res = request(addr, addr, url, info["code"].as_str().unwrap());
    let cookie = res
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
        .unwrap()
        .split_once(':')
        .unwrap()
        .1
        .trim()
        .split(';')
        .next()
        .unwrap();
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
    assert!(request(addr, addr, url, next["code"].as_str().unwrap()).starts_with("HTTP/1.1 204"));
}
