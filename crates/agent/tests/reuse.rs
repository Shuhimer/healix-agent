//! How much of its work a service can reuse over a long piece of work.
use async_trait::async_trait;
use healix_agent::*;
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
/// (text of the request, whether it asks for a summary)
type Log = Arc<Mutex<Vec<(String, bool)>>>;

fn text(b: &Value) -> String {
    let mut o = b["tools"].to_string();
    for m in b["messages"].as_array().unwrap() {
        o += &m.to_string();
    }
    o
}
async fn serve(per: usize, real: usize) -> (String, Log) {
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
            let last = body["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
            let again = last.contains("Do not go on with the work now");
            let first = body["messages"][0]["content"].as_str().unwrap_or("").to_string();
            let sum = again || last.contains("Compact this conversation") || first.starts_with("You compact");
            n += 1;
            let t = text(&body);
            let tokens = t.len() / per;
            let over = tokens > real;
            // Some models would rather go on.
            let message = if sum && (again || real != 40_000) {
                json!({"content": "What was found so far. ".repeat(200)})
            } else {
                json!({"content": "Next file.", "tool_calls": [{"id": format!("c{n}"), "type": "function", "function": {"name": "read", "arguments": json!({"path": format!("f{}.txt", n % 40)}).to_string()}}]})
            };
            seen.lock().unwrap().push((if over { format!("OVER{t}") } else { t }, sum));
            let (st, out) = if over {
                (
                    "400 Bad Request",
                    json!({"error": {"message": "This model's maximum context length is exceeded", "code": "context_length_exceeded"}}),
                )
            } else {
                (
                    "200 OK",
                    json!({"choices": [{"message": message, "finish_reason": "stop"}], "usage": {"prompt_tokens": tokens, "completion_tokens": 20}}),
                )
            };
            let out = out.to_string();
            let _ = s.write_all(format!("HTTP/1.1 {st}\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{out}", out.len()).as_bytes()).await;
        }
    });
    (url, log)
}

struct Seen {
    /// Share of all requests that had been read before.
    share: f64,
    /// Steps between two summaries.
    apart: usize,
    summaries: usize,
    refused: usize,
    /// Summaries that made the service read an extract.
    anew: usize,
}

/// `said`: the window in the settings, `real`: that of the service, `per`:
/// bytes that it takes for a token.
async fn work(said: usize, real: usize, instructions: usize, per: usize) -> Seen {
    let (url, log) = serve(per, real).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    for i in 0..40 {
        std::fs::write(ws.join(format!("f{i}.txt")), format!("line {i} of a file with something\n").repeat(200))
            .unwrap();
    }
    std::fs::write(ws.join("AGENTS.md"), "Follow the rule. ".repeat(instructions / 17)).unwrap();
    let text = format!(
        "[model]\nprovider='p'\nname='m'\n[providers.p]\nkind='openai_compatible'\nbase_url='{url}'\n\
         supports_streaming=false\ncontext_window={said}\nmax_output_tokens=4096\n\
         [agent]\nmax_steps=60\nmax_identical_calls=1000\nmax_turn_tokens=1000000000\n"
    );
    let c = Config::parse_toml(&text, &dir.path().join("c.toml")).unwrap();
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let db = Db::open(&paths.database()).unwrap();
    let rt = Runtime::new(c, paths, db).unwrap();
    let s = rt.create_session("chat", &ws).unwrap();
    let out = rt.run_turn(&s, "read all files", Arc::new(Quiet), &CancellationToken::new()).await.unwrap();
    assert_eq!(out.steps, 61, "it has to get to the end");
    let log = log.lock().unwrap();
    let mut seen = Seen { share: 0.0, apart: usize::MAX, summaries: 0, refused: 0, anew: 0 };
    let (mut sent, mut known, mut since) = (0, 0, 0);
    for (i, (t, sum)) in log.iter().enumerate() {
        if t.starts_with("OVER") {
            seen.refused += 1;
            continue;
        }
        // A service with enough memory has the latest requests.
        let common = |o: &str| o.bytes().zip(t.bytes()).take_while(|(a, b)| a == b).count();
        let best = log[..i].iter().rev().take(8).map(|o| common(&o.0)).max().unwrap_or(0);
        (sent, known, since) = (sent + t.len(), known + best, since + 1);
        if *sum {
            if seen.summaries > 0 && since > 1 {
                seen.apart = seen.apart.min(since);
            }
            seen.summaries += 1;
            seen.anew += usize::from(best * 2 < t.len());
            since = 0;
        }
    }
    seen.share = known as f64 / sent as f64;
    println!(
        "{said}/{real} {instructions} {per}: {:.1}% known, {} summaries at least {} apart, {} anew, {} refused",
        seen.share * 100.0,
        seen.summaries,
        seen.apart,
        seen.anew,
        seen.refused
    );
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_can_reuse_most_of_long_work() {
    // What the settings say is right, whatever a token is.
    let cases = [
        (128_000, 0, 4, 0.94, 20),
        (128_000, 16_000, 3, 0.93, 15),
        (32_000, 0, 4, 0.8, 7),
        (32_000, 16_000, 3, 0.8, 4),
        (40_000, 0, 4, 0.8, 7),
        (32_000, 0, 6, 0.8, 9),
        (16_000, 0, 4, 0.7, 3),
    ];
    let jobs = cases.map(|(w, i, p, share, apart)| (tokio::spawn(work(w, w, i, p)), (w, i, p), share, apart));
    for (job, what, share, apart) in jobs {
        let s = job.await.unwrap();
        assert_eq!((s.refused, s.anew), (0, 0), "{what:?}");
        assert!(s.share > share && s.apart >= apart, "{what:?}: {} {}", s.share, s.apart);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_smaller_window_than_was_said_is_learned() {
    let s = work(128_000, 32_000, 0, 4).await;
    assert!(s.refused <= 2 && s.anew <= 1 && s.summaries > 3, "{} {} {}", s.refused, s.anew, s.summaries);
}
