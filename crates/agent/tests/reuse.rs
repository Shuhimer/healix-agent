//! How much of its work a service can reuse over a long piece of work.
use async_trait::async_trait;
use healix_agent::*;
use healix_core::config::SessionPreset;
use healix_core::{Config, Paths};
use healix_storage::Db;
use serde_json::{Value, json};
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
/// What the service is like and what it is asked for.
#[derive(Clone, Copy, Debug)]
struct Case {
    /// The window in the settings, and the real one.
    said: usize,
    real: usize,
    output: usize,
    /// Tokens of an answer that the session allows, 0 for no such limit.
    preset: u32,
    instructions: usize,
    /// Directories that the files are in, each with its own instructions.
    dirs: usize,
    /// Bytes for a token.
    per: usize,
    /// Files that the model reads in one answer, and their lines.
    files: usize,
    lines: usize,
    /// It counts the room for the answer too, and names its window when it refuses.
    exact: bool,
    /// It would rather go on than write a summary.
    eager: bool,
    /// Its summaries are cut off unless it is told to be short.
    wordy: bool,
    /// A request that something on the way refuses.
    blocked: usize,
    // What has to come out.
    share: f64,
    apart: usize,
}
const CASE: Case = Case {
    said: 32_000,
    real: 0,
    output: 4096,
    preset: 0,
    instructions: 0,
    dirs: 0,
    per: 4,
    files: 1,
    lines: 200,
    exact: false,
    eager: false,
    wordy: false,
    blocked: 0,
    share: 0.8,
    apart: 7,
};

struct Request {
    text: String,
    summary: bool,
    refused: bool,
    /// Whether results of tools are the latest.
    results: bool,
}
type Log = Arc<Mutex<Vec<Request>>>;

fn place(c: Case, i: usize) -> String {
    if c.dirs == 0 { format!("f{i}.txt") } else { format!("d{}/f{i}.txt", i % c.dirs) }
}

async fn serve(c: Case) -> (String, Log) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    let log = Log::default();
    let seen = log.clone();
    tokio::spawn(async move {
        let mut n = 0;
        while let Ok((mut s, _)) = l.accept().await {
            let (mut buf, mut chunk) = (vec![], vec![0; 65536]);
            let body: Value = loop {
                let k = s.read(&mut chunk).await.unwrap_or(0);
                buf.extend_from_slice(&chunk[..k]);
                let end = buf.windows(4).position(|w| w == b"\r\n\r\n");
                if let Some(v) = end.and_then(|at| serde_json::from_slice(&buf[at + 4..]).ok()) {
                    break v;
                }
                if k == 0 {
                    return;
                }
            };
            n += 1;
            let all = body["messages"].as_array().unwrap();
            let last = all.last().unwrap()["content"].to_string();
            let again = last.contains("Do not go on with the work now") || last.contains("That was too long");
            let extract = all[0]["content"].as_str().unwrap_or("").starts_with("You compact");
            let summary = again || extract || last.contains("Compact this conversation");
            let text = all.iter().fold(body["tools"].to_string(), |t, m| t + &m.to_string());
            let tokens = text.len() / c.per;
            let answer = if c.exact { body["max_tokens"].as_u64().unwrap() as usize } else { 0 };
            let real = if c.real > 0 { c.real } else { c.said };
            let refused = tokens + answer > real || n == c.blocked;
            let calls: Vec<Value> = (0..c.files)
                .map(|i| {
                    let path = json!({"path": place(c, (n * c.files + i) % 40)}).to_string();
                    json!({"id": format!("c{n}_{i}"), "type": "function", "function": {"name": "read", "arguments": path}})
                })
                .collect();
            let message = if summary && (again || !c.eager) {
                json!({"content": "What was found so far. ".repeat(100)})
            } else {
                json!({"content": "Next file.", "tool_calls": calls})
            };
            // At the last step a request to report follows them.
            let results = all[all.len() - 2..].iter().any(|m| m["role"] == "tool");
            seen.lock().unwrap().push(Request { text, summary, refused, results });
            let (status, out) = if n == c.blocked {
                ("413 Payload Too Large", json!({"error": "too large"}))
            } else if refused {
                let m = if c.exact { format!("is {real} tokens") } else { "is exceeded".into() };
                ("400 Bad Request", json!({"error": {"message": format!("This model's maximum context length {m}")}}))
            } else {
                let stop = if summary && c.wordy && !again { "length" } else { "stop" };
                (
                    "200 OK",
                    json!({"choices": [{"message": message, "finish_reason": stop}], "usage": {"prompt_tokens": tokens, "completion_tokens": 20}}),
                )
            };
            let out = out.to_string();
            let head = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\nconnection: close");
            let _ = s.write_all(format!("{head}\r\ncontent-length: {}\r\n\r\n{out}", out.len()).as_bytes()).await;
        }
    });
    (url, log)
}

struct Seen {
    refused: usize,
    summaries: usize,
    /// Summaries that made the service read an extract.
    anew: usize,
    /// Results that were made shorter and are still there.
    short: usize,
}

async fn work(c: Case) -> Seen {
    let (url, log) = serve(c).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    for d in 0..c.dirs {
        std::fs::create_dir_all(ws.join(format!("d{d}"))).unwrap();
        let text = format!("Rule of place {d}. {}", "Follow it here. ".repeat(60));
        std::fs::write(ws.join(format!("d{d}/AGENTS.md")), text).unwrap();
    }
    for i in 0..40 {
        let text = format!("line {i} of [Full output, things\n").repeat(c.lines);
        std::fs::write(ws.join(place(c, i)), text).unwrap();
    }
    std::fs::write(ws.join("AGENTS.md"), "Follow the rule. ".repeat(c.instructions / 17)).unwrap();
    let text = format!(
        "[model]\nprovider='p'\nname='m'\n[providers.p]\nkind='openai_compatible'\nbase_url='{url}'\n\
         supports_streaming=false\ncontext_window={}\nmax_output_tokens={}\n\
         [agent]\nmax_steps=60\nmax_identical_calls=1000\nmax_turn_tokens=1000000000\n",
        c.said, c.output
    );
    let config = Config::parse_toml(&text, &dir.path().join("c.toml")).unwrap();
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let db = Db::open(&paths.database()).unwrap();
    let rt = Runtime::new(config, paths, db).unwrap();
    let mut s = rt.create_session("chat", &ws).unwrap();
    if c.preset > 0 {
        let limits = SessionPreset { max_output_tokens: Some(c.preset), ..Default::default() };
        rt.sessions.update_settings(&s.id, &limits).unwrap();
        s = rt.open(&rt.sessions.get(&s.id).unwrap()).unwrap();
    }
    let out = rt.run_turn(&s, "read all files", Arc::new(Quiet), &CancellationToken::new()).await.unwrap();
    assert_eq!(out.steps, 61, "it has to get to the end: {c:?}");
    let log = log.lock().unwrap();
    let mut seen = Seen { refused: 0, summaries: 0, anew: 0, short: 0 };
    let (mut sent, mut known, mut since, mut apart, mut gone) = (0, 0, 0, usize::MAX, 0);
    for (i, r) in log.iter().enumerate() {
        if r.refused {
            seen.refused += 1;
            continue;
        }
        // A service with enough memory has the latest requests.
        let t = &r.text;
        for d in 0..c.dirs {
            let n = t.matches(&format!("Rule of place {d}. ")).count();
            // Once a file of it was read, and then in every request.
            let read = log[..i].iter().any(|o| !o.refused && o.text.contains(&format!("d{d}/f")));
            assert!(n <= 1 && (n == 1 || !read || r.summary), "{d} is there {n} times in request {i}: {c:?}");
        }
        let common = |o: &Request| o.text.bytes().zip(t.bytes()).take_while(|(a, b)| a == b).count();
        let best = log[..i].iter().rev().take(8).map(common).max().unwrap_or(0);
        (sent, known, since) = (sent + t.len(), known + best, since + 1);
        if r.summary {
            if seen.summaries > 0 && since > 1 {
                apart = apart.min(since);
            }
            seen.summaries += usize::from(since > 1);
            seen.anew += usize::from(best * 2 < t.len());
            since = 0;
        } else if i > 0 && log[i - 1].summary && !r.results {
            gone += 1;
        }
    }
    let history = rt.sessions.history(&s.id).unwrap();
    for (seq, m) in rt.sessions.active(&s.id).unwrap() {
        let whole = history.iter().find(|h| h.0 == seq).unwrap().1.text();
        if m.text().len() < whole.len() {
            // The model finds the rest, and so does a person.
            let file = m.text().rsplit_once(" bytes: ").unwrap().1.split_once(". Use read").unwrap().0;
            assert_eq!(std::fs::read_to_string(file).unwrap(), whole);
            seen.short += 1;
        }
    }
    let share = known as f64 / sent as f64;
    let what = format!(
        "{c:?}: {:.1}% known, {} summaries at least {apart} apart, {} anew, {} refused, results gone {gone} times",
        share * 100.0,
        seen.summaries,
        seen.anew,
        seen.refused
    );
    println!("{what}");
    assert!(share > c.share && apart >= c.apart, "{what}");
    assert_eq!(gone, 0, "the model has not seen them yet: {what}");
    let sum = rt.sessions.get(&s.id).unwrap().summary;
    assert_eq!(sum.contains("What was found so far."), seen.summaries > 0, "{what}: {sum}");
    assert!(!sum.contains("Next file."), "{sum}");
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_can_reuse_most_of_long_work() {
    let cases = [
        Case { said: 128_000, share: 0.94, apart: 20, ..CASE },
        Case { said: 128_000, instructions: 16_000, per: 3, share: 0.93, apart: 15, ..CASE },
        // Six large results at once.
        Case { said: 128_000, files: 6, lines: 1000, share: 0.5, apart: 3, ..CASE },
        CASE,
        Case { dirs: 8, share: 0.75, apart: 4, ..CASE },
        Case { said: 128_000, dirs: 8, share: 0.93, apart: 15, ..CASE },
        Case { instructions: 16_000, per: 3, apart: 4, ..CASE },
        Case { per: 6, apart: 9, ..CASE },
        Case { files: 6, lines: 1000, share: 0.5, apart: 2, ..CASE },
        Case { eager: true, ..CASE },
        Case { wordy: true, ..CASE },
        // A session with shorter answers than the model could give.
        Case { said: 16_000, output: 8192, preset: 2000, exact: true, share: 0.7, apart: 3, ..CASE },
        Case { output: 16_000, preset: 2000, exact: true, ..CASE },
        Case { said: 16_000, share: 0.7, apart: 3, ..CASE },
    ];
    for job in cases.map(|c| (c, tokio::spawn(work(c)))) {
        let s = job.1.await.unwrap();
        assert_eq!((s.refused, s.anew), (0, 0), "{:?}", job.0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_no_reason_to_begin_anew_or_to_shorten_ever_after() {
    // Named once, the window is known.
    let named = work(Case { said: 128_000, real: 32_768, exact: true, apart: 6, ..CASE }).await;
    assert!(named.refused == 1 && named.anew == 0 && named.summaries > 3, "{} {}", named.refused, named.anew);
    let large = Case { said: 128_000, real: 64_000, output: 32_000, exact: true, apart: 6, ..CASE };
    let large = work(large).await;
    assert!(large.refused == 1 && large.anew == 0, "{} {}", large.refused, large.anew);
    // Not named, it is found again each time, which costs little.
    let silent = work(Case { said: 128_000, real: 32_000, apart: 6, ..CASE }).await;
    assert!(silent.anew == 0 && silent.refused <= 3 * silent.summaries, "{} {}", silent.refused, silent.anew);
    // Nothing is left but the latest results, or they are many.
    let six = Case { said: 128_000, real: 32_768, files: 6, lines: 1000, share: 0.3, apart: 1, ..CASE };
    let many = [
        Case { exact: true, ..six },
        Case { exact: true, files: 4, output: 8192, ..six },
        Case { exact: true, said: 64_000, real: 16_384, ..six },
        Case { exact: true, output: 32_000, files: 1, lines: 200, ..six },
        six,
        Case { said: 16_000, real: 0, files: 20, ..six },
    ];
    let mut short = 0;
    for job in many.map(|c| tokio::spawn(work(c))) {
        short += job.await.unwrap().short;
    }
    assert!(short > 0);
    // Something else refused once.
    let once = work(Case { said: 128_000, blocked: 5, share: 0.93, apart: 20, ..CASE }).await;
    assert!(once.refused == 1 && once.summaries <= 3, "{} {}", once.refused, once.summaries);
}
