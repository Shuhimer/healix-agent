//! What a slow, busy or interrupted service leads to. Orders that matter: the
//! service asks for a long pause (with and without another model), text keeps
//! coming for longer than the limit of a request, nothing comes at all, only
//! signs of life come, and a call is cut off.
use healix_core::config::Config;
use healix_providers::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// Answer every request with these pieces, each after a pause, and count the
/// requests. Without an end the connection stays open.
async fn serve(head: &str, pieces: Vec<(u64, String)>, end: bool) -> (String, Arc<AtomicUsize>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (n, head) = (Arc::new(AtomicUsize::new(0)), format!("HTTP/1.1 {head}\r\nconnection: close\r\n\r\n"));
    let count = n.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            let (head, pieces) = (head.clone(), pieces.clone());
            tokio::spawn(async move {
                let mut buf = vec![0; 1 << 16];
                let mut got = 0;
                loop {
                    let k = s.read(&mut buf[got..]).await.unwrap_or(0);
                    got += k;
                    let text = String::from_utf8_lossy(&buf[..got]).to_lowercase();
                    let len = |h: &str| {
                        h.lines().find_map(|l| l.strip_prefix("content-length: ")?.parse::<usize>().ok()).unwrap_or(0)
                    };
                    if k == 0 || text.split_once("\r\n\r\n").is_some_and(|(h, b)| b.len() >= len(h)) {
                        break;
                    }
                }
                if head.starts_with("HTTP/1.1 0") {
                    std::future::pending::<()>().await;
                }
                let _ = s.write_all(head.as_bytes()).await;
                for (ms, p) in pieces {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    if s.write_all(p.as_bytes()).await.is_err() {
                        return;
                    }
                }
                if !end {
                    std::future::pending::<()>().await;
                }
                let _ = s.shutdown().await;
            });
        }
    });
    (url, n)
}

fn router(a: &str, b: Option<&str>, more: &str) -> ModelRouter {
    let fallback = if b.is_some() { "fallback=['b/n']" } else { "" };
    let b = b.map(|b| format!("[providers.b]\nbase_url='{b}'\nmax_retries=0\n")).unwrap_or_default();
    let s = format!("[model]\nprovider='a'\nname='m'\n{fallback}\n[providers.a]\nbase_url='{a}'\n{more}\n{b}");
    ModelRouter::new(Config::parse_toml(&s, std::path::Path::new("x")).unwrap())
}

fn ask() -> ChatRequest {
    ChatRequest { messages: vec![Message::user("x")], ..Default::default() }
}

fn piece(text: &str, end: bool) -> String {
    let f = if end { json!("stop") } else { json!(null) };
    format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":f}]}))
}

const SSE: &str = "200 OK\r\ncontent-type: text/event-stream";

/// Send a request and return the pauses that were announced as well.
async fn chat(r: &ModelRouter) -> (Result<ChatResponse, ProviderError>, Vec<Duration>) {
    let pauses = Mutex::new(vec![]);
    let sink = |e| {
        if let StreamEvent::Retry { delay, .. } = e {
            pauses.lock().unwrap().push(delay);
        }
    };
    let cancel = CancellationToken::new();
    let work = r.chat("default", ask(), &sink, &cancel);
    let out = tokio::time::timeout(Duration::from_secs(12), work).await.expect("it goes on soon");
    (out, pauses.into_inner().unwrap())
}

#[tokio::test]
async fn a_long_pause_is_not_waited_for() {
    let later = "Wed, 01 Jan 2200 00:00:00 GMT";
    for (status, after) in [("429 X", "7200"), ("503 X", "7200"), ("529 X", "61"), ("503 X", later)] {
        let (busy, n) = serve(&format!("{status}\r\nretry-after: {after}"), vec![], true).await;
        let (out, pauses) = chat(&router(&busy, None, "")).await;
        let e = out.unwrap_err();
        assert!(e.to_string().contains("asks to wait"), "{e}");
        assert_eq!((pauses.len(), n.swap(0, Ordering::SeqCst)), (0, 1), "{status} {after}");
        // Another model answers at once.
        let (ok, _) = serve(SSE, vec![(0, piece("b", true))], true).await;
        let (out, pauses) = chat(&router(&busy, Some(&ok), "")).await;
        assert_eq!((out.unwrap().text.as_str(), pauses.len(), n.load(Ordering::SeqCst)), ("b", 0, 1));
    }
}

#[tokio::test]
async fn a_short_pause_is_as_long_as_the_service_says() {
    for status in ["429 X", "503 X", "529 X"] {
        let (busy, n) = serve(&format!("{status}\r\nretry-after: 1"), vec![], true).await;
        let (out, pauses) = chat(&router(&busy, None, "max_retries=1")).await;
        assert!(out.is_err());
        assert_eq!((pauses, n.load(Ordering::SeqCst)), (vec![Duration::from_secs(1)], 2), "{status}");
    }
    // With another model it is not worth it.
    let (busy, n) = serve("503 X\r\nretry-after: 30", vec![], true).await;
    let (ok, _) = serve(SSE, vec![(0, piece("b", true))], true).await;
    let (out, _) = chat(&router(&busy, Some(&ok), "")).await;
    assert_eq!((out.unwrap().text.as_str(), n.load(Ordering::SeqCst)), ("b", 1));
}

/// A fallback with a wrong key is as good as none.
#[tokio::test]
async fn a_fallback_that_cannot_answer_ends_nothing() {
    let (busy, n) = serve("429 X\r\nretry-after: 6", vec![], true).await;
    let (locked, k) = serve("401 X", vec![], true).await;
    let r = router(&busy, Some(&locked), "max_retries=1");
    let (out, pauses) = chat(&r).await;
    let e = out.unwrap_err();
    assert!(matches!(e, ProviderError::RateLimited { .. }), "what is wrong with the first: {e:?}");
    assert_eq!(pauses, vec![Duration::from_secs(6)]);
    assert_eq!((n.load(Ordering::SeqCst), k.load(Ordering::SeqCst)), (3, 1));
}

#[tokio::test]
async fn text_may_come_for_longer_than_a_request_may_take() {
    let mut pieces: Vec<_> = (0..8).map(|i| (300, piece(&i.to_string(), false))).collect();
    pieces.push((300, piece("", true)));
    let (url, n) = serve(SSE, pieces, true).await;
    let r = router(&url, None, "request_timeout_secs=1\nidle_timeout_secs=2\nmax_retries=0");
    let (out, _) = chat(&r).await;
    assert_eq!((out.unwrap().text.as_str(), n.load(Ordering::SeqCst)), ("01234567", 1));
}

#[tokio::test]
async fn what_does_not_answer_is_still_given_up() {
    let more = "request_timeout_secs=1\nidle_timeout_secs=2\nmax_retries=0";
    let alive = |s: &str| (0..200).map(|_| (100, s.to_string())).collect::<Vec<_>>();
    for (what, head, pieces) in [
        ("no head", "0", vec![]),
        ("no end of an error", "500 X", vec![(0, "{".to_string())]),
        ("no end of a whole answer", "200 OK\r\ncontent-type: application/json", alive(" ")),
        ("only signs of life", SSE, alive(": wait\n\n")),
        ("only pings", SSE, alive("event: ping\ndata: {\"type\": \"ping\"}\n\n")),
        ("a sign of life of Responses", SSE, alive("data: {\"type\":\"keepalive\",\"sequence_number\":3}\n\n")),
        ("nothing in an answer", SSE, alive("data: {\"choices\":[]}\n\n")),
        ("silence", SSE, vec![]),
    ] {
        let (url, _) = serve(head, pieces, false).await;
        // All at the same time, as each of them has to wait.
        let all = ["openai_compatible", "anthropic", "openai"].map(|kind| (kind, url.clone())).map(
            |(kind, url)| async move {
                let r = router(&url, None, &format!("{more}\nkind='{kind}'"));
                let start = Instant::now();
                let e = chat(&r).await.0.unwrap_err();
                let fits = matches!(e, ProviderError::Timeout(_)) || what == "no end of an error";
                assert!(fits && start.elapsed() < Duration::from_secs(5), "{what} {}: {e:?}", kind);
            },
        );
        futures::future::join_all(all).await;
    }
}

#[tokio::test]
async fn esc_ends_every_kind_of_waiting() {
    for (head, pieces) in [
        ("0", vec![]),
        ("500 X", vec![(0, "{".to_string())]),
        ("200 OK\r\ncontent-type: application/json", vec![(0, "{".to_string())]),
        (SSE, vec![]),
    ] {
        let (url, _) = serve(head, pieces, false).await;
        for more in ["", "supports_streaming=false"] {
            for kind in ["openai_compatible", "anthropic", "openai"] {
                let r = router(&url, None, &format!("{more}\nkind='{kind}'"));
                let cancel = CancellationToken::new();
                let stop = cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    stop.cancel();
                });
                let work = r.chat("default", ask(), &|_| {}, &cancel);
                let out = tokio::time::timeout(Duration::from_secs(3), work).await;
                assert!(matches!(out, Ok(Err(ProviderError::Cancelled))), "{head} {more} {kind}: {out:?}");
            }
        }
    }
}

fn data(v: serde_json::Value) -> String {
    format!("data: {v}\n\n")
}

#[tokio::test]
async fn a_complete_stream_is_not_retried_when_http_stays_open() {
    let call = json!({"id":"c","index":0,"function":{"name":"read","arguments":"{\"path\":\"x\"}"}});
    let chat_end = data(json!({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]}));
    let usage = data(json!({"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":7}}));
    let counts = json!({"input_tokens":5,"output_tokens":7});
    let completed = data(json!({"type":"response.completed","response":{"status":"completed","usage":counts,
        "output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}]}}));
    let incomplete = data(json!({"type":"response.incomplete","response":{"status":"incomplete","usage":counts,
        "incomplete_details":{"reason":"max_output_tokens"}}}));
    let claude = data(json!({"type":"message_start","message":{"usage":{"input_tokens":5}}}))
        + &data(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"ok"}}))
        + &data(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}))
        + &data(json!({"type":"message_stop"}));
    for (kind, pieces, stop) in [
        (
            "openai_compatible",
            vec![(0, chat_end), (0, usage + "data: [DO"), (0, "NE]\r\n\r\n".into())],
            StopReason::ToolUse,
        ),
        ("openai", vec![(0, completed)], StopReason::End),
        ("openai", vec![(0, incomplete)], StopReason::Length),
        ("anthropic", vec![(0, claude)], StopReason::End),
    ] {
        let (url, n) = serve(SSE, pieces, false).await;
        let r = router(&url, None, &format!("kind='{kind}'\nidle_timeout_secs=1\nmax_retries=1"));
        let (out, pauses) = chat(&r).await;
        assert_eq!(n.load(Ordering::SeqCst), 1, "{kind}: {out:?}");
        assert!(pauses.is_empty());
        let answer = out.unwrap();
        assert_eq!((answer.stop, answer.usage.input, answer.usage.output), (stop, 5, 7), "{kind}");
        match stop {
            StopReason::ToolUse => {
                assert_eq!(answer.tool_calls.len(), 1);
                assert_eq!(answer.tool_calls[0].arguments, json!({"path":"x"}));
            }
            StopReason::End => assert_eq!(answer.text, "ok"),
            _ => assert!(answer.tool_calls.is_empty()),
        }
    }
}

#[tokio::test]
async fn a_terminal_event_cannot_complete_a_partial_call() {
    let item = json!({"type":"function_call","name":"read","call_id":"t","arguments":"{}"});
    let call = data(json!({"type":"response.output_item.done","output_index":0,"item":item}));
    let partial = data(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"t",
        "function":{"name":"read","arguments":"{}"}}]}}]}));
    let block = data(json!({"type":"content_block_start","index":0,"content_block":{
        "type":"tool_use","name":"read","id":"t","input":{}}}));
    let mut accepted = vec![];
    for (kind, body) in [
        ("openai_compatible", partial + "data: [DONE]\n\n"),
        ("openai", call.clone() + "data: [DONE]\n\n"),
        ("openai", call.clone() + &data(json!({"type":"response.completed"}))),
        ("openai", call + &data(json!({"type":"response.incomplete","response":{"status":"incomplete"}}))),
        ("anthropic", block + &data(json!({"type":"message_stop"}))),
    ] {
        let (url, _) = serve(SSE, vec![(0, body.clone())], true).await;
        let r = router(&url, None, &format!("kind='{kind}'\nmax_retries=0"));
        if chat(&r).await.0.is_ok() {
            accepted.push((kind, body));
        }
    }
    assert!(accepted.is_empty(), "{accepted:?}");
}

#[tokio::test]
async fn nothing_after_done_is_part_of_the_answer() {
    let body = piece("ok", true) + "data: [DONE]\n\n" + &piece("extra", true);
    let (url, _) = serve(SSE, vec![(0, body)], true).await;
    let (out, _) = chat(&router(&url, None, "max_retries=0")).await;
    assert_eq!(out.unwrap().text, "ok");
}
