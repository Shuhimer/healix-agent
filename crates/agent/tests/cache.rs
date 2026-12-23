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
            let message = answer(&body);
            let status = if message["error"].is_null() { "200 OK" } else { "400 Bad Request" };
            let out = json!({"error": message["error"], "choices": [{"message": message, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 2, "prompt_tokens_details": {"cached_tokens": 7}}})
            .to_string();
            log.lock().unwrap().push(body);
            let head = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\nconnection: close");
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

/// A picture of that size, as far as anybody looks at it here.
fn png(width: u32, extra: usize) -> Vec<u8> {
    let head = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &width.to_be_bytes(), &600u32.to_be_bytes()].concat();
    [head, vec![0; extra]].concat()
}

/// A prompt as a person sends it, with the files it names. Returns what was
/// said about them.
async fn person(rt: &Arc<Runtime>, s: &Arc<session::Session>, input: &str) -> (TurnOutcome, Vec<String>) {
    let ui = Arc::new(Notes::default());
    let (dy, cancel): (Arc<dyn Ui>, _) = (ui.clone(), CancellationToken::new());
    rt.attach(s, input, &dy, &cancel).await;
    let o = rt.run_turn(s, input, dy, &cancel).await.unwrap();
    let notes = ui.0.lock().unwrap().clone();
    (o, notes)
}
#[derive(Default)]
struct Notes(Mutex<Vec<String>>);
#[async_trait]
impl Ui for Notes {
    fn event(&self, e: AgentEvent) {
        if let AgentEvent::Attached { path, note, code, .. } = e {
            self.0.lock().unwrap().push(format!("{path} {code}: {note}"));
        }
    }
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Once
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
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
        "see" => call("read", json!({"path": "b.png"})),
        _ => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let more = "supports_images=true";
    let rt = runtime(dir.path(), &url, more);
    let ws = dir.path().join("ws");
    std::fs::write(ws.join("AGENTS.md"), "Use tabs.").unwrap();
    let s = rt.create_session("chat", &ws).unwrap();
    turn(&rt, &s, "look").await;
    turn(&rt, &s, "load").await;
    // Pictures, from the person and from a tool. Later the files change.
    std::fs::write(ws.join("a.png"), png(800, 0)).unwrap();
    std::fs::write(ws.join("b.png"), png(801, 0)).unwrap();
    let (_, notes) = person(&rt, &s, "what is in @a.png?").await;
    assert_eq!(notes, ["a.png? : image/png, 800x600"]);
    turn(&rt, &s, "see").await;
    let sent = seen.lock().unwrap().last().unwrap().clone();
    let image = &last(&sent)["content"];
    assert!(image[0]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,iVBORw0KGgo"), "{image}");
    assert!(image[1]["text"].as_str().unwrap().contains("you read b.png: the image before this text"), "{image}");
    let shown = |v: &Value| v["messages"].to_string().matches("image_url\":{").count();
    assert_eq!(shown(&sent), 2);
    std::fs::write(ws.join("a.png"), "gone").unwrap();
    std::fs::remove_file(ws.join("b.png")).unwrap();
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
    let rt = runtime(dir.path(), &url, more);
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
    assert_eq!((shown(&chat[chat.len() - 1]), shown(&copied[0])), (2, 2), "still there, and in the copy");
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

const REFUSED: fn(&Value) -> Value = |b| match b["messages"].to_string().contains("AAAAAAAA") {
    true => json!({"error": {"message": "Could not process image"}}),
    false => json!({"content": "ok"}),
};

#[tokio::test]
async fn a_refused_image_does_not_stay_in_the_way() {
    let (url, seen) = serve(REFUSED).await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "supports_images=true");
    let ws = dir.path().join("ws");
    let s = rt.create_session("chat", &ws).unwrap();
    std::fs::write(ws.join("good.png"), png(1, 0)).unwrap();
    std::fs::write(ws.join("bad.png"), png(1, 99)).unwrap();
    person(&rt, &s, "see @good.png").await;
    let (o, notes) = person(&rt, &s, "see @bad.png").await;
    assert_eq!(o.text, "ok");
    assert!(notes[1].starts_with("bad.png refused: ") && notes[1].contains("Could not process image"), "{notes:?}");
    turn(&rt, &s, "and now?").await;
    let v = seen.lock().unwrap().clone();
    assert_eq!(v.len(), 4, "tried without it once, and then not with it again");
    goes_on(&v[2], &v[3], "after it was refused");
    let all = v[3]["messages"].to_string();
    assert_eq!((all.matches("image_url\":{").count(), all.matches("1 image(s) left out here").count()), (1, 1));

    // Another reason: the picture is not to blame and stays.
    let (url, seen) = serve(|b| match b["messages"].to_string().contains("nonsense") {
        true => json!({"error": {"message": "unknown field"}}),
        false => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "supports_images=true");
    let ws = dir.path().join("ws");
    let s = rt.create_session("chat", &ws).unwrap();
    std::fs::write(ws.join("good.png"), png(1, 0)).unwrap();
    person(&rt, &s, "see @good.png").await;
    let e = rt.run_turn(&s, "nonsense", Arc::new(Quiet), &CancellationToken::new()).await.unwrap_err();
    assert!(e.to_string().contains("unknown field"), "{e}");
    assert_eq!(seen.lock().unwrap().len(), 3);
    assert!(rt.sessions.active(&s.id).unwrap().iter().all(|(_, m)| m.images().iter().all(|i| !i.refused)));
}

#[tokio::test]
async fn images_are_limited_kept_apart_and_deleted_with_the_session() {
    let (url, seen) = serve(|b| {
        let t = last(b)["content"].as_str().unwrap_or("");
        if t.starts_with("Compact this conversation") {
            json!({"content": "THE SUMMARY"})
        } else if t == "try" {
            call("read", json!({"path": "0.png"}))
        } else {
            json!({"content": "ok"})
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    // Nobody has said that the model takes them.
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &ws).unwrap();
    for n in 0..21 {
        std::fs::write(ws.join(format!("{n}.png")), png(n + 1, 0)).unwrap();
    }
    let (_, notes) = person(&rt, &s, "see @0.png").await;
    assert!(notes[0].starts_with("0.png model: not attached: the model p/m takes no images"), "{notes:?}");
    turn(&rt, &s, "try").await;
    let v = seen.lock().unwrap().last().unwrap()["messages"].to_string();
    assert!(v.contains("set supports_images") && !v.contains("image_url"), "{v}");
    drop(rt);

    let rt = runtime(dir.path(), &url, "supports_images=true");
    let s = rt.create_session("chat", &ws).unwrap();
    let count = |id: &str| rt.db.count("SELECT count(*) FROM images WHERE session_id=?1", [id]).unwrap();
    std::fs::write(ws.join("wide.png"), png(9000, 0)).unwrap();
    std::fs::write(ws.join("large.png"), png(1, 3_750_000)).unwrap();
    std::fs::write(ws.join("half.png"), &png(1, 0)[..20]).unwrap();
    let (_, notes) = person(&rt, &s, "@wide.png @large.png @half.png").await;
    for (n, code) in notes.iter().zip(["side", "bytes", "damaged"]) {
        assert!(n.contains(&format!(" {code}: not attached: ")), "{n}");
    }
    assert_eq!((notes.len(), count(&s.id)), (3, 0));

    let names = |r: std::ops::Range<u32>| r.map(|n| format!("@{n}.png")).collect::<Vec<_>>().join(" ");
    person(&rt, &s, &names(0..10)).await;
    person(&rt, &s, &names(10..20)).await;
    let (_, notes) = person(&rt, &s, "@20.png").await;
    assert!(notes[0].starts_with("20.png full: "), "{notes:?}");
    assert_eq!(count(&s.id), 20);
    let export = rt.sessions.export(&s.id).unwrap().to_string();
    assert!(export.contains("19.png") && !export.contains("iVBOR"), "{export}");
    let largest = rt.db.count("SELECT max(length(body)) FROM messages", []).unwrap();
    assert!(largest < 2000, "{largest}");

    // Compacting is asked with the same pictures; afterwards there is room.
    let window = rt.router.capabilities(None, "default").unwrap().context_window;
    let before = seen.lock().unwrap().last().unwrap().clone();
    let cancel = CancellationToken::new();
    context::compact(&rt, &s, "default", window, Some(""), &cancel).await.unwrap().unwrap();
    goes_on(&before, seen.lock().unwrap().last().unwrap(), "the question for a summary");
    let (_, notes) = person(&rt, &s, "@20.png").await;
    assert_eq!(notes, ["20.png : image/png, 21x600"]);
    let found = context::recall(&rt.sessions.history(&s.id).unwrap(), Some("13.png image"), None, None).unwrap();
    assert!(found.contains("13.png: the image before this text"), "{found}");
    rt.sessions.delete(&s.id).unwrap();
    assert_eq!(count(&s.id), 0);
}
