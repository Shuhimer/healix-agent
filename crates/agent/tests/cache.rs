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

/// The prompt to answer; none after a result.
fn asked(b: &Value) -> &str {
    let all = b["messages"].as_array().unwrap();
    let new = all.iter().rev().take_while(|m| m["role"] == "user").filter_map(|m| m["content"].as_str());
    new.filter(|t| !t.starts_with("[System notice")).last().unwrap_or("")
}

/// The point of the prompt with this text.
fn point(rt: &Runtime, id: &str, prompt: &str) -> i64 {
    let all = rewind::points(rt, id).unwrap();
    all.iter().find(|p| p["prompt"] == prompt).unwrap_or_else(|| panic!("no {prompt}: {all:?}"))["point"]
        .as_i64()
        .unwrap()
}

#[tokio::test]
async fn going_back_keeps_the_beginning_and_tells_again_what_was_told_after_it() {
    let (url, seen) = serve(|b| match asked(b) {
        t if t.starts_with("look") => call("list_directory", json!({})),
        "find" => call("conversation_search", json!({"query": "zebra"})),
        "zebra" => json!({"content": "a zebra it is"}),
        _ => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "");
    let ws = dir.path().join("ws");
    let rules = |t: &str| std::fs::write(ws.join("AGENTS.md"), t).unwrap();
    rules("Use tabs.");
    let s = rt.create_session("chat", &ws).unwrap();
    turn(&rt, &s, "look one").await;
    s.live().permission = Some(Profile::ReadOnly);
    turn(&rt, &s, "look two").await;
    let before = seen.lock().unwrap().last().unwrap().clone();
    rules("Use spaces.");
    turn(&rt, &s, "zebra").await;
    turn(&rt, &s, "look four").await;
    assert_eq!(rewind::points(&rt, &s.id).unwrap().len(), 4);
    let cancel = CancellationToken::new();
    title::refresh(&rt, &s.id, &cancel).await.unwrap();
    assert!(seen.lock().unwrap().last().unwrap().to_string().contains("USER: zebra"));

    let go = |p: &str| rewind::conversation(&rt, &s, point(&rt, &s.id, p), &[]).unwrap();
    go("zebra");
    turn(&rt, &s, "find").await;
    let v = seen.lock().unwrap().clone();
    let (first, second) = (&v[v.len() - 2], &v[v.len() - 1]);
    goes_on(&before, first, "after going back");
    let text = first["messages"].to_string();
    assert_eq!(text.matches("Use spaces.").count(), 1, "told again: {text}");
    assert_eq!(text.matches("read-only: every change").count(), 1, "still there from before: {text}");
    assert!(text.contains("took this conversation back") && !text.contains("zebra"), "{text}");
    assert!(last(second)["content"].as_str().unwrap().contains("Nothing found."), "{second}");
    assert!(!rt.sessions.export(&s.id).unwrap().to_string().contains("a zebra it is"));
    // A title that was made from it is written anew.
    title::refresh(&rt, &s.id, &cancel).await.unwrap();
    let asked = seen.lock().unwrap().last().unwrap().to_string();
    assert!(asked.contains("USER: find") && !asked.contains("zebra"), "{asked}");
    // It is stored all the same.
    let kept = "SELECT count(*) FROM messages WHERE rewound IS NOT NULL AND body LIKE '%a zebra it is%'";
    assert_eq!(rt.db.count(kept, []).unwrap(), 1);

    // The rules are again as at the beginning, so there is nothing to tell.
    go("find");
    rules("Use tabs.");
    turn(&rt, &s, "again").await;
    let text = seen.lock().unwrap().last().unwrap()["messages"].to_string();
    assert!(!text.contains("Use spaces.") && text.matches("Use tabs.").count() == 1, "{text}");

    // Before everything: the next prompt is the first.
    go("look one");
    assert_eq!(rt.sessions.get(&s.id).unwrap().objective, "");
    turn(&rt, &s, "anew").await;
    let v = seen.lock().unwrap().last().unwrap()["messages"].clone();
    assert_eq!(v[0], before["messages"][0]);
    assert!(!v.to_string().contains("look one") && rt.sessions.get(&s.id).unwrap().objective == "anew", "{v}");
    assert!(rewind::prompt(&rt, &s.id, i64::MAX).is_err());
}

#[tokio::test]
async fn going_back_over_a_compaction_brings_back_what_it_replaced() {
    let (url, seen) = serve(|b| {
        let t = last(b)["content"].as_str().unwrap_or("");
        json!({"content": if t.starts_with("Compact this") { "THE SUMMARY" } else { "ok" }})
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "");
    let ws = dir.path().join("ws");
    std::fs::write(ws.join("AGENTS.md"), "Use tabs.").unwrap();
    let s = rt.create_session("chat", &ws).unwrap();
    let window = rt.router.capabilities(None, "default").unwrap().context_window;
    let compact = async || {
        context::compact(&rt, &s, "default", window, Some(""), &CancellationToken::new()).await.unwrap().unwrap()
    };
    let sent = || seen.lock().unwrap().last().unwrap().clone();
    turn(&rt, &s, "a1").await;
    std::fs::write(ws.join("AGENTS.md"), "Use spaces.").unwrap();
    for p in ["a2", "a3", "a4"] {
        turn(&rt, &s, p).await;
    }
    let before_a4 = sent();
    compact().await;
    for p in ["b1", "b2", "b3"] {
        turn(&rt, &s, p).await;
    }
    let before_b3 = sent();
    compact().await;
    turn(&rt, &s, "c1").await;
    let after = sent();
    assert!(after["messages"].to_string().contains("THE SUMMARY") && !after["messages"].to_string().contains("\"b1\""));

    // Between the two: the first summary and all messages since.
    rewind::conversation(&rt, &s, point(&rt, &s.id, "b3"), &[]).unwrap();
    turn(&rt, &s, "b3").await;
    assert_eq!(sent()["messages"], before_b3["messages"]);
    // Before both: every message, with the instructions of that time.
    rewind::conversation(&rt, &s, point(&rt, &s.id, "a4"), &[]).unwrap();
    assert_eq!(rt.sessions.get(&s.id).unwrap().summary, "");
    turn(&rt, &s, "a4").await;
    assert_eq!(sent()["messages"], before_a4["messages"]);
    assert_eq!(rt.db.count("SELECT count(*) FROM compactions", []).unwrap(), 0);

    // A copy has the summary, but not what was before it.
    compact().await;
    turn(&rt, &s, "d1").await;
    let copy = rt.sessions.branch(&s.id, None, true, false).unwrap();
    let p = rewind::points(&rt, &copy.id).unwrap();
    assert!(p.iter().all(|p| p["conversation"] == false), "{p:?}");
    let old = point(&rt, &copy.id, "a2");
    let copy = rt.open(&copy).unwrap();
    let e = rewind::conversation(&rt, &copy, old, &[]).unwrap_err().to_string();
    assert!(e.contains("choose a later prompt"), "{e}");
    turn(&rt, &copy, "e1").await;
    turn(&rt, &copy, "e2").await;
    let now = sent();
    rewind::conversation(&rt, &copy, point(&rt, &copy.id, "e2"), &[]).unwrap();
    turn(&rt, &copy, "e2").await;
    assert_eq!(sent()["messages"], now["messages"]);
}
