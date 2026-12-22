//! Protocol tests against a local HTTP server that replays recorded shapes.
use healix_core::config::{ProviderConfig, ProviderKind};
use healix_providers::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// Serve one canned response per connection and record request bodies.
async fn serve(responses: Vec<(u16, &'static str, String)>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    tokio::spawn(async move {
        for (status, ctype, body) in responses {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![];
            let mut chunk = [0; 4096];
            loop {
                let n = s.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_lowercase().strip_prefix("content-length: ").map(|v| v.parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if rest.len() >= len {
                        log.lock().unwrap().push(
                            json!({"head": head, "body": serde_json::from_str::<Value>(rest).unwrap_or(Value::Null)}),
                        );
                        break;
                    }
                }
            }
            let head =
                format!("HTTP/1.1 {status} X\r\ncontent-type: {ctype}\r\nconnection: close\r\nretry-after: 7\r\n\r\n");
            s.write_all(head.as_bytes()).await.unwrap();
            // Small writes split multi-byte characters across reads.
            for c in body.as_bytes().chunks(11) {
                if s.write_all(c).await.is_err() || s.flush().await.is_err() {
                    break;
                }
            }
            let _ = s.shutdown().await;
        }
    });
    (addr, seen)
}

fn cfg(kind: ProviderKind, url: &str) -> ProviderConfig {
    ProviderConfig { kind, base_url: url.into(), idle_timeout_secs: 2, ..Default::default() }
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap_or("message"))).collect()
}

fn tool_history() -> ChatRequest {
    ChatRequest {
        model: "m".into(),
        system: "sys".into(),
        messages: vec![
            Message::user("디스크 확인"),
            Message::Assistant {
                text: "".into(),
                tool_calls: vec![ToolCall::parse("c1".into(), "exec".into(), r#"{"program":"df"}"#)],
                meta: json!({"reasoning_content": "hidden", "thinking": [{"type":"thinking","thinking":"t","signature":"s"}]}),
            },
            Message::Tool { call_id: "c1".into(), name: "exec".into(), content: "50%".into(), is_error: false },
        ],
        tools: vec![ToolSpec { name: "exec".into(), description: "d".into(), schema: json!({"type":"object"}) }],
        ..Default::default()
    }
}

#[tokio::test]
async fn openai_streams_text_and_parallel_tool_calls() {
    let chunk = |d: Value, f: Value| json!({"choices":[{"index":0,"delta":d,"finish_reason":f}]});
    let mut body = sse(&[
        chunk(json!({"role":"assistant","content":""}), Value::Null),
        chunk(json!({"reasoning_content":"thinking..."}), Value::Null),
        chunk(json!({"content":"확인"}), Value::Null),
        chunk(json!({"content":"합니다"}), Value::Null),
        chunk(
            json!({"tool_calls":[{"index":0,"id":"a","type":"function","function":{"name":"exec","arguments":""}}]}),
            Value::Null,
        ),
        chunk(json!({"tool_calls":[{"index":0,"function":{"arguments":"{\"program\":"}}]}), Value::Null),
        chunk(json!({"tool_calls":[{"index":1,"id":"b","function":{"name":"read","arguments":"{bad"}}]}), Value::Null),
        chunk(json!({"tool_calls":[{"index":0,"function":{"arguments":"\"df\"}"}}]}), Value::Null),
        chunk(json!({}), json!("tool_calls")),
        json!({"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20,"prompt_cache_hit_tokens":64}}),
    ]);
    body.push_str("data: [DONE]\n\n");
    let (url, seen) = serve(vec![(200, "text/event-stream", body)]).await;
    let p = create("ds", &cfg(ProviderKind::Openai, &url)).unwrap();
    let text = Mutex::new(String::new());
    let sink = |e| {
        if let StreamEvent::Text(t) = e {
            text.lock().unwrap().push_str(&t);
        }
    };
    let r = p.chat(&tool_history(), &sink, &CancellationToken::new()).await.unwrap();
    assert_eq!((r.text.as_str(), text.lock().unwrap().as_str()), ("확인합니다", "확인합니다"));
    assert_eq!(r.stop, StopReason::ToolUse);
    assert_eq!(r.tool_calls[0].arguments, json!({"program":"df"}));
    assert_eq!(r.tool_calls[1].invalid.as_deref(), Some("{bad"));
    assert_eq!(r.meta["reasoning_content"], "thinking...");
    assert_eq!((r.usage.input, r.usage.output, r.usage.cached), (100, 20, 64));
    let sent = seen.lock().unwrap()[0]["body"].clone();
    assert_eq!(sent["messages"][0]["role"], "system");
    assert_eq!(sent["messages"][2]["reasoning_content"], "hidden");
    assert_eq!(sent["messages"][2]["tool_calls"][0]["function"]["arguments"], r#"{"program":"df"}"#);
    assert_eq!(sent["messages"][3]["tool_call_id"], "c1");
    assert_eq!(sent["tools"][0]["function"]["name"], "exec");
}

#[tokio::test]
async fn openai_accepts_plain_json_and_nonstandard_tool_calls() {
    let body = json!({"choices":[{"message":{"content":null,"tool_calls":[
        {"function":{"name":"exec","arguments":{"program":"ls"}}},
        {"id":"z","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"stop"}]});
    let (url, _) = serve(vec![(200, "application/json", body.to_string())]).await;
    let p = create("x", &cfg(ProviderKind::Openai, &url)).unwrap();
    let r = p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await.unwrap();
    assert_eq!(r.tool_calls.len(), 2);
    assert_eq!(r.tool_calls[0].arguments["program"], "ls");
    assert!(!r.tool_calls[0].id.is_empty());
}

#[tokio::test]
async fn anthropic_streams_blocks_and_replays_thinking() {
    let body = sse(&[
        json!({"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":5,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"ping"}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"점검"}}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"t1","name":"exec","input":{}}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"program\":\"df\"}"}}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":33}}),
        json!({"type":"message_stop"}),
    ]);
    let (url, seen) = serve(vec![(200, "text/event-stream", body)]).await;
    let p = create("an", &cfg(ProviderKind::Anthropic, &format!("{url}/v1"))).unwrap();
    let r = p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await.unwrap();
    assert_eq!((r.text.as_str(), r.stop), ("점검", StopReason::ToolUse));
    assert_eq!(r.tool_calls[0].arguments, json!({"program":"df"}));
    assert_eq!(r.meta["thinking"][0], json!({"type":"thinking","thinking":"hm","signature":"sig"}));
    assert_eq!((r.usage.input, r.usage.output), (15, 33));
    let req = seen.lock().unwrap()[0].clone();
    assert!(req["head"].as_str().unwrap().starts_with("POST /v1/messages "));
    let m = &req["body"]["messages"];
    assert_eq!(m[1]["content"][0]["type"], "thinking");
    assert_eq!(m[1]["content"][1]["type"], "tool_use");
    assert_eq!(m[2]["content"][0]["tool_use_id"], "c1");
}

#[tokio::test]
async fn errors_are_classified() {
    let e = |s: u16, m: &str| (s, "application/json", json!({"error":{"message":m}}).to_string());
    let truncated = "data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}\n\n".to_string();
    let (url, _) = serve(vec![
        e(401, "bad key"),
        e(429, "slow down"),
        e(503, "overloaded"),
        e(400, "This model's maximum context length is 8192 tokens"),
        e(400, "bad field"),
        (200, "text/event-stream", truncated),
        (200, "text/event-stream", "data: {not json\n\n".into()),
    ])
    .await;
    let p = create("x", &cfg(ProviderKind::Openai, &url)).unwrap();
    let mut got = vec![];
    for _ in 0..7 {
        got.push(p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await.unwrap_err());
    }
    use ProviderError::*;
    assert!(matches!(got[0], Auth(_)));
    assert!(matches!(&got[1], RateLimited { retry_after: Some(d), .. } if d.as_secs() == 7));
    assert!(matches!(got[2], Unavailable(_)));
    assert!(matches!(got[3], ContextTooLong(_)));
    assert!(matches!(got[4], Invalid(_)));
    assert!(matches!(got[5], Network(_)), "{:?}", got[5]);
    assert!(matches!(got[6], Malformed(_)));
}

#[tokio::test]
async fn silent_stream_times_out_and_cancels() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        let mut held = vec![];
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: {\"choices\":[]}\n\n")
                .await
                .unwrap();
            held.push(s);
        }
    });
    let mut c = cfg(ProviderKind::Openai, &url);
    c.idle_timeout_secs = 1;
    let p = create("x", &c).unwrap();
    let e = p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await.unwrap_err();
    assert!(matches!(e, ProviderError::Timeout(_)), "{e:?}");
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        c2.cancel();
    });
    assert!(matches!(p.chat(&tool_history(), &|_| {}, &cancel).await, Err(ProviderError::Cancelled)));
}
