//! Reasoning on the next request, before and after reopening a real session.
use async_trait::async_trait;
use healix_agent::*;
use healix_core::{Config, Paths};
use healix_storage::Db;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

const KEY: &str = "sk-synthetic0123456789abcdefgh";
const SIGNED: &str = "opaque-signed-content";

struct Watch;
#[async_trait]
impl Ui for Watch {
    fn event(&self, event: AgentEvent) {
        let text = serde_json::to_string(&event).unwrap();
        assert!(!text.contains(KEY) && !text.contains(SIGNED));
    }
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Once
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

fn response(kind: &str, first: bool) -> Value {
    match (kind, first) {
        ("anthropic", true) => json!({"type":"message","stop_reason":"tool_use","content":[
            {"type":"thinking","thinking":"private","signature":SIGNED},
            {"type":"tool_use","id":"c","name":"read","input":{"path":"note"}}]}),
        ("anthropic", false) => {
            json!({"type":"message","stop_reason":"end_turn","content":[{"type":"text","text":"done"}]})
        }
        ("openai", true) => json!({"status":"completed","output":[
            {"type":"reasoning","encrypted_content":SIGNED},
            {"type":"function_call","call_id":"c","name":"read","arguments":json!({"path":"note"}).to_string()}]}),
        ("openai", false) => {
            json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"done"}]}]})
        }
        (_, true) => {
            json!({"choices":[{"finish_reason":"tool_calls","message":{"reasoning_content":format!("inspect {KEY}"),
            "tool_calls":[{"id":"c","type":"function","function":{"name":"read","arguments":json!({"path":"note"}).to_string()}}]}}]})
        }
        (_, false) => json!({"choices":[{"finish_reason":"stop","message":{"content":"done"}}]}),
    }
}

async fn exchange(kind: &'static str) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = tokio::spawn(async move {
        let mut seen = vec![];
        for step in 0..3 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (mut bytes, mut chunk) = (vec![], vec![0; 8192]);
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&chunk[..n]);
                if let Some(body) = bytes
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .and_then(|at| serde_json::from_slice::<Value>(&bytes[at + 4..]).ok())
                {
                    seen.push(body.to_string());
                    break;
                }
            }
            let body = response(kind, step == 0).to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
        seen
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note"), "checked").unwrap();
    let open = || {
        let text = format!(
            "[model]\nprovider='p'\nname='m'\n[providers.p]\nkind='{kind}'\nbase_url='http://{address}/v1'\nsupports_streaming=false"
        );
        let config = Config::parse_toml(&text, &dir.path().join("c.toml")).unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        paths.ensure().unwrap();
        let db = Db::open(&paths.database()).unwrap();
        Runtime::new(config, paths, db).unwrap()
    };
    let rt = open();
    let s = rt.create_session("chat", dir.path()).unwrap();
    let id = s.id.clone();
    let cancel = CancellationToken::new();
    assert_eq!(rt.run_turn(&s, "inspect", Arc::new(Watch), &cancel).await.unwrap().steps, 2);
    rt.sessions.db.backup(&dir.path().join("backup.db")).unwrap();
    let export = rt.sessions.export(&id).unwrap().to_string();
    assert!(!export.contains(KEY) && !export.contains(SIGNED));
    // Simulate an upgrade from a stored system prompt without batching advice.
    if kind == "openai_compatible" {
        let mut old = serde_json::to_value(rt.sessions.frame(&id).unwrap().unwrap()).unwrap();
        let base =
            old["sections"][0][1].as_str().unwrap().split_once("- Request independent read-only").unwrap().0.to_owned();
        old["sections"][0][1] = json!(base);
        rt.sessions.set_frame(&id, &serde_json::from_value(old).unwrap()).unwrap();
    }
    drop((rt, s));
    let rt = open();
    let s = rt.open(&rt.sessions.get(&id).unwrap()).unwrap();
    rt.run_turn(&s, "resume", Arc::new(Watch), &cancel).await.unwrap();
    let seen = requests.await.unwrap();
    assert!(seen.iter().all(|r| !r.contains(KEY)));
    if kind == "openai_compatible" {
        assert!(seen[1..].iter().all(|r| r.contains("inspect [REDACTED]")));
    } else {
        assert!(seen[1].contains(SIGNED));
        assert!(!seen[2].contains(SIGNED));
    }
    assert!(seen[1].contains("checked"));
    assert!(seen[0].contains("independent read-only"));
    assert_eq!(seen[2].contains("independent read-only"), kind != "openai_compatible");
    let mut dirs = vec![dir.path().to_owned()];
    while let Some(path) = dirs.pop() {
        for entry in path.read_dir().unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                for secret in [KEY, SIGNED] {
                    assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()), "{path:?}");
                }
            }
        }
    }
}

#[tokio::test]
async fn reasoning_in_compatible_requests_is_masked() {
    exchange("openai_compatible").await;
}

#[tokio::test]
async fn signed_thinking_is_only_in_memory() {
    exchange("anthropic").await;
}

#[tokio::test]
async fn encrypted_reasoning_is_only_in_memory() {
    exchange("openai").await;
}
