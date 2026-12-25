//! What a service can reuse of its work: every request has to begin exactly
//! like the one before. Looks at the bytes that leave this process.
use async_trait::async_trait;
use healix_agent::*;
use healix_core::{Config, Paths, config::Profile};
use healix_storage::Db;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;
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
/// the message for a request, or an `error`, which may have a `status`.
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
            let status = match message["error"]["status"].as_u64() {
                Some(n) => format!("{n} Because"),
                None if message["error"].is_null() => "200 OK".into(),
                None => "400 Bad Request".into(),
            };
            let out = json!({"error": message["error"], "choices": [{"message": message, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": if body.to_string().contains("uncounted") { 0 } else { 10 }, "completion_tokens": 2, "prompt_tokens_details": {"cached_tokens": 7}}})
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
    configured(dir, &text)
}

fn configured(dir: &Path, text: &str) -> Arc<Runtime> {
    let c = Config::parse_toml(text, &dir.join("c.toml")).unwrap();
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
    rt.attach("default", s, input, &dy, &cancel).await;
    let o = rt.run_turn(s, input, dy, &cancel).await.unwrap();
    let notes = ui.0.lock().unwrap().clone();
    (o, notes)
}
#[derive(Default)]
struct Notes(Mutex<Vec<String>>, Mutex<Vec<usize>>, Mutex<Vec<String>>);
#[async_trait]
impl Ui for Notes {
    fn event(&self, e: AgentEvent) {
        match e {
            AgentEvent::Attached { path, note, code, .. } => {
                self.0.lock().unwrap().push(format!("{path} {code}: {note}"));
            }
            AgentEvent::Notice { message } => self.2.lock().unwrap().push(message),
            AgentEvent::Compacted { .. } => self.0.lock().unwrap().push("compacted".into()),
            AgentEvent::Usage { context_tokens: n, .. } => self.1.lock().unwrap().push(n),
            _ => {}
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

/// Agrees to every plan, as the daemon does it for a person.
struct Agrees(Arc<session::Session>);
#[async_trait]
impl Ui for Agrees {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Once
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
    async fn propose(&self, _: &str) -> PlanAnswer {
        self.0.live().planning.store(false, SeqCst);
        PlanAnswer::Agreed
    }
}

#[tokio::test]
async fn planning_only_adds_to_the_end() {
    fn all(b: &Value) -> String {
        b["messages"].to_string()
    }
    let (url, seen) = serve(|b| match last(b)["content"].as_str().unwrap_or("") {
        "load" => call("tool_search", json!({"query": "memory_search"})),
        "propose" => call("plan_propose", json!({"plan": "1. write a file"})),
        // The changed permission is told after the answer.
        _ if all(b).contains("The operator agreed to this plan") && !all(b).contains("c_write") => {
            call("write", json!({"path": "f.txt", "content": "x"}))
        }
        _ => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    let plan = |rt: &Arc<Runtime>, s: &session::Session, on: bool| {
        rt.sessions.set_planning(&s.id, on).unwrap();
        s.live().planning.store(on, SeqCst);
    };
    turn(&rt, &s, "load").await;
    turn(&rt, &s, "before").await;
    let first = seen.lock().unwrap().len();
    let names = seen.lock().unwrap()[0]["tools"].to_string();
    assert!(names.contains("plan_propose"), "it is there before it is needed");
    plan(&rt, &s, true);
    turn(&rt, &s, "look around").await;
    // Agreed in the middle of a turn, and carried out in it.
    rt.run_turn(&s, "propose", Arc::new(Agrees(s.clone())), &CancellationToken::new()).await.unwrap();
    rt.sessions.set_planning(&s.id, false).unwrap();
    assert!(dir.path().join("ws/f.txt").exists());
    turn(&rt, &s, "after the plan").await;
    // Left without a plan.
    plan(&rt, &s, true);
    turn(&rt, &s, "look again").await;
    plan(&rt, &s, false);
    turn(&rt, &s, "after planning").await;
    // The program ends while the session plans.
    plan(&rt, &s, true);
    turn(&rt, &s, "once more").await;
    let id = s.id.clone();
    drop((s, rt));
    let rt = runtime(dir.path(), &url, "");
    let s = rt.open(&rt.sessions.get(&id).unwrap()).unwrap();
    assert!(s.planning());
    turn(&rt, &s, "still planning").await;
    plan(&rt, &s, false);
    turn(&rt, &s, "the end").await;

    let v = seen.lock().unwrap().clone();
    for w in v[first - 1..].windows(2) {
        assert_eq!(goes_on(&w[0], &w[1], "planning"), 0, "no tool comes or goes");
    }
    // Told once for each time that it began.
    let all = v.last().unwrap()["messages"].to_string();
    assert_eq!(all.matches("planning: every change is denied").count(), 3, "{all}");
}

#[tokio::test]
async fn approval_in_advance_only_adds_to_the_end() {
    use healix_agent::grants::{self, Caller, New, Until};
    let (url, seen) = serve(|b| match last(b)["content"].as_str().unwrap_or("") {
        "list" => {
            let c = json!({"tool": "exec", "arguments": {"program": "unknown-tool"}, "reason": "to see"});
            call("approval_propose", json!({"calls": [c]}))
        }
        t if t.contains("approved in advance") || t == "run" => call("exec", json!({"program": "unknown-tool"})),
        _ => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    turn(&rt, &s, "hello").await;
    turn(&rt, &s, "list").await;
    let l = grants::open_list(&rt.db, &s.id).unwrap().expect("a list");
    let op = serde_json::from_value(l["items"][0]["op"].clone()).unwrap();
    let c = Caller::of(&s);
    let (session, workspace) = (c.session.as_str(), c.workspace.as_str());
    let until = Until::Withdrawn;
    let n = New { session, workspace, reach: "session", covers: "exact", until, source: "list", by: "me" };
    let g = grants::add(&rt.db, &rt.host.hostname, &op, n).unwrap();
    // As the daemon tells it, and later that it is withdrawn.
    s.live().inbox.push("the operator approved in advance: unknown-tool".into());
    turn(&rt, &s, "run").await;
    grants::withdraw(&rt.db, g["id"].as_str().unwrap(), "me").unwrap();
    s.live().inbox.push("the operator withdrew it".into());
    turn(&rt, &s, "bye").await;
    let v = seen.lock().unwrap().clone();
    for w in v.windows(2) {
        assert_eq!(goes_on(&w[0], &w[1], "approval in advance"), 0, "no tool comes or goes");
    }
    assert_eq!(grants::get(&rt.db, g["id"].as_str().unwrap()).unwrap()["uses"], 1);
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
    let r = context::compact(&rt, &s, "default", Some(""), &cancel).await.unwrap();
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
    context::compact(&rt, &s, "default", Some(""), &CancellationToken::new()).await.unwrap().unwrap();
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
    let largest = rt.db.messages(&s.id, false).unwrap().iter().map(|(_, body)| body.len()).max().unwrap();
    assert!(largest < 2000, "{largest}");

    // Compacting is asked with the same pictures; afterwards there is room.
    let before = seen.lock().unwrap().last().unwrap().clone();
    let cancel = CancellationToken::new();
    context::compact(&rt, &s, "default", Some(""), &cancel).await.unwrap().unwrap();
    goes_on(&before, seen.lock().unwrap().last().unwrap(), "the question for a summary");
    let (_, notes) = person(&rt, &s, "@20.png").await;
    assert_eq!(notes, ["20.png : image/png, 21x600"]);
    let found = context::recall(&rt.sessions.history(&s.id).unwrap(), Some("13.png image"), None, None).unwrap();
    assert!(found.contains("13.png: the image before this text"), "{found}");
    rt.sessions.delete(&s.id).unwrap();
    assert_eq!(count(&s.id), 0);
}

/// Whether a picture of the conversation is marked as refused, for each.
fn marks(rt: &Runtime, s: &session::Session) -> Vec<bool> {
    let all = rt.sessions.active(&s.id).unwrap();
    all.iter().flat_map(|(_, m)| m.images()).map(|i| i.refused).collect()
}
fn pictures(v: &Value) -> usize {
    v["messages"].to_string().matches("image_url\":{").count()
}

#[tokio::test]
async fn a_body_that_is_too_large_is_first_tried_without_the_new_image() {
    // A proxy in between that knows nothing of images.
    let (url, seen) = serve(|b| match b["messages"].to_string().contains("AAAAAAAA") {
        true => json!({"error": {"status": 413, "message": "Request Entity Too Large"}}),
        false => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "supports_images=true");
    let ws = dir.path().join("ws");
    let s = rt.create_session("chat", &ws).unwrap();
    std::fs::write(ws.join("good.png"), png(1, 0)).unwrap();
    std::fs::write(ws.join("big.png"), png(1, 99)).unwrap();
    person(&rt, &s, "see @good.png").await;
    for n in 0..5 {
        turn(&rt, &s, &format!("request {n}")).await;
    }
    let (o, notes) = person(&rt, &s, "see @big.png").await;
    assert_eq!((o.text.as_str(), notes.len()), ("ok", 2), "{notes:?}");
    assert!(notes[1].starts_with("big.png refused: "), "{notes:?}");
    assert_eq!(marks(&rt, &s), [false, true]);
    assert_eq!(rt.sessions.get(&s.id).unwrap().summary, "", "nothing was compacted");
    assert_eq!(seen.lock().unwrap().len(), 8);

    // The conversation itself is too long: that helps, and the picture stays.
    let (url, _) = serve(|b| match b["messages"].as_array().unwrap().len() > 9 {
        true => json!({"error": {"status": 413, "message": "Request Entity Too Large"}}),
        false => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "supports_images=true");
    let ws = dir.path().join("ws");
    let s = rt.create_session("chat", &ws).unwrap();
    std::fs::write(ws.join("good.png"), png(1, 0)).unwrap();
    for n in 0..4 {
        turn(&rt, &s, &format!("request {n}")).await;
    }
    let (o, notes) = person(&rt, &s, "see @good.png").await;
    assert_eq!((o.text.as_str(), &notes[1..]), ("ok", &["compacted".to_string()][..]), "{notes:?}");
    assert_eq!(marks(&rt, &s), [false]);
}

#[tokio::test]
async fn an_accepted_image_survives_errors_about_something_else() {
    let (url, seen) = serve(|b| {
        let (t, images) = (last(b)["content"].as_str().unwrap_or(""), pictures(b));
        match t {
            "busy" if images > 0 => json!({"error": {"status": 409, "message": "model is being loaded"}}),
            "strict" if images > 0 => json!({"error": {"message": "bad request"}}),
            "blind" if images > 0 => json!({"error": {"message": "too many images"}}),
            _ => json!({"content": "ok"}),
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "supports_images=true");
    let ws = dir.path().join("ws");
    let s = rt.create_session("chat", &ws).unwrap();
    std::fs::write(ws.join("good.png"), png(1, 0)).unwrap();
    person(&rt, &s, "see @good.png").await;
    let e = rt.run_turn(&s, "busy", Arc::new(Quiet), &CancellationToken::new()).await.unwrap_err();
    assert!(e.to_string().contains("being loaded"), "{e}");
    assert_eq!((seen.lock().unwrap().len(), marks(&rt, &s)), (2, vec![false]), "not tried without it");
    // Going without it helps this once, and the next request has it again.
    assert_eq!(turn(&rt, &s, "strict").await.text, "ok");
    assert_eq!(marks(&rt, &s), [false]);
    turn(&rt, &s, "more").await;
    let v = seen.lock().unwrap().clone();
    assert_eq!(v.iter().map(pictures).collect::<Vec<_>>(), [1, 1, 1, 0, 1]);
    goes_on(&v[2], &v[4], "after a passing error");
    // An error that speaks of images is believed.
    turn(&rt, &s, "blind").await;
    assert_eq!(marks(&rt, &s), [true]);
}

#[tokio::test]
async fn what_a_fallback_refuses_stays_for_the_first_model() {
    let (first, seen) = serve(|b| match last(b)["content"].to_string().contains("good.png") {
        true => json!({"error": {"status": 503, "message": "down"}}),
        false => json!({"content": "first"}),
    })
    .await;
    let (second, other) = serve(|b| match pictures(b) {
        0 => json!({"content": "second"}),
        _ => json!({"error": {"message": "this model cannot see an image"}}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let p = |n: &str, url: &str| {
        format!(
            "[providers.{n}]\nkind='openai_compatible'\nbase_url='{url}'\nsupports_streaming=false\nsupports_images=true\nmax_retries=0\n"
        )
    };
    let model = "[model]\nprovider='p'\nname='m'\nfallback=['q/m']\n";
    let rt = configured(dir.path(), &format!("{model}{}{}", p("p", &first), p("q", &second)));
    let ws = dir.path().join("ws");
    let s = rt.create_session("chat", &ws).unwrap();
    std::fs::write(ws.join("good.png"), png(1, 0)).unwrap();
    let (o, notes) = person(&rt, &s, "see @good.png").await;
    assert_eq!((o.text.as_str(), notes.len()), ("second", 1), "{notes:?}");
    assert_eq!((marks(&rt, &s), other.lock().unwrap().len()), (vec![false], 2));
    assert_eq!(turn(&rt, &s, "and now?").await.text, "first");
    assert_eq!(pictures(seen.lock().unwrap().last().unwrap()), 1);
}

/// Ends the work as soon as the picture was read. The other call runs at the
/// same time and may be done before or after it.
struct Ends(CancellationToken, Arc<session::Session>, bool);
#[async_trait]
impl Ui for Ends {
    fn event(&self, e: AgentEvent) {
        if let AgentEvent::ToolFinished { call_id, .. } = e
            && call_id == "c_read"
        {
            if self.2 {
                self.1.pause.store(true, std::sync::atomic::Ordering::Relaxed);
            } else {
                self.0.cancel();
            }
        }
    }
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Once
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

#[tokio::test]
async fn an_image_that_was_read_survives_the_end_of_the_program() {
    let (url, seen) = serve(|b| match last(b)["content"].as_str().unwrap_or("") {
        "see" => {
            let mut m = call("read", json!({"path": "a.png"}));
            let mut second = m["tool_calls"][0].clone();
            second["id"] = json!("c_2");
            second["function"]["arguments"] = json!("{\"path\":\"note.txt\"}");
            m["tool_calls"].as_array_mut().unwrap().push(second);
            m
        }
        _ => json!({"content": "ok"}),
    })
    .await;
    for pause in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let rt = runtime(dir.path(), &url, "supports_images=true");
        std::fs::write(ws.join("a.png"), png(1, 0)).unwrap();
        std::fs::write(ws.join("note.txt"), "text").unwrap();
        let s = rt.create_session("chat", &ws).unwrap();
        let cancel = CancellationToken::new();
        let o = rt.run_turn(&s, "see", Arc::new(Ends(cancel.clone(), s.clone(), pause)), &cancel).await.unwrap();
        assert_eq!(o.stop, if pause { StopKind::Paused } else { StopKind::Cancelled });
        let info = rt.sessions.get(&s.id).unwrap();
        drop((s, rt));

        let rt = runtime(dir.path(), &url, "supports_images=true");
        let s = rt.open(&info).unwrap();
        turn(&rt, &s, "go on").await;
        let sent = seen.lock().unwrap().last().unwrap().clone();
        let roles: Vec<&str> =
            sent["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
        let at = roles.iter().position(|r| *r == "assistant").unwrap();
        assert_eq!(roles[at..at + 4], ["assistant", "tool", "tool", "user"], "{sent}");
        assert_eq!(pictures(&sent), 1);
        assert!(!sent["messages"].to_string().contains("did not reach"));

        // It ended between the result and the picture: the model is told once.
        let (seq, _) = rt.sessions.active(&s.id).unwrap().into_iter().find(|(_, m)| !m.images().is_empty()).unwrap();
        rt.db.exec("DELETE FROM messages WHERE session_id=?1 AND seq>=?2", (&s.id, seq)).unwrap();
        rt.sessions.repair(&s.id).unwrap();
        rt.sessions.repair(&s.id).unwrap();
        let all = rt.sessions.active(&s.id).unwrap();
        assert_eq!(all.iter().filter(|(_, m)| m.text().contains("did not reach this conversation")).count(), 1);
        assert!(all.last().unwrap().1.text().contains("Read the file again"));
    }
}

#[tokio::test]
async fn the_model_of_the_running_turn_decides_about_images() {
    let (url, seen) = serve(|b| match last(b)["content"].as_str().unwrap_or("") {
        "see" => call("read", json!({"path": "a.png"})),
        _ => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let sees = format!(
        "[model.tasks]\nreport='v/m'\n[providers.v]\nkind='openai_compatible'\nbase_url='{url}'\nsupports_streaming=false\nsupports_images=true\n"
    );
    let rt = runtime(dir.path(), &url, &sees);
    std::fs::write(ws.join("a.png"), png(1, 0)).unwrap();
    let cancel = CancellationToken::new();
    for (task, n) in [("report", 2), ("default", 0)] {
        let s = rt.create_session("chat", &ws).unwrap();
        let ui: Arc<dyn Ui> = Arc::new(Quiet);
        rt.attach(task, &s, "@a.png", &ui, &cancel).await;
        rt.run_turn_for(task, &s, "see", ui, &cancel).await.unwrap();
        // The attached one stands after the prompt, so the tool is asked for next.
        rt.run_turn_for(task, &s, "see", Arc::new(Quiet), &cancel).await.unwrap();
        let sent = seen.lock().unwrap().last().unwrap().clone();
        assert_eq!(pictures(&sent), n, "{task}: {sent}");
        assert_eq!(sent["messages"].to_string().contains("takes no images"), n == 0);
    }
}

#[tokio::test]
async fn images_that_the_model_does_not_get_take_no_room() {
    let (url, _) = serve(|_| json!({"content": "ok"})).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let window = "context_window=40000\nmax_output_tokens=2000\n";
    let rt = runtime(dir.path(), &url, &format!("supports_images=true\n{window}"));
    let s = rt.create_session("chat", &ws).unwrap();
    std::fs::write(ws.join("a.png"), png(8000, 0)).unwrap();
    for n in 0..5 {
        person(&rt, &s, &format!("{n} @a.png")).await;
    }
    let info = rt.sessions.get(&s.id).unwrap();
    assert_eq!(info.summary, "");
    let all: Vec<_> = rt.sessions.active(&s.id).unwrap().into_iter().map(|(_, m)| m).collect();
    assert!(context::tokens(&all, true) > 5 * 4784 && context::tokens(&all, false) < 1000);
    drop((s, rt));
    // The same conversation with a model that takes none and has less room.
    let rt = runtime(dir.path(), &url, "context_window=16000\nmax_output_tokens=2000\n");
    let s = rt.open(&info).unwrap();
    turn(&rt, &s, "go on").await;
    assert_eq!(rt.sessions.get(&s.id).unwrap().summary, "", "nothing had to be compacted");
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

    let go = |p: &str| rewind::conversation(&rt, &s, point(&rt, &s.id, p)).unwrap();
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
    let kept = rt.db.rows("SELECT seq FROM messages WHERE rewound IS NOT NULL", []).unwrap();
    assert_eq!(
        kept.iter()
            .filter(|row| rt.db.message(row["seq"].as_i64().unwrap()).unwrap().contains("a zebra it is"))
            .count(),
        1
    );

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
    let compact =
        async || context::compact(&rt, &s, "default", Some(""), &CancellationToken::new()).await.unwrap().unwrap();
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
    rewind::conversation(&rt, &s, point(&rt, &s.id, "b3")).unwrap();
    turn(&rt, &s, "b3").await;
    assert_eq!(sent()["messages"], before_b3["messages"]);
    // Before both: every message, with the instructions of that time.
    rewind::conversation(&rt, &s, point(&rt, &s.id, "a4")).unwrap();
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
    let e = rewind::conversation(&rt, &copy, old).unwrap_err().to_string();
    assert!(e.contains("choose a later prompt"), "{e}");
    turn(&rt, &copy, "e1").await;
    turn(&rt, &copy, "e2").await;
    let now = sent();
    rewind::conversation(&rt, &copy, point(&rt, &copy.id, "e2")).unwrap();
    turn(&rt, &copy, "e2").await;
    assert_eq!(sent()["messages"], now["messages"]);
}

type Open = (Arc<Runtime>, Arc<session::Session>);

#[tokio::test]
async fn a_title_from_what_was_taken_back_is_not_stored() {
    static WHILE: std::sync::OnceLock<Open> = std::sync::OnceLock::new();
    let (url, _) = serve(|b| {
        if !last(b)["content"].as_str().unwrap_or("").starts_with("USER: ") {
            return json!({"content": "ok"});
        }
        // The person goes back while the title is being written.
        if let Some((rt, s)) = WHILE.get() {
            rewind::conversation(rt, s, point(rt, &s.id, "secret")).unwrap();
        }
        json!({"content": "About the secret"})
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    turn(&rt, &s, "first").await;
    turn(&rt, &s, "secret").await;
    assert!(WHILE.set((rt.clone(), s.clone())).is_ok());
    assert!(!title::refresh(&rt, &s.id, &CancellationToken::new()).await.unwrap());
    assert_eq!(rt.sessions.get(&s.id).unwrap().title, "first");
}

#[tokio::test]
async fn going_back_with_pictures() {
    let (url, seen) = serve(|b| {
        let t = last(b)["content"].as_str().unwrap_or("");
        json!({"content": if t.starts_with("Compact this") { "THE SUMMARY" } else { "ok" }})
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "supports_images=true");
    let ws = dir.path().join("ws");
    let s = rt.create_session("chat", &ws).unwrap();
    for (n, f) in ["a.png", "b.png", "c.png"].iter().enumerate() {
        std::fs::write(ws.join(f), png(n as u32 + 1, 0)).unwrap();
    }
    let sent = || seen.lock().unwrap().last().unwrap().clone();
    let stored = |id: &str| rt.db.count("SELECT count(*) FROM images WHERE session_id=?1", [id]).unwrap();
    let go = |p: &str| rewind::conversation(&rt, &s, point(&rt, &s.id, p)).unwrap();
    person(&rt, &s, "one @a.png").await;
    let one = sent();
    person(&rt, &s, "two @b.png").await;

    // Over a prompt with a picture, and one that waits to be shown.
    let ui: Arc<dyn Ui> = Arc::new(Quiet);
    rt.attach("default", &s, "@c.png", &ui, &CancellationToken::new()).await;
    assert_eq!(s.live().images.len(), 1);
    go("two @b.png");
    turn(&rt, &s, "three").await;
    goes_on(&one, &sent(), "after going back over a picture");
    assert_eq!(pictures(&sent()), 1);

    // A branch has what its messages name, and no more.
    let copy = rt.sessions.branch(&s.id, None, true, false).unwrap();
    assert_eq!((stored(&s.id), stored(&copy.id)), (3, 1));
    let copy = rt.open(&copy).unwrap();
    turn(&rt, &copy, "in the branch").await;
    assert_eq!(pictures(&sent()), 1);

    // Over a compaction: the pictures are there again.
    person(&rt, &s, "four @b.png").await;
    for p in ["five", "six", "seven"] {
        turn(&rt, &s, p).await;
    }
    let seven = sent();
    let cancel = CancellationToken::new();
    context::compact(&rt, &s, "default", Some(""), &cancel).await.unwrap().unwrap();
    turn(&rt, &s, "eight").await;
    assert_eq!(pictures(&sent()), 0);
    go("seven");
    turn(&rt, &s, "seven").await;
    assert_eq!((pictures(&sent()), &sent()["messages"]), (2, &seven["messages"]));
    let copy = rt.sessions.branch(&s.id, None, true, false).unwrap();
    assert_eq!(stored(&copy.id), 2);
}

#[tokio::test]
async fn a_branch_of_what_was_shortened_without_a_summary_knows_its_limit() {
    let (url, _) = serve(|_| json!({"content": "ok"})).await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    for p in ["one", "two", "three"] {
        turn(&rt, &s, p).await;
    }
    let cut = point(&rt, &s.id, "two");
    rt.db.exec("UPDATE messages SET active=0 WHERE session_id=?1 AND seq<?2", (&s.id, cut)).unwrap();
    let copy = rt.sessions.branch(&s.id, None, true, false).unwrap();
    let copy = rt.open(&copy).unwrap();
    let e = rewind::conversation(&rt, &copy, point(&rt, &copy.id, "two")).unwrap_err().to_string();
    assert!(e.contains("choose a later prompt"), "{e}");
}

#[tokio::test]
async fn the_whole_request_counts_for_the_room() {
    let (url, _) = serve(|_| json!({"content": "ok"})).await;
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path(), &url, "");
    let used = async |prompt: &str| {
        let s = rt.create_session("chat", dir.path()).unwrap();
        let ui = Arc::new(Notes::default());
        rt.run_turn(&s, prompt, ui.clone(), &CancellationToken::new()).await.unwrap();
        let n = ui.1.lock().unwrap().clone();
        let u = context::usage(&rt, &rt.sessions.get(&s.id).unwrap(), Some(&s), "default").unwrap();
        (n, u)
    };
    assert_eq!(used("hello").await.0, [10], "as the service counted");
    let (n, u) = used("uncounted").await;
    // The answer came afterwards.
    let tools = u.parts.iter().find(|p| p.part == "tools").unwrap().tokens;
    assert!(n.len() == 1 && n[0] > tools + 100 && n[0].abs_diff(u.total) < 20, "{n:?} {u:?}");
    // Instructions and tools take their share of the room, so that the whole
    // request fits when the time comes.
    let room = (u.window - u.reserved) as f64;
    let share = (u.shorten_at as f64 - room * 0.75) / (tools as f64 * 0.25);
    assert!((1.0..2.0).contains(&share) && (u.shorten_at as f64) < room, "{u:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn what_hooks_add_stands_at_the_end() {
    let (url, seen) = serve(|b| {
        let said = b["messages"].as_array().unwrap().iter().rev().filter_map(|m| m["content"].as_str());
        match said.into_iter().find(|t| !t.starts_with("[System notice")) {
            Some("look") => call("list_directory", json!({})),
            _ => json!({"content": "ok"}),
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let hooks = json!({"hooks": {
        "SessionStart": [{"hooks": [{"type": "command", "command": "echo started $$"}]}],
        "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "date +%N"},
            {"type": "command", "async": true, "command": "echo beside $$"}]}],
        "PostToolUse": [{"hooks": [{"type": "command", "command": "echo formatted >&2; exit 2"}]}],
        "Stop": [{"hooks": [{"type": "command", "command": "grep -q '\"stop_hook_active\":false' && { echo more >&2; exit 2; }; exit 0"}]}],
        "PreCompact": [{"hooks": [{"type": "command", "command": "echo keep the ports"}]}]
    }});
    let mut c = Config::parse_toml(
        &format!("[model]\nprovider='p'\nname='m'\n[providers.p]\nkind='openai_compatible'\nbase_url='{url}'\nsupports_streaming=false\n"),
        &dir.path().join("c.toml"),
    )
    .unwrap();
    c.shared = healix_core::settings::parse(&hooks.to_string(), &dir.path().join("settings.json")).unwrap().shared;
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let db = Db::open(&paths.database()).unwrap();
    let rt = Runtime::new(c, paths, db).unwrap();
    let s = rt.create_session("chat", &ws).unwrap();
    for t in ["look", "one", "look", "two", "three"] {
        turn(&rt, &s, t).await;
    }
    context::compact(&rt, &s, "default", Some("names"), &CancellationToken::new()).await.unwrap().unwrap();
    let v = seen.lock().unwrap().clone();
    assert!(v.len() > 10, "with the rounds that a hook asked for");
    for w in v.windows(2) {
        goes_on(&w[0], &w[1], "with hooks");
    }
    let q = last(v.last().unwrap())["content"].as_str().unwrap().to_string();
    assert!(q.find("Compact this").unwrap() < q.find("keep the ports").unwrap(), "{q}");
    let all = v.last().unwrap().to_string();
    assert!(all.contains("started") && all.contains("formatted") && all.contains("beside"), "{all}");
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_and_instructions_are_told_together() {
    let (url, seen) = serve(|b| {
        let all = b["messages"].as_array().unwrap();
        let asked = all.iter().rposition(|m| m["role"] == "user" && m["content"].to_string().contains("open "));
        let done = asked.is_some_and(|n| all[n..].iter().any(|m| m["role"] == "tool"));
        match last(b)["content"].as_str().unwrap_or("") {
            t if t.contains("Compact this conversation") => json!({"content": "THE SUMMARY"}),
            _ if asked.is_some() && !done => call("read", json!({"path": "api/x.txt"})),
            _ => json!({"content": "ok"}),
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(ws.join("api")).unwrap();
    std::fs::write(ws.join("api/AGENTS.md"), "API RULE").unwrap();
    std::fs::write(ws.join("api/x.txt"), "x").unwrap();
    let print = "printf 'formatted\n# Instructions for files in api/\n' >&2; exit 2";
    let hooks = json!({"hooks": {
        "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "date +%N"}]}],
        "PostToolUse": [{"hooks": [{"type": "command", "command": print}]}]
    }});
    let mut c = Config::parse_toml(
        &format!("[model]\nprovider='p'\nname='m'\n[providers.p]\nkind='openai_compatible'\nbase_url='{url}'\nsupports_streaming=false\n"),
        &dir.path().join("c.toml"),
    )
    .unwrap();
    c.shared = healix_core::settings::parse(&hooks.to_string(), &dir.path().join("settings.json")).unwrap().shared;
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let db = Db::open(&paths.database()).unwrap();
    let rt = Runtime::new(c, paths, db).unwrap();
    let s = rt.create_session("chat", &ws).unwrap();
    for t in ["hello", "open it", "open it", "one"] {
        turn(&rt, &s, t).await;
    }
    let v = seen.lock().unwrap().clone();
    v.windows(2).for_each(|w| _ = goes_on(&w[0], &w[1], "hooks and instructions"));
    // The result, what the hook says about it, and then the rules.
    let all = v.last().unwrap()["messages"].to_string();
    let first = |w: &str| all.find(w).unwrap_or_else(|| panic!("{w}: {all}"));
    assert!(first("tool_call_id") < first("formatted") && first("formatted") < first("API RULE"), "{all}");
    assert_eq!((all.matches("API RULE").count(), all.matches("formatted").count()), (1, 2), "{all}");
    // What the hook printed does not count for the rules.
    context::compact(&rt, &s, "default", Some(""), &CancellationToken::new()).await.unwrap().unwrap();
    let from = seen.lock().unwrap().len();
    for t in ["two", "open it"] {
        turn(&rt, &s, t).await;
    }
    let v = seen.lock().unwrap()[from..].to_vec();
    v.windows(2).for_each(|w| _ = goes_on(&w[0], &w[1], "after compacting"));
    assert_eq!(v.last().unwrap()["messages"].to_string().matches("API RULE").count(), 1);
}

/// What the conversation of `v` says, without the instructions at its beginning.
/// A result, what a hook says about it, rules of the directory, and what a
/// person approved or withdrew meanwhile.
#[cfg(unix)]
#[tokio::test]
async fn everything_that_is_told_stands_at_the_end() {
    use healix_agent::grants::{self, Caller, New, Until};
    /// Withdraws a grant when it is used, and tells it as the daemon does.
    struct Withdraws(Arc<Runtime>, Arc<session::Session>);
    #[async_trait]
    impl Ui for Withdraws {
        fn event(&self, e: AgentEvent) {
            if let AgentEvent::Granted { grant, .. } = e {
                grants::withdraw(&self.0.db, &grant, "me").unwrap();
                self.1.live().inbox.push("the operator withdrew it".into());
            }
        }
        async fn approve(&self, _: &ApprovalRequest) -> Approval {
            Approval::Deny
        }
        async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
            None
        }
    }
    let (url, seen) = serve(|b| match last(b)["content"].as_str().unwrap_or("") {
        t if t.contains("approved in advance") => {
            let mut a = call("read", json!({"path": "api/x.txt"}));
            let b = call("exec", json!({"program": "unknown-tool"}));
            a["tool_calls"].as_array_mut().unwrap().push(b["tool_calls"][0].clone());
            a
        }
        _ => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(ws.join("api")).unwrap();
    std::fs::write(ws.join("api/AGENTS.md"), "API RULE").unwrap();
    std::fs::write(ws.join("api/x.txt"), "the text").unwrap();
    let say = |t: &str| json!([{"hooks": [{"type": "command", "command": format!("echo {t} >&2; exit 2")}]}]);
    let stop = "grep -q '\"stop_hook_active\":false' && { echo one more >&2; exit 2; }; exit 0";
    let hooks = json!({"hooks": {"PostToolUse": say("formatted"), "PostToolUseFailure": say("noticed"),
        "Stop": [{"hooks": [{"type": "command", "command": stop}]}]}});
    let mut c = Config::parse_toml(
        &format!("[model]\nprovider='p'\nname='m'\n[providers.p]\nkind='openai_compatible'\nbase_url='{url}'\nsupports_streaming=false\n"),
        &dir.path().join("c.toml"),
    )
    .unwrap();
    c.shared = healix_core::settings::parse(&hooks.to_string(), &dir.path().join("settings.json")).unwrap().shared;
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let db = Db::open(&paths.database()).unwrap();
    let rt = Runtime::new(c, paths, db).unwrap();
    let s = rt.create_session("chat", &ws).unwrap();
    turn(&rt, &s, "hello").await;
    let ctx = healix_agent::tool::ToolCtx {
        rt: rt.clone(),
        session: s.clone(),
        ui: Arc::new(Quiet),
        cancel: CancellationToken::new(),
        call_id: "c".into(),
    };
    let op = grants::look_at(&ctx, "exec", &json!({"program": "unknown-tool"})).await.unwrap();
    let c = Caller::of(&s);
    let (session, workspace) = (c.session.as_str(), c.workspace.as_str());
    let until = Until::Withdrawn;
    let n = New { session, workspace, reach: "session", covers: "exact", until, source: "list", by: "me" };
    let g = grants::add(&rt.db, &rt.host.hostname, &op, n).unwrap();
    s.live().inbox.push("the operator approved in advance: unknown-tool".into());
    let ui = Arc::new(Withdraws(rt.clone(), s.clone()));
    rt.run_turn(&s, "go", ui, &CancellationToken::new()).await.unwrap();
    turn(&rt, &s, "bye").await;
    let v = seen.lock().unwrap().clone();
    for w in v.windows(2) {
        assert_eq!(goes_on(&w[0], &w[1], "all of it"), 0, "no tool comes or goes");
    }
    let all = v.last().unwrap()["messages"].to_string();
    let order = ["approved in advance", "the text", "formatted", "noticed", "API RULE", "one more"];
    let at: Vec<_> = order.iter().map(|w| all.rfind(w).unwrap_or_else(|| panic!("{w}: {all}"))).collect();
    assert!(at.is_sorted(), "{at:?} {all}");
    assert!(all.find("withdrew it").unwrap() > at[3], "{all}");
    for w in ["the text", "formatted", "noticed", "API RULE", "withdrew it", "approved in advance"] {
        assert_eq!(all.matches(w).count(), 1, "{w}: {all}");
    }
    assert_eq!(grants::get(&rt.db, g["id"].as_str().unwrap()).unwrap()["uses"], 1);
}

fn said(v: &Value) -> String {
    v["messages"].as_array().unwrap()[1..].iter().map(Value::to_string).collect()
}

#[tokio::test]
async fn instructions_further_down_are_told_once_at_the_end() {
    let (url, seen) = serve(|b| {
        let t = last(b)["content"].as_str().unwrap_or("");
        match t.split_once(' ') {
            Some(("open", path)) => call("read", json!({"path": path})),
            Some(("new", path)) => call("write", json!({"path": path, "content": "x"})),
            _ if t.starts_with("Compact this conversation") => json!({"content": "THE SUMMARY"}),
            _ => json!({"content": "ok"}),
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let write = |p: &str, t: &str| {
        std::fs::create_dir_all(ws.join(p).parent().unwrap()).unwrap();
        std::fs::write(ws.join(p), t).unwrap();
    };
    for (p, t) in [
        (".git/HEAD", ""),
        ("AGENTS.md", "TOP RULE"),
        ("api/AGENTS.md", "API RULE @more.md"),
        ("api/more.md", "API MORE"),
        ("api/x.txt", "x"),
        ("api/v1/CLAUDE.md", "V1 RULE"),
        ("api/v1/x.txt", "x"),
        ("web/AGENTS.md", "WEB RULE"),
        ("plain/x.txt", "x"),
        (".claude/agents/reviewer.md", "---\nname: reviewer\ndescription: Looks at changes.\n---\nYou review."),
    ] {
        write(p, t);
    }
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &ws).unwrap();
    let sent = || seen.lock().unwrap().last().unwrap().clone();
    let count = |v: &Value, w: &str| v["messages"].to_string().matches(w).count();

    turn(&rt, &s, "hello").await;
    let first = sent()["messages"][0].to_string();
    assert!(first.contains("TOP RULE") && first.contains("- reviewer: Looks at changes."), "{first}");
    assert!(!first.contains("API RULE"));
    turn(&rt, &s, "open plain/x.txt").await;
    // Told right after the result, before the model goes on.
    turn(&rt, &s, "open api/v1/x.txt").await;
    let v = sent();
    assert!(last(&v).to_string().contains("V1 RULE"), "{}", said(&v));
    assert!(said(&v).find("API RULE").unwrap() < said(&v).find("V1 RULE").unwrap(), "the nearest is last");
    turn(&rt, &s, "open api/x.txt").await;
    turn(&rt, &s, "new web/new.txt").await;
    // A definition that comes later, and rules that change or go.
    write(".claude/agents/tester.md", "---\nname: tester\ndescription: Runs tests.\n---\nYou test.");
    write("api/AGENTS.md", "API OTHER");
    std::fs::remove_file(ws.join("web/AGENTS.md")).unwrap();
    turn(&rt, &s, "go on").await;
    turn(&rt, &s, "go on").await;
    let v = sent();
    for (w, n) in
        [("API RULE", 1), ("API MORE", 1), ("API OTHER", 1), ("V1 RULE", 1), ("WEB RULE", 1), ("Runs tests.", 1)]
    {
        assert_eq!(count(&v, w), n, "{w}: {}", v["messages"]);
    }
    assert!(said(&v).contains("no longer applies") && said(&v).contains("in web/"), "{}", said(&v));

    // After a restart, and in a copy.
    let copy = rt.sessions.branch(&s.id, None, true, false).unwrap();
    let id = s.id.clone();
    drop((s, rt));
    let rt = runtime(dir.path(), &url, "");
    let s = rt.open(&rt.sessions.get(&id).unwrap()).unwrap();
    turn(&rt, &s, "open api/v1/x.txt").await;
    let chat = seen.lock().unwrap().clone();
    for w in chat.windows(2) {
        assert_eq!(goes_on(&w[0], &w[1], "conversation"), 0);
    }
    let copy = rt.open(&copy).unwrap();
    turn(&rt, &copy, "open api/x.txt").await;
    goes_on(&chat[chat.len() - 3], &sent(), "copy");
    assert_eq!(count(&sent(), "API OTHER"), 1);

    // Compacted: what was told is not in the conversation any more, but known.
    for n in 0..6 {
        turn(&rt, &s, &format!("go on {n}")).await;
    }
    let cancel = CancellationToken::new();
    context::compact(&rt, &s, "default", Some(""), &cancel).await.unwrap().unwrap();
    // The program ends right after it.
    drop((s, copy, rt));
    let rt = runtime(dir.path(), &url, "");
    let s = rt.open(&rt.sessions.get(&id).unwrap()).unwrap();
    let from = seen.lock().unwrap().len();
    turn(&rt, &s, "open api/x.txt").await;
    turn(&rt, &s, "open api/v1/x.txt").await;
    let v = sent();
    let first = v["messages"][0].to_string();
    assert!(first.contains("API OTHER") && first.contains("V1 RULE") && first.contains("Runs tests."), "{first}");
    assert_eq!((count(&v, "API OTHER"), count(&v, "V1 RULE"), count(&v, "WEB RULE")), (1, 1, 0), "not told again");
    let chat = seen.lock().unwrap()[from..].to_vec();
    chat.windows(2).for_each(|w| _ = goes_on(&w[0], &w[1], "after compacting"));
    // What changes now is still told.
    write("api/v1/CLAUDE.md", "V1 CHANGED");
    turn(&rt, &s, "go on").await;
    goes_on(&v, &sent(), "a change after compacting");
    assert!(said(&sent()).contains("V1 CHANGED"));
}

#[tokio::test]
async fn compacting_does_not_repeat_the_instructions_that_it_keeps() {
    let (url, seen) = serve(|b| {
        let t = last(b)["content"].as_str().unwrap_or("");
        match t.split_once(' ') {
            Some(("open", path)) => call("read", json!({"path": path})),
            _ if t.starts_with("Compact this conversation") => json!({"content": "THE SUMMARY"}),
            _ => json!({"content": "ok"}),
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(ws.join("api")).unwrap();
    std::fs::write(ws.join("api/AGENTS.md"), "API RULE").unwrap();
    std::fs::write(ws.join("api/x.txt"), "x").unwrap();
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &ws).unwrap();
    for n in 0..5 {
        turn(&rt, &s, &format!("say {n}")).await;
    }
    turn(&rt, &s, "open api/x.txt").await;
    context::compact(&rt, &s, "default", Some(""), &CancellationToken::new()).await.unwrap().unwrap();
    for _ in 0..2 {
        turn(&rt, &s, "open ./api/x.txt").await;
        let v = seen.lock().unwrap().last().unwrap().clone();
        assert!(v["messages"].to_string().contains("THE SUMMARY"));
        assert_eq!(v["messages"].to_string().matches("API RULE").count(), 1, "{}", v["messages"]);
    }
    // Before the place where it was told, it is not known, and told again.
    rewind::conversation(&rt, &s, point(&rt, &s.id, "open api/x.txt")).unwrap();
    turn(&rt, &s, "say it").await;
    let all = || seen.lock().unwrap().last().unwrap()["messages"].to_string();
    assert_eq!(all().matches("API RULE").count(), 0, "{}", all());
    turn(&rt, &s, "open api/x.txt").await;
    assert_eq!(all().matches("API RULE").count(), 1, "{}", all());
}

#[tokio::test]
async fn directories_without_room_are_told_once_and_a_dead_disk_holds_up_nothing() {
    let (url, seen) = serve(|b| match last(b)["content"].as_str().unwrap_or("").split_once(' ') {
        Some(("open", path)) => call("read", json!({"path": path})),
        _ => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    for n in 0..7 {
        std::fs::create_dir_all(ws.join(format!("d{n}"))).unwrap();
        std::fs::write(ws.join(format!("d{n}/AGENTS.md")), format!("RULE {n}. {}", "long ".repeat(3000))).unwrap();
        std::fs::write(ws.join(format!("d{n}/x.txt")), "x").unwrap();
    }
    std::fs::write(ws.join("AGENTS.md"), "TOP RULE").unwrap();
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &ws).unwrap();
    // Two calls hang on this disk, so that nobody asks it again until they end.
    let disk = Dead::new(&s.workspace, &KINDS).await;
    turn(&rt, &s, "hello").await;
    let all = || seen.lock().unwrap().last().unwrap()["messages"].to_string();
    assert!(!all().contains("TOP RULE"));
    disk.answers().await;
    turn(&rt, &s, "go on").await;
    for n in 0..7 {
        turn(&rt, &s, &format!("open d{n}/x.txt")).await;
    }
    turn(&rt, &s, "open d6/x.txt").await;
    assert_eq!(all().matches("TOP RULE").count(), 1, "told when it answers again");
    let told: Vec<usize> = (0..7).filter(|n| all().contains(&format!("RULE {n}. "))).collect();
    assert_eq!(told, [0, 1, 2, 3], "what came first stays: {told:?}");
    assert_eq!(all().matches("there is no room left").count(), 3, "once for each of the others");
    let files = instructions::overview(&rt, &s.id, &ws).unwrap();
    let left: Vec<&str> = files.iter().filter(|f| f.why == "limit").map(|f| f.path.as_str()).collect();
    assert_eq!(left, ["d4/AGENTS.md", "d5/AGENTS.md", "d6/AGENTS.md"], "{files:?}");
    let v = seen.lock().unwrap().clone();
    v.windows(2).for_each(|w| _ = goes_on(&w[0], &w[1], "directories"));
}

/// The notices of a turn.
async fn heard(rt: &Arc<Runtime>, s: &Arc<session::Session>, input: &str) -> Vec<String> {
    let ui = Arc::new(Notes::default());
    rt.run_turn(s, input, ui.clone(), &CancellationToken::new()).await.unwrap();
    ui.2.lock().unwrap().clone()
}

/// What is read of a project.
const KINDS: [&str; 4] = ["instructions", "skills", "agents", "below"];

/// A disk on which so many calls hang that nobody asks it again until they end.
struct Dead(Arc<std::sync::atomic::AtomicBool>, std::path::PathBuf, Vec<&'static str>);
impl Dead {
    async fn new(dir: &Path, kinds: &[&'static str]) -> Self {
        let open = Arc::new(std::sync::atomic::AtomicBool::new(false));
        for kind in kinds.iter().chain(kinds) {
            let open = open.clone();
            let wait = move || {
                while !open.load(SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            };
            assert!(aside::aside(std::time::Duration::from_millis(1), kind, dir, wait).await.is_none());
        }
        Self(open, dir.into(), kinds.into())
    }
    async fn answers(self) {
        self.0.store(true, SeqCst);
        for kind in &self.2 {
            while aside::aside(aside::LIMIT, kind, &self.1, || ()).await.is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
    }
}

#[tokio::test]
async fn instructions_of_a_directory_are_told_when_the_disk_answers_again() {
    let (url, seen) = serve(|b| {
        let t = last(b)["content"].as_str().unwrap_or("");
        match t.split_once(' ') {
            Some(("open", path)) => call("read", json!({"path": path})),
            _ if t.starts_with("Compact this conversation") => json!({"content": "THE SUMMARY"}),
            _ => json!({"content": "ok"}),
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    for d in ["api", "web"] {
        std::fs::create_dir_all(ws.join(d)).unwrap();
        std::fs::write(ws.join(d).join("AGENTS.md"), format!("{d} RULE")).unwrap();
        std::fs::write(ws.join(d).join("x.txt"), "x").unwrap();
    }
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &ws).unwrap();
    let id = s.id.clone();
    let all = || seen.lock().unwrap().last().unwrap()["messages"].to_string();
    turn(&rt, &s, "hello").await;
    let disk = Dead::new(&s.workspace, &["below"]).await;
    turn(&rt, &s, "open api/x.txt").await;
    turn(&rt, &s, "open web/x.txt").await;
    turn(&rt, &s, "something else").await;
    assert!(!all().contains("RULE"));
    assert_eq!(all().matches("# Directories that do not answer").count(), 1, "{}", all());
    let v = seen.lock().unwrap().clone();
    v.windows(2).for_each(|w| _ = goes_on(&w[0], &w[1], "while it is gone"));
    // Neither compacting nor a restart forgets which files were used.
    context::compact(&rt, &s, "default", Some(""), &CancellationToken::new()).await.unwrap().unwrap();
    drop((s, rt));
    let rt = runtime(dir.path(), &url, "");
    let s = rt.open(&rt.sessions.get(&id).unwrap()).unwrap();
    let from = seen.lock().unwrap().len();
    turn(&rt, &s, "still there").await;
    assert!(!all().contains("RULE"));
    disk.answers().await;
    for _ in 0..2 {
        turn(&rt, &s, "go on").await;
        assert_eq!((all().matches("api RULE").count(), all().matches("web RULE").count()), (1, 1), "{}", all());
    }
    assert!(all().contains("no longer applies:\\n# Directories that do not answer"), "{}", all());
    let v = seen.lock().unwrap()[from..].to_vec();
    v.windows(2).for_each(|w| _ = goes_on(&w[0], &w[1], "when it answers"));
}

#[tokio::test]
async fn a_project_that_does_not_answer_takes_nothing_else_along() {
    let (url, seen) = serve(|b| {
        let t = last(b)["content"].as_str().unwrap_or("");
        json!({"content": if t.starts_with("Compact this conversation") { "THE SUMMARY" } else { "ok" }})
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let write = |p: &str, t: &str| {
        let p = dir.path().join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    };
    let named = |n: &str| format!("---\nname: {n}\ndescription: about {n}\n---\nDo it.\n");
    let rt = runtime(dir.path(), &url, "");
    let own = rt.paths.config_dir.clone();
    std::fs::create_dir_all(own.join("agents")).unwrap();
    std::fs::write(own.join("AGENTS.md"), "MY RULE").unwrap();
    std::fs::write(own.join("agents/a.md"), named("my-agent")).unwrap();
    std::fs::create_dir_all(rt.paths.user_skills()).unwrap();
    std::fs::write(rt.paths.user_skills().join("s.md"), named("my-skill")).unwrap();
    write("ws/AGENTS.md", "TOP RULE");
    write("ws/.claude/agents/a.md", &named("their-agent"));
    write("ws/.claude/skills/s.md", &named("their-skill"));
    let mine = ["MY RULE", "my-agent", "my-skill"];
    let theirs = ["TOP RULE", "their-agent", "their-skill"];
    let all = || seen.lock().unwrap().last().unwrap()["messages"].to_string();
    let first = || seen.lock().unwrap().last().unwrap()["messages"][0].to_string();
    let has = |t: &str, what: &[&str]| what.iter().all(|w| t.contains(w));
    let silent = || all().matches("# Files that do not answer").count();

    // From the beginning.
    let s = rt.create_session("chat", &ws).unwrap();
    let disk = Dead::new(&s.workspace, &KINDS).await;
    let mut said = heard(&rt, &s, "hello").await;
    said.extend(heard(&rt, &s, "again").await);
    assert!(has(&first(), &mine) && !theirs.iter().any(|t| all().contains(t)), "{}", all());
    assert_eq!(silent(), 1, "{}", all());
    assert_eq!(said.iter().filter(|n| n.contains("did not answer")).count(), 1, "{said:?}");
    disk.answers().await;
    turn(&rt, &s, "go on").await;
    assert!(has(&all(), &theirs) && all().contains("no longer applies:\\n# Files that do not answer"), "{}", all());

    // Again, and one kind only.
    let disk = Dead::new(&s.workspace, &["skills"]).await;
    write("ws/AGENTS.md", "TOP CHANGED");
    let said = heard(&rt, &s, "go on").await;
    assert_eq!((silent(), said.len()), (3, 1), "a second time is told too: {said:?} {}", all());
    assert!(all().contains("TOP CHANGED"), "the others are still read");
    let v = seen.lock().unwrap().clone();
    v.windows(2).for_each(|w| _ = goes_on(&w[0], &w[1], "while it is gone"));

    // A new beginning has what was known, also after two in a row and a restart.
    let more = Dead::new(&s.workspace, &["instructions", "agents", "below"]).await;
    let person_too = Dead::new(&s.workspace, &["own instructions", "own skills", "own agents"]).await;
    let id = s.id.clone();
    for n in 0..5 {
        turn(&rt, &s, &format!("say {n}")).await;
    }
    for _ in 0..2 {
        context::compact(&rt, &s, "default", Some(""), &CancellationToken::new()).await.unwrap();
    }
    drop((s, rt));
    let rt = runtime(dir.path(), &url, "");
    let s = rt.open(&rt.sessions.get(&id).unwrap()).unwrap();
    let said = heard(&rt, &s, "go on").await;
    assert!(said.is_empty(), "it was said: {said:?}");
    let now = ["TOP CHANGED", "their-agent", "their-skill"];
    assert!(all().contains("THE SUMMARY") && has(&first(), &mine) && has(&first(), &now), "{}", first());
    for d in [disk, more, person_too] {
        d.answers().await;
    }
}

#[tokio::test]
async fn calls_that_touch_no_file_say_nothing_about_a_disk() {
    let (url, seen) = serve(|b| match last(b)["content"].as_str().unwrap_or("").split_once(' ') {
        Some(("open", path)) => call("read", json!({"path": path})),
        Some(("look", for_what)) => call("glob", json!({"pattern": for_what})),
        _ => json!({"content": "ok"}),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(ws.join("api")).unwrap();
    std::fs::write(ws.join("api/AGENTS.md"), "API RULE").unwrap();
    std::fs::write(ws.join("api/x.txt"), "x").unwrap();
    let rt = runtime(dir.path(), &url, "");
    let s = rt.create_session("chat", &ws).unwrap();
    let all = || seen.lock().unwrap().last().unwrap()["messages"].to_string();
    let count = || all().matches("# Directories that do not answer").count();
    turn(&rt, &s, "hello").await;
    let disk = Dead::new(&s.workspace, &["below"]).await;
    let mut said = vec![];
    for _ in 0..4 {
        said.extend(heard(&rt, &s, "look *.txt").await);
    }
    assert_eq!((count(), said.len()), (0, 0), "nothing was missing: {said:?} {}", all());
    turn(&rt, &s, "open api/x.txt").await;
    for _ in 0..4 {
        said.extend(heard(&rt, &s, "look *.txt").await);
    }
    assert_eq!((count(), said.len()), (1, 0), "it goes on: {said:?} {}", all());
    disk.answers().await;
    turn(&rt, &s, "look *.txt").await;
    turn(&rt, &s, "look *.txt").await;
    assert_eq!((count(), all().matches("API RULE").count()), (2, 1), "it is over, once: {}", all());
}

/// Every look at the rules of a project waits for a disk that is gone.
#[tokio::test]
async fn a_dead_project_keeps_neither_the_person_nor_other_projects_waiting() {
    let (url, seen) = serve(|_| json!({"content": "ok"})).await;
    let dir = tempfile::tempdir().unwrap();
    let write = |p: &str, t: &str| {
        let p = dir.path().join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    };
    let agent = |n: &str| format!("---\nname: {n}\ndescription: about {n}\n---\nDo it.\n");
    let rt = runtime(dir.path(), &url, "");
    let own = rt.paths.config_dir.clone();
    std::fs::create_dir_all(own.join("agents")).unwrap();
    let notes = dir.path().join("notes.md");
    std::fs::write(own.join("AGENTS.md"), format!("MY RULE @{}", notes.display())).unwrap();
    std::fs::write(own.join("agents/a.md"), agent("my-agent")).unwrap();
    write("notes.md", "MY NOTES");
    for ws in ["dead", "well"] {
        write(&format!("{ws}/AGENTS.md"), &format!("{ws} RULE"));
        write(&format!("{ws}/.claude/agents/a.md"), &agent(&format!("{ws}-agent")));
    }
    let first = || seen.lock().unwrap().last().unwrap()["messages"][0].to_string();
    let mine = ["MY RULE", "MY NOTES", "my-agent"];
    let (dead, well) = (dir.path().join("dead"), dir.path().join("well"));
    static BACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let gone = |ws: &Path| {
        while ws.ends_with("dead") && !BACK.load(SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    assert!(rt.policy.looking.set(gone).is_ok());
    for n in 0..4 {
        let s = rt.create_session("chat", &dead).unwrap();
        turn(&rt, &s, "hello").await;
        assert!(
            mine.iter().all(|m| first().contains(m))
                && !["dead RULE", "dead-agent"].iter().any(|t| first().contains(t)),
            "{n}: {}",
            first()
        );
        assert!(first().contains("# Files that do not answer"), "{n}: {}", first());
        let s = rt.create_session("chat", &well).unwrap();
        turn(&rt, &s, "hello").await;
        assert!(["well RULE", "well-agent"].iter().chain(&mine).all(|m| first().contains(m)), "{n}: {}", first());
        assert!(!first().contains("# Files that do not answer"), "{n}: {}", first());
    }
    // Let the calls end that still wait.
    BACK.store(true, SeqCst);
}
