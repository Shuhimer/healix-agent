//! What a service can reuse of its work: every request has to begin exactly
//! like the one before. Looks at the bytes that leave this process.
use async_trait::async_trait;
use healix_agent::*;
use healix_core::{Config, Paths, config::Profile};
use healix_storage::Db;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

struct Quiet;
#[async_trait]
impl Ui for Quiet {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Once
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

type Seen = Arc<Mutex<Vec<Value>>>;

/// A server for Chat Completions that keeps what it was sent. `answer` gives
/// the message for a request.
async fn serve(answer: fn(&Value) -> Value) -> (String, Seen) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    let seen = Seen::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let (mut buf, mut chunk) = (vec![], vec![0; 65536]);
            let body: Value = loop {
                let n = s.read(&mut chunk).await.unwrap_or(0);
                buf.extend_from_slice(&chunk[..n]);
                let end = buf.windows(4).position(|w| w == b"\r\n\r\n");
                if let Some(v) = end.and_then(|at| serde_json::from_slice(&buf[at + 4..]).ok()) {
                    break v;
                }
                if n == 0 {
                    return;
                }
            };
            let out = json!({"choices": [{"message": answer(&body), "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 2, "prompt_tokens_details": {"cached_tokens": 7}}})
            .to_string();
            log.lock().unwrap().push(body);
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close";
            let _ = s.write_all(format!("{head}\r\ncontent-length: {}\r\n\r\n{out}", out.len()).as_bytes()).await;
        }
    });
    (url, seen)
}

fn runtime(dir: &Path, url: &str, more: &str) -> Arc<Runtime> {
    let text = format!(
        "[model]\nprovider='p'\nname='m'\n[providers.p]\nkind='openai_compatible'\nbase_url='{url}'\nsupports_streaming=false\n{more}"
    );
    let c = Config::parse_toml(&text, &dir.join("c.toml")).unwrap();
    let paths = Paths::under(&dir.join("home"));
    paths.ensure().unwrap();
    std::fs::create_dir_all(dir.join("ws")).unwrap();
    let db = Db::open(&paths.database()).unwrap();
    Runtime::new(c, paths, db).unwrap()
}

fn call(name: &str, arguments: Value) -> Value {
    json!({"content": "", "tool_calls": [{"id": format!("c_{name}"), "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}}]})
}

fn last(body: &Value) -> &Value {
    body["messages"].as_array().unwrap().last().unwrap()
}

async fn turn(rt: &Arc<Runtime>, s: &Arc<session::Session>, input: &str) -> TurnOutcome {
    rt.run_turn(s, input, Arc::new(Quiet), &CancellationToken::new()).await.unwrap()
}

/// How many tools `b` has more than `a`, whose request it has to go on from.
fn goes_on(a: &Value, b: &Value, what: &str) -> usize {
    let part = |v: &Value, k: &str| v[k].as_array().cloned().unwrap_or_default();
    for k in ["messages", "tools"] {
        let (a, b) = (part(a, k), part(b, k));
        assert!(a.len() <= b.len(), "{what}: {k} became fewer");
        for (n, (x, y)) in a.iter().zip(&b).enumerate() {
            assert_eq!(x.to_string(), y.to_string(), "{what}: {k}[{n}] is not as it was");
        }
    }
    part(b, "tools").len() - part(a, "tools").len()
}

#[tokio::test]
async fn every_request_begins_like_the_one_before() {
    let (url, seen) = serve(|b| match last(b)["content"].as_str().unwrap_or("") {
        "load" => call("tool_search", json!({"query": "memory_search"})),
        "look" => call("list_directory", json!({})),
        _ => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "");
    let ws = dir.path().join("ws");
    std::fs::write(ws.join("AGENTS.md"), "Use tabs.").unwrap();
    let s = rt.create_session("chat", &ws).unwrap();
    turn(&rt, &s, "look").await;
    turn(&rt, &s, "load").await;
    // Everything that used to be written into the instructions changes.
    std::fs::write(ws.join("AGENTS.md"), "Use spaces.").unwrap();
    s.live().permission = Some(Profile::ReadOnly);
    turn(&rt, &s, "이제 한국어로 답해줘").await;
    let n = seen.lock().unwrap().len();
    let all = seen.lock().unwrap()[n - 1]["messages"].to_string();
    for want in ["Use spaces.", "read-only", "Reply in Korean"] {
        assert!(all.contains(want), "{want} was not told: {all}");
    }
    turn(&rt, &s, "계속").await;
    let told = seen.lock().unwrap().last().unwrap()["messages"].to_string();
    assert_eq!(told.matches("Use spaces.").count(), 1, "told once");

    // After a restart, and in a copy of the conversation.
    let info = rt.sessions.get(&s.id).unwrap();
    let copy = rt.sessions.branch(&s.id, None, true, false).unwrap();
    drop((s, rt));
    let rt = runtime(dir.path(), &url, "");
    let again = rt.open(&info).unwrap();
    again.live().permission = Some(Profile::ReadOnly);
    turn(&rt, &again, "더 해줘").await;
    let copy = rt.open(&copy).unwrap();
    copy.live().permission = Some(Profile::ReadOnly);
    turn(&rt, &copy, "다르게 해줘").await;

    let v = seen.lock().unwrap().clone();
    let (chat, copied) = v.split_at(v.len() - 1);
    let new: Vec<usize> = chat.windows(2).map(|w| goes_on(&w[0], &w[1], "conversation")).collect();
    assert_eq!(new.iter().sum::<usize>(), 1, "one tool was loaded, at the end: {new:?}");
    goes_on(&chat[chat.len() - 2], &copied[0], "copy");
    let used = rt.sessions.get(&info.id).unwrap();
    assert_eq!(used.cached_tokens, 7 * chat.len() as u64, "counted as the service reports it");
}

#[tokio::test]
async fn compacting_goes_on_from_the_conversation_and_loses_no_request() {
    let (url, seen) = serve(|b| {
        let t = last(b)["content"].as_str().unwrap_or("");
        if t.starts_with("Compact this conversation") {
            json!({"content": "THE SUMMARY"})
        } else if t == "find it" {
            call("conversation_search", json!({"query": "zebra"}))
        } else {
            json!({"content": if t.contains("number 1 ") { "the secret animal is a zebra" } else { "ok" }})
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    for n in 0..5 {
        turn(&rt, &s, &format!("request number {n} from me")).await;
    }
    let cancel = CancellationToken::new();
    let window = rt.router.capabilities(None, "default").unwrap().context_window;
    let r = context::compact(&rt, &s, "default", window, Some(""), &cancel).await.unwrap();
    assert!(r.is_some());
    let v = seen.lock().unwrap().clone();
    assert_eq!(v.len(), 6);
    assert_eq!(goes_on(&v[4], &v[5], "the question for a summary"), 0);
    let sum = rt.sessions.get(&s.id).unwrap().summary;
    for want in ["THE SUMMARY", "request number 0 from me", "request number 1 from me", "request number 2 from me"] {
        assert!(sum.contains(want), "missing {want}: {sum}");
    }
    assert!(!sum.contains("zebra"));

    // Instructions and tools stay as they are, and the text can be found.
    turn(&rt, &s, "find it").await;
    let v = seen.lock().unwrap().clone();
    assert_eq!(v[6]["tools"], v[5]["tools"]);
    assert_eq!(v[6]["messages"][0], v[5]["messages"][0]);
    assert!(v[6]["messages"].as_array().unwrap().len() < v[5]["messages"].as_array().unwrap().len());
    assert!(last(&v[7])["content"].as_str().unwrap().contains("the secret animal is a zebra"));
    goes_on(&v[6], &v[7], "after it");
}

#[tokio::test]
async fn a_model_chosen_for_summaries_gets_a_request_of_its_own() {
    let (url, seen) = serve(|_| json!({"content": "fine"})).await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "[model.tasks]\nsummarize='p/small'\n");
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    for n in 0..5 {
        turn(&rt, &s, &format!("request {n}")).await;
    }
    context::compact(&rt, &s, "default", 100_000, Some(""), &CancellationToken::new()).await.unwrap().unwrap();
    let v = seen.lock().unwrap().last().unwrap().clone();
    assert_eq!((v["model"].as_str(), v["messages"].as_array().unwrap().len()), (Some("small"), 2));
}

#[tokio::test]
async fn a_limit_ends_the_turn_and_keeps_the_beginning() {
    // It calls a tool as long as it has any.
    let (url, seen) = serve(|b| match b["tools"].is_array() {
        true => call("list_directory", json!({})),
        false => json!({"content": "this is where I am"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "[agent]\nmax_steps=2\n");
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    let o = turn(&rt, &s, "go").await;
    assert_eq!((o.stop, o.text.as_str()), (StopKind::StepBudget, "this is where I am"));
    let v = seen.lock().unwrap().clone();
    assert_eq!(v.len(), 4);
    assert_eq!(goes_on(&v[1], &v[2], "at the limit"), 0);
    assert_eq!(v[2]["messages"], v[3]["messages"], "asked once more, without tools");
    assert_eq!(v[2]["messages"].to_string().matches("limit of this turn").count(), 1);
}
