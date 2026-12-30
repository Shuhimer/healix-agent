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
                meta: json!({"reasoning_content": "hidden"}),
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
    let p = create("ds", &cfg(ProviderKind::OpenaiCompatible, &url)).unwrap();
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

/// That a model thinks is announced once and without its thoughts, so that the
/// time counts.
#[tokio::test]
async fn thinking_is_announced_without_its_words() {
    let chat = |deltas: &[Value], details: Value| {
        let mut all: Vec<Value> = deltas.iter().map(|d| json!({"choices":[{"index":0,"delta":d}]})).collect();
        all.push(json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":1,"completion_tokens":9,"completion_tokens_details":details}}));
        (ProviderKind::OpenaiCompatible, sse(&all) + "data: [DONE]\n\n")
    };
    let content = json!({"content": "a"});
    let claude = sse(&[
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"secret"}}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"a"}}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":9}}),
        json!({"type":"message_stop"}),
    ]);
    let openai = sse(&[
        json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning"}}),
        json!({"type":"response.output_text.delta","delta":"a"}),
        json!({"type":"response.completed","response":{"status":"completed","output":[],"usage":{"input_tokens":1,"output_tokens":9}}}),
    ]);
    let counted = json!({"reasoning_tokens": 5});
    for ((kind, body), expected) in [
        (
            chat(
                &[json!({"reasoning_content": "secret"}), json!({"reasoning_content": "secret"}), content.clone()],
                counted.clone(),
            ),
            "think a",
        ),
        (chat(&[json!({"content": "", "reasoning": "secret"}), content.clone()], counted.clone()), "think a"),
        (chat(&[json!({"content": "a", "reasoning": null})], json!({"reasoning_tokens": 0})), "a"),
        (chat(std::slice::from_ref(&content), counted.clone()), "a unseen"),
        ((ProviderKind::Anthropic, claude), "think a"),
        ((ProviderKind::Openai, openai), "think a"),
    ] {
        let (url, _) = serve(vec![(200, "text/event-stream", body)]).await;
        let p = create("x", &cfg(kind, &url)).unwrap();
        let saw = Mutex::new(vec![]);
        let sink = |e: StreamEvent| {
            saw.lock().unwrap().push(match e {
                StreamEvent::Thinking { seen: true } => "think".to_string(),
                StreamEvent::Thinking { seen: false } => "unseen".into(),
                StreamEvent::Text(t) => t,
                e => format!("{e:?}"),
            });
        };
        p.chat(&tool_history(), &sink, &CancellationToken::new()).await.unwrap();
        assert_eq!(saw.lock().unwrap().join(" "), expected);
    }
}

#[tokio::test]
async fn openai_accepts_plain_json_and_nonstandard_tool_calls() {
    let body = json!({"choices":[{"message":{"content":null,"tool_calls":[
        {"function":{"name":"exec","arguments":{"program":"ls"}}},
        {"id":"z","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"stop"}]});
    let (url, _) = serve(vec![(200, "application/json", body.to_string())]).await;
    let p = create("x", &cfg(ProviderKind::OpenaiCompatible, &url)).unwrap();
    let r = p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await.unwrap();
    assert_eq!(r.tool_calls.len(), 2);
    assert_eq!(r.tool_calls[0].arguments["program"], "ls");
    assert!(!r.tool_calls[0].id.is_empty());
}

#[tokio::test]
async fn claude_streams_blocks() {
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
    assert_eq!((r.usage.input, r.usage.output), (15, 33));
    let head = seen.lock().unwrap()[0]["head"].as_str().unwrap().to_lowercase();
    assert!(head.starts_with("post /v1/messages "));
}

fn next(mut req: ChatRequest, r: &ChatResponse) -> ChatRequest {
    req.messages.push(Message::Assistant {
        text: r.text.clone(),
        tool_calls: r.tool_calls.clone(),
        meta: r.meta.clone(),
    });
    for c in &r.tool_calls {
        let (call_id, name) = (c.id.clone(), c.name.clone());
        req.messages.push(Message::Tool { call_id, name, content: "50%".into(), is_error: false });
    }
    req
}

/// Types of the content blocks of the message at `i` of request `n`.
fn blocks(seen: &Mutex<Vec<Value>>, n: usize, i: usize) -> Vec<String> {
    let b = seen.lock().unwrap()[n]["body"]["messages"][i]["content"].clone();
    b.as_array().unwrap().iter().map(|b| b["type"].as_str().unwrap().to_string()).collect()
}

/// Claude's thinking is bound to what came before it and to its place.
#[tokio::test]
async fn claude_thinking_is_returned_in_place_or_not_at_all() {
    let think = |s: &str| json!({"type": "thinking", "thinking": "", "signature": s});
    let answer = |content: Value, stop: &str| {
        let v = json!({"type": "message", "content": content, "stop_reason": stop, "usage": {"input_tokens": 1, "output_tokens": 1}});
        (200, "application/json", v.to_string())
    };
    let tool = |id: &str| json!({"type": "tool_use", "id": id, "name": "exec", "input": {"program": "df"}});
    let refused = json!({"error": {"message": "messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation."}});
    let (url, seen) = serve(vec![
        answer(json!([think("a"), {"type": "text", "text": "보고"}, think("b"), tool("t1"), tool("t2")]), "tool_use"),
        answer(json!([think("c"), tool("t3")]), "tool_use"),
        answer(json!([{"type": "text", "text": "ok"}]), "end_turn"),
        answer(json!([{"type": "text", "text": "ok"}]), "end_turn"),
        answer(json!([{"type": "text", "text": "ok"}]), "end_turn"),
        (400, "application/json", refused.to_string()),
        answer(json!([{"type": "text", "text": "ok"}]), "end_turn"),
        answer(json!([think("d"), tool("t4")]), "max_tokens"),
    ])
    .await;
    let mut c = cfg(ProviderKind::Anthropic, &url);
    c.supports_streaming = false;
    let p = create("claude", &c).unwrap();
    let send = async |r: &ChatRequest| p.chat(r, &|_| {}, &CancellationToken::new()).await.unwrap();
    let first = ChatRequest { messages: vec![Message::user("디스크 확인")], ..tool_history() };
    let second = next(first.clone(), &send(&first).await);
    let third = next(second.clone(), &send(&second).await);
    assert_eq!(blocks(&seen, 1, 1), ["thinking", "text", "thinking", "tool_use", "tool_use"], "in the original order");
    assert_eq!(seen.lock().unwrap()[1]["body"]["messages"][1]["content"][2]["signature"], "b");

    // Another tool: thinking from before is no longer valid, calls stay.
    let mut more = third.clone();
    more.tools.push(ToolSpec { name: "read".into(), description: "d".into(), schema: json!({"type": "object"}) });
    send(&more).await;
    assert_eq!(blocks(&seen, 2, 1), ["text", "tool_use", "tool_use"]);
    assert_eq!(blocks(&seen, 2, 3), ["tool_use"]);
    // Compaction replaces the beginning.
    let mut short = third.clone();
    short.messages.splice(0..3, [Message::user("summary")]);
    send(&short).await;
    assert!(!seen.lock().unwrap()[3]["body"].to_string().contains("\"thinking\""));
    // Another model.
    send(&ChatRequest { model: "other".into(), ..third.clone() }).await;
    assert!(!seen.lock().unwrap()[4]["body"].to_string().contains("\"thinking\""));
    // The service has its own reasons: once more without.
    assert_eq!(send(&third).await.text, "ok");
    assert_eq!(blocks(&seen, 5, 3), ["thinking", "tool_use"]);
    assert_eq!(blocks(&seen, 6, 3), ["tool_use"]);
    // A call that was cut off never runs.
    let r = send(&first).await;
    assert_eq!((r.stop, r.tool_calls.len()), (StopReason::Length, 0));
}

#[tokio::test]
async fn openai_calls_tools_through_responses() {
    let reasoning = json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "sealed"});
    let call = json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "exec", "arguments": "{\"program\":\"df\"}"});
    let message = json!({"type": "message", "role": "assistant", "phase": "commentary", "content": [{"type": "output_text", "text": "점검"}]});
    let usage = json!({"input_tokens": 100, "output_tokens": 20, "input_tokens_details": {"cached_tokens": 64,"cache_write_tokens":20}});
    let stream = |body: String| (200, "text/event-stream", body);
    let failed = |code: &str| {
        stream(sse(&[json!({"type": "response.failed", "response": {"error": {"code": code, "message": "no"}}})]))
    };
    let (url, seen) = serve(vec![
        stream(sse(&[
            json!({"type": "response.created", "response": {}}),
            json!({"type": "response.output_item.done", "output_index": 0, "item": reasoning}),
            json!({"type": "response.output_text.delta", "output_index": 1, "delta": "점"}),
            json!({"type": "response.output_text.delta", "output_index": 1, "delta": "검"}),
            json!({"type": "response.output_item.done", "output_index": 1, "item": message}),
            json!({"type": "response.output_item.added", "output_index": 2, "item": {"type": "function_call", "name": "exec"}}),
            json!({"type": "response.function_call_arguments.delta", "output_index": 2, "delta": "{"}),
            json!({"type": "response.output_item.done", "output_index": 2, "item": call}),
            json!({"type": "response.completed", "response": {"status": "completed", "usage": usage}}),
        ])),
        stream(sse(&[
            json!({"type": "response.output_item.done", "output_index": 0, "item": call}),
            json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "max_output_tokens"}}}),
        ])),
        stream(sse(&[json!({"type": "response.output_text.delta", "delta": "half"})])),
        failed("context_length_exceeded"),
        failed("server_error"),
    ])
    .await;
    let p = create("openai", &cfg(ProviderKind::Openai, &format!("{url}/v1"))).unwrap();
    let first = tool_history();
    let shown = Mutex::new(String::new());
    let sink = |e: StreamEvent| {
        if let StreamEvent::Text(t) = e {
            shown.lock().unwrap().push_str(&t);
        }
    };
    let r = p.chat(&first, &sink, &CancellationToken::new()).await.unwrap();
    assert_eq!((r.text.as_str(), r.stop, shown.lock().unwrap().as_str()), ("점검", StopReason::ToolUse, "점검"));
    assert_eq!((r.tool_calls[0].id.as_str(), &r.tool_calls[0].arguments["program"]), ("call_1", &json!("df")));
    assert_eq!((r.usage.input, r.usage.output, r.usage.cached), (100, 20, 64));

    assert_eq!(json!(r.usage)["cache_write"], 20);
    let second = next(first, &r);
    let mut again = vec![];
    for _ in 0..4 {
        again.push(p.chat(&second, &|_| {}, &CancellationToken::new()).await);
    }
    let cut = again[0].as_ref().unwrap();
    assert_eq!((cut.stop, cut.tool_calls.len()), (StopReason::Length, 0));
    assert!(matches!(again[1], Err(ProviderError::Network(_))));
    assert!(matches!(again[2], Err(ProviderError::ContextTooLong(_))));
    assert!(matches!(again[3], Err(ProviderError::Unavailable(_))));

    let seen = seen.lock().unwrap();
    assert!(seen[0]["head"].as_str().unwrap().starts_with("POST /v1/responses "));
    let b = &seen[0]["body"];
    assert_eq!(
        (&b["instructions"], &b["store"], &b["tools"][0]["name"]),
        (&json!("sys"), &json!(false), &json!("exec"))
    );
    let i = &seen[1]["body"]["input"];
    assert_eq!(i[1]["type"], "function_call");
    assert_eq!(i[2], json!({"type": "function_call_output", "call_id": "c1", "output": "50%"}));
    assert_eq!(i[3], reasoning, "returned exactly as it came");
    assert_eq!(i[4], json!({"role": "assistant", "content": "점검", "phase": "commentary"}));
    assert_eq!((&i[5]["call_id"], &i[6]["type"]), (&json!("call_1"), &json!("function_call_output")));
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
    let p = create("x", &cfg(ProviderKind::OpenaiCompatible, &url)).unwrap();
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
    let mut c = cfg(ProviderKind::OpenaiCompatible, &url);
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

/// The marks after which a service keeps what it has read.
#[tokio::test]
async fn a_conversation_is_kept_in_the_cache_and_a_single_question_is_not() {
    let text = json!({"type": "message", "content": [{"type": "text", "text": "ok"}], "stop_reason": "end_turn", "usage": {"input_tokens": 1, "output_tokens": 1}});
    let done = json!({"type": "response.completed", "response": {"status": "completed", "output": []}});
    let one = || (200, "application/json", text.to_string());
    let (url, seen) = serve(vec![one(), one()]).await;
    let mut c = cfg(ProviderKind::Anthropic, &url);
    c.supports_streaming = false;
    c.headers.insert("x-session".into(), "s-{session}".into());
    let claude = create("claude", &c).unwrap();
    let going = ChatRequest { ongoing: true, owner: "ses_1".into(), ..tool_history() };
    for r in [&going, &tool_history()] {
        claude.chat(r, &|_| {}, &CancellationToken::new()).await.unwrap();
    }
    let v = seen.lock().unwrap().clone();
    assert!(v[0]["head"].as_str().unwrap().to_lowercase().contains("x-session: s-ses_1"), "{}", v[0]["head"]);
    let marks = |v: &Value| v.to_string().matches("cache_control").count();
    assert_eq!(v[0]["body"]["messages"][2]["content"][0]["cache_control"]["type"], "ephemeral");
    let before = v[0]["body"]["messages"][0]["content"].as_array().unwrap().last().unwrap();
    assert_eq!(before["cache_control"]["type"], "ephemeral", "the end of the request before");
    assert_eq!((marks(&v[0]["body"]), marks(&v[1]["body"])), (3, 1), "instructions are always kept");

    let stream = || (200, "text/event-stream", sse(std::slice::from_ref(&done)));
    let (url, seen) = serve(vec![stream(), stream()]).await;
    let openai = create("openai", &cfg(ProviderKind::Openai, &url)).unwrap();
    for r in [&going, &tool_history()] {
        openai.chat(r, &|_| {}, &CancellationToken::new()).await.unwrap();
    }
    let v = seen.lock().unwrap().clone();
    assert_eq!((&v[0]["body"]["prompt_cache_key"], &v[1]["body"]["prompt_cache_key"]), (&json!("ses_1"), &Value::Null));
}

/// Each service has its own form. What is not sent is said instead.
#[tokio::test]
async fn images_in_the_form_of_each_service() {
    let image = |hash: &str, refused| Image {
        name: "shot.png".into(),
        mime: "image/png".into(),
        width: 800,
        height: 600,
        bytes: 3,
        hash: hash.into(),
        refused,
    };
    let user = |images| Message::User { text: "what is this?".into(), images };
    let mut req = tool_history();
    req.messages.push(user(vec![image("a", false)]));
    req.messages.push(user(vec![image("b", true)]));
    req.images = Arc::new([("a", "QUJD"), ("b", "Qg==")].map(|(k, v)| (k.to_string(), v.to_string())).into());
    assert_eq!(req.messages[3].estimate_tokens() - req.messages[4].estimate_tokens(), 29 * 22);
    let left = "[1 image(s) left out here: this model or its service does not take them]\nwhat is this?";
    let sent = async |kind, req: &ChatRequest| {
        let (url, seen) = serve(vec![(400, "application/json", "{}".into())]).await;
        let _ = create("x", &cfg(kind, &url)).unwrap().chat(req, &|_| {}, &CancellationToken::new()).await;
        seen.lock().unwrap()[0]["body"].clone()
    };

    let b = sent(ProviderKind::Anthropic, &req).await;
    // After the result of the tool, in the same message of the user.
    let c = &b["messages"][2]["content"];
    assert_eq!(c[0]["type"], "tool_result");
    assert_eq!(c[1], json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}}));
    assert_eq!((&c[2]["text"], &c[3]["text"]), (&json!("what is this?"), &json!(left)));

    let b = sent(ProviderKind::Openai, &req).await;
    assert_eq!(
        b["input"][3],
        json!({"role": "user", "content": [
            {"type": "input_image", "detail": "high", "image_url": "data:image/png;base64,QUJD"},
            {"type": "input_text", "text": "what is this?"}]})
    );
    assert_eq!(b["input"][4], json!({"role": "user", "content": left}));

    let b = sent(ProviderKind::OpenaiCompatible, &req).await;
    assert_eq!(
        b["messages"][4],
        json!({"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}},
            {"type": "text", "text": "what is this?"}]})
    );
    assert_eq!(b["messages"][5], json!({"role": "user", "content": left}));

    // A provider that takes none gets text, in the form that every server knows.
    let (url, seen) = serve(vec![(400, "application/json", "{}".into()), (400, "application/json", "{}".into())]).await;
    let mut c = cfg(ProviderKind::OpenaiCompatible, &url);
    assert!(!c.images() && cfg(ProviderKind::Openai, "").images() && cfg(ProviderKind::Anthropic, "").images());
    for yes in [false, true] {
        c.supports_images = yes.then_some(true);
        let mut all = healix_core::Config::default();
        all.providers.insert("p".into(), c.clone());
        (all.model.provider, all.model.name) = ("p".into(), "m".into());
        let _ = ModelRouter::new(all).chat("default", req.clone(), &|_| {}, &CancellationToken::new()).await;
        let body = seen.lock().unwrap().last().unwrap()["body"].to_string();
        assert_eq!(body.contains("QUJD"), yes, "{body}");
    }
}

/// Thinking is valid only if the model saw the same pictures before it.
#[tokio::test]
async fn claude_thinking_goes_with_an_image_that_goes() {
    let v = json!({"type": "message", "content": [{"type": "thinking", "thinking": "", "signature": "a"},
        {"type": "text", "text": "a cat"}], "stop_reason": "end_turn", "usage": {"input_tokens": 1, "output_tokens": 1}});
    let one = || (200, "application/json", v.to_string());
    let (url, seen) = serve(vec![one(), one(), one()]).await;
    let mut c = cfg(ProviderKind::Anthropic, &url);
    c.supports_streaming = false;
    let p = create("claude", &c).unwrap();
    let send = async |r: &ChatRequest| p.chat(r, &|_| {}, &CancellationToken::new()).await.unwrap();
    let cat = Image {
        name: "cat".into(),
        mime: "image/png".into(),
        width: 1,
        height: 1,
        bytes: 3,
        hash: "a".into(),
        refused: false,
    };
    let first = ChatRequest {
        messages: vec![Message::User { text: "what?".into(), images: vec![cat] }],
        images: Arc::new([("a".to_string(), "QUJD".to_string())].into()),
        ..tool_history()
    };
    let mut second = next(first.clone(), &send(&first).await);
    second.messages.push(Message::user("sure?"));
    send(&second).await;
    assert_eq!(blocks(&seen, 1, 1), ["thinking", "text"]);
    send(&ChatRequest { images: Default::default(), ..second }).await;
    assert_eq!(blocks(&seen, 2, 1), ["text"]);
}

#[tokio::test]
async fn only_a_finished_answer_can_request_tools() {
    for (reason, expected) in [
        (Value::Null, None),
        (json!("content_filter"), Some(StopReason::Refusal)),
        (json!("length"), Some(StopReason::Length)),
        (json!("unknown"), Some(StopReason::Other)),
    ] {
        let delta = json!({"tool_calls":[{"id":"a","index":0,"function":{"name":"read","arguments":"{}"}}]});
        let body = sse(&[json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]})]);
        let (url, _) = serve(vec![(200, "text/event-stream", body)]).await;
        let p = create("ds", &cfg(ProviderKind::OpenaiCompatible, &url)).unwrap();
        let response = p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await;
        if let Some(stop) = expected {
            let r = response.unwrap();
            assert_eq!(r.stop, stop);
            assert!(r.tool_calls.is_empty());
        } else {
            assert!(matches!(response, Err(ProviderError::Network(_))));
        }
    }
}

/// The model has to know that its call did not run.
#[tokio::test]
async fn the_names_of_calls_that_were_cut_off_are_kept() {
    let call = |n: &str| json!({"type": "function_call", "call_id": "c", "name": n, "arguments": ""});
    for (kind, events) in [
        (
            ProviderKind::OpenaiCompatible,
            vec![
                json!({"choices":[{"index":0,"delta":{"content":"a","tool_calls":[{"id":"a","index":0,"function":{"name":"write","arguments":"{\"pa"}}]},"finish_reason":"length"}]}),
            ],
        ),
        (
            ProviderKind::Anthropic,
            vec![
                json!({"type":"message_start","message":{"usage":{"input_tokens":10}}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"a"}}),
                json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"t","name":"write","input":{}}}),
                json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"pa"}}),
                json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":9}}),
                json!({"type":"message_stop"}),
            ],
        ),
        (
            ProviderKind::Openai,
            vec![
                json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","content":[{"type":"output_text","text":"a"}]}}),
                json!({"type":"response.output_item.added","output_index":1,"item":call("write")}),
                json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},"output":[]}}),
            ],
        ),
    ] {
        let (url, _) = serve(vec![(200, "text/event-stream", sse(&events))]).await;
        let p = create("x", &cfg(kind, &url)).unwrap();
        let r = p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await.unwrap();
        assert_eq!((r.text.as_str(), r.stop), ("a", StopReason::Length), "{kind:?}");
        assert!(r.tool_calls.is_empty());
        assert_eq!(r.dropped, ["write"], "{kind:?}");
    }
}

/// An error as OpenRouter passes it on: the reason is in `raw`.
fn passed_on(message: &str, raw: Value) -> Value {
    json!({"error": {"message": message, "code": 503, "metadata": {"raw": raw, "provider_name": "Nvidia", "is_byok": false}},
           "user_id": "user_2zQxAbCdEfGhIjKlMn"})
}

async fn failed(status: u16, ctype: &'static str, body: String) -> ProviderError {
    let (url, _) = serve(vec![(status, ctype, body)]).await;
    let p = create("x", &cfg(ProviderKind::OpenaiCompatible, &url)).unwrap();
    p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await.unwrap_err()
}

#[tokio::test]
async fn the_reason_behind_a_service_is_told() {
    const WHY: &str = "content safety screening is temporarily unavailable";
    let inner = json!({"error": {"message": WHY}});
    for raw in [json!(inner.to_string()), inner, json!(WHY), json!(format!("{{\"detail\": \"{WHY}\"}}"))] {
        let v = passed_on("Provider returned error", raw.clone());
        let http = failed(503, "application/json", v.to_string()).await;
        // The same with an answer that has begun.
        let begun = json!({"choices": [{"delta": {"content": "par"}}]});
        let stream = failed(200, "text/event-stream", format!("data: {begun}\n\ndata: {v}\n\n")).await;
        for e in [http, stream] {
            assert!(matches!(e, ProviderError::Unavailable(_)), "{e:?}");
            let t = e.to_string();
            assert!(t.contains("Provider returned error") && t.contains(WHY), "{raw}: {t}");
            assert!(!t.contains("user_2z") && !t.contains("Nvidia") && !t.contains("is_byok"), "{t}");
        }
    }
}

#[tokio::test]
async fn a_reason_shows_neither_keys_nor_accounts_and_stays_short() {
    let key = "sk-or-v1-abcdefghijklmnopqrstuvwxyz0123456789";
    let raw = format!(
        "bad\u{1b}[31m key {key}\r\n\u{7}\u{202e}for user_2zQxAbCdEfGhIjKlMn of org-a1B2c3D4e5F6, account_id: 99887766, \
         user_message_too_long {}",
        "가".repeat(5000)
    );
    let e = failed(502, "application/json", passed_on("Provider returned error", json!(raw)).to_string()).await;
    let t = e.to_string();
    for hidden in ["abcdefghijkl", "user_2z", "a1B2c3", "99887766", "\u{1b}", "\n", "\r", "\u{7}", "\u{202e}"] {
        assert!(!t.contains(hidden), "{hidden:?}: {t}");
    }
    assert!(t.contains("bad key") && t.contains("user_message_too_long"), "{t}");
    assert!(t.chars().count() < 500, "{}", t.chars().count());

    // Nothing is told of a body that nobody understands but that it is there.
    for raw in
        [json!({"user_id": "u-77"}), json!("{\"user_id\": \"u-77\", \"mess"), json!("<html>u-77"), json!(7), json!("")]
    {
        let e = failed(502, "application/json", passed_on("Provider returned error", raw).to_string()).await;
        assert_eq!(e.to_string(), "provider unavailable: HTTP 502: Provider returned error");
    }
    // The text of the service itself, and a body or an event without one.
    let own = json!({"error": {"message": "Rate limit reached in organization org-a1B2c3D4e5F6 on tokens"}});
    let whole = json!({"code": 1, "user_id": "u-77"});
    let event = json!({"error": {"code": 502, "metadata": {"raw": "no route", "user_id": "u-77"}}});
    for (status, ctype, body) in [
        (429, "application/json", own.to_string()),
        (500, "application/json", whole.to_string()),
        (200, "text/event-stream", format!("data: {event}\n\n")),
    ] {
        let t = failed(status, ctype, body).await.to_string();
        assert!(!t.contains("a1B2c3") && !t.contains("u-77"), "{t}");
    }
}

#[tokio::test]
async fn a_reason_does_not_change_what_kind_of_error_it_is() {
    // Words that decide something where they are the text of the service itself.
    let raws = [
        "This model's maximum context length is 8192 tokens, prompt is too long",
        "image input is not supported by this model",
        "rate limit exceeded, invalid key",
    ];
    for status in [400, 401, 402, 403, 404, 408, 413, 422, 429, 500, 502, 503, 504] {
        for message in ["Provider returned error", "maximum context length is 4096 tokens", "image is not supported"] {
            let before = json!({"error": {"message": message}}).to_string();
            let before = failed(status, "application/json", before).await;
            for raw in raws {
                let after = passed_on(message, json!({"error": {"message": raw}})).to_string();
                let after = failed(status, "application/json", after).await;
                assert!(after.to_string().contains(raw), "{after}");
                assert_eq!(std::mem::discriminant(&before), std::mem::discriminant(&after), "{status} {message} {raw}");
                let of = |e: &ProviderError| {
                    let images = (e.may_be_images(), e.speaks_of_images());
                    (e.retryable(), e.try_fallback(), e.retry_after(), e.window(), images)
                };
                assert_eq!(of(&before), of(&after), "{status} {message} {raw}");
            }
        }
    }
    for raw in raws {
        let v = passed_on("Provider returned error", json!(raw));
        let e = failed(200, "text/event-stream", format!("data: {v}\n\n")).await;
        assert!(matches!(e, ProviderError::Unavailable(_)) && !e.speaks_of_images(), "{e:?}");
    }
}

/// The usage as OpenRouter sends it, seen on 2026-12-28.
fn billed(cost: Value, byok: bool) -> Value {
    json!({"prompt_tokens": 32, "completion_tokens": 32, "total_tokens": 64, "cost": cost, "is_byok": byok,
        "prompt_tokens_details": {"cached_tokens": 0},
        "cost_details": {"upstream_inference_cost": 6.72e-06, "upstream_inference_prompt_cost": 2.88e-06}})
}

#[tokio::test]
async fn a_service_says_what_an_answer_cost() {
    let whole = |usage: Value| {
        let v = json!({"choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}], "usage": usage});
        (200, "application/json", v.to_string())
    };
    let streamed = |usage: Value| {
        // The last chunk repeats the end and has the usage.
        let end = json!([{"index": 0, "delta": {"role": "assistant", "content": ""}, "finish_reason": "stop"}]);
        let all = [
            json!({"choices": [{"index": 0, "delta": {"content": "ok"}}]}),
            json!({"choices": end}),
            json!({"choices": end, "usage": usage}),
        ];
        (200, "text/event-stream", sse(&all) + "data: [DONE]\n\n")
    };
    let responses = |usage: Value| {
        let item = json!({"type": "message", "content": [{"type": "output_text", "text": "ok"}]});
        let v = json!({"type": "response.completed", "response": {"status": "completed", "output": [item], "usage": usage}});
        (200, "text/event-stream", sse(&[v]))
    };
    let (chat, other) = (ProviderKind::OpenaiCompatible, ProviderKind::Openai);
    let cost = json!(6.72e-06);
    let nan = |(status, kind, body): (u16, &'static str, String)| (status, kind, body.replace("\"no\"", "NaN"));
    let cases = [
        (chat, Some(true), whole(billed(cost.clone(), false)), Some(6_720_000)),
        (chat, Some(true), streamed(billed(cost.clone(), false)), Some(6_720_000)),
        (chat, Some(true), streamed(billed(json!(0), false)), Some(0)),
        (chat, Some(true), streamed(billed(json!(-1), false)), None),
        (chat, Some(true), whole(billed(json!("0.1"), false)), None),
        (chat, Some(true), whole(billed(json!(1e12), false)), None),
        (chat, Some(true), nan(whole(billed(json!("no"), false))), None),
        (chat, Some(true), nan(streamed(billed(json!("no"), false))), None),
        (chat, Some(true), whole(billed(cost.clone(), true)), None),
        // This address is not one whose currency is known.
        (chat, None, whole(billed(cost.clone(), false)), None),
        (chat, Some(false), streamed(billed(cost.clone(), false)), None),
        (other, Some(true), responses(json!({"input_tokens": 32, "output_tokens": 32, "cost": 1e-7})), Some(100_000)),
        (other, None, responses(json!({"input_tokens": 32, "output_tokens": 32, "cost": 1e-7})), None),
    ];
    let (url, _) = serve(cases.iter().map(|c| c.2.clone()).collect()).await;
    for (n, (kind, usd, _, want)) in cases.into_iter().enumerate() {
        let p = create("p", &ProviderConfig { reports_cost_usd: usd, ..cfg(kind, &url) }).unwrap();
        let sink = |e| assert!(!matches!(e, StreamEvent::Billed { .. }), "{n}: it comes with the answer");
        let r = p.chat(&tool_history(), &sink, &CancellationToken::new()).await.unwrap();
        assert_eq!((r.text.as_str(), r.usage.input, r.usage.output), ("ok", 32, 32), "{n}");
        assert_eq!(r.usage.cost_picousd, want, "{n}");
        assert!(!r.usage.incomplete, "{n}");
    }
}

/// What failed or was stopped after the service had named its price.
#[tokio::test]
async fn a_failure_that_was_charged_for_is_told() {
    let usage = billed(json!(0.5), false);
    let empty = json!({"choices": [], "usage": usage});
    let error =
        json!({"error": {"message": "gone"}, "choices": [{"delta": {}, "finish_reason": "error"}], "usage": usage});
    let failed = json!({"type": "response.failed", "response": {"error": {"message": "gone"},
        "usage": {"input_tokens": 32, "output_tokens": 32, "cost": 0.5}}});
    let bare = json!({"error": {"message": "gone"}});
    let (chat, other) = (ProviderKind::OpenaiCompatible, ProviderKind::Openai);
    let stream = |v: &Value| (200, "text/event-stream", sse(std::slice::from_ref(v)));
    let cases = [
        (chat, stream(&empty), true),
        (chat, stream(&error), true),
        (chat, (200, "application/json", error.to_string()), true),
        (chat, stream(&bare), false),
        (other, stream(&failed), true),
    ];
    let (url, _) = serve(cases.iter().map(|c| c.1.clone()).collect()).await;
    for (n, (kind, _, told)) in cases.into_iter().enumerate() {
        let p = create("p", &ProviderConfig { reports_cost_usd: Some(true), ..cfg(kind, &url) }).unwrap();
        let got = Mutex::new(vec![]);
        let sink = |e| {
            if let StreamEvent::Billed { model, usage } = e {
                got.lock().unwrap().push((model, usage.cost_picousd, usage.input));
            }
        };
        assert!(p.chat(&tool_history(), &sink, &CancellationToken::new()).await.is_err(), "{n}");
        let want = if told { vec![("p/m".to_string(), Some(500_000_000_000), 32)] } else { vec![] };
        assert_eq!(*got.lock().unwrap(), want, "{n}");
    }

    // A stream that is stopped after its price came.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let body =
        sse(&[json!({"choices": [{"index": 0, "delta": {"content": "half"}}], "usage": billed(json!(0.5), false)})]);
    let open = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut b = [0; 4096];
        let _ = s.read(&mut b).await.unwrap();
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n";
        s.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
        // Kept open until the test ends.
        std::future::pending::<()>().await;
    });
    let p = create("p", &ProviderConfig { reports_cost_usd: Some(true), ..cfg(chat, &url) }).unwrap();
    let (cancel, got) = (CancellationToken::new(), Mutex::new(vec![]));
    let sink = |e| match e {
        StreamEvent::Text(_) => cancel.cancel(),
        StreamEvent::Billed { usage, .. } => got.lock().unwrap().push(usage.cost_picousd),
        _ => {}
    };
    assert!(matches!(p.chat(&tool_history(), &sink, &cancel).await, Err(ProviderError::Cancelled)));
    assert_eq!(*got.lock().unwrap(), [Some(500_000_000_000)]);
    open.abort();
}

fn effort_error(status: u16, field: &str, code: &str) -> (u16, &'static str, String) {
    (
        status,
        "application/json",
        json!({"error":{
            "code":code, "type":"invalid_request_error", "param":field, "message":"Rejected"
        }})
        .to_string(),
    )
}

fn chat_done() -> (u16, &'static str, String) {
    (200, "application/json", json!({"choices":[{"message":{"content":"done"},"finish_reason":"stop"}]}).to_string())
}

#[tokio::test]
async fn effort_defaults_to_medium_only_on_recognized_models_in_each_wire_format() {
    for (kind, model, path) in [
        (ProviderKind::OpenaiCompatible, "gpt-5.2", "/reasoning_effort"),
        (ProviderKind::Openai, "o3-mini", "/reasoning/effort"),
        (ProviderKind::Anthropic, "claude-sonnet-4-6", "/output_config/effort"),
    ] {
        let refusal = || effort_error(400, "other", "unsupported_value");
        let (url, seen) = serve(vec![refusal(), refusal()]).await;
        let p = create("test", &cfg(kind, &url)).unwrap();
        for id in [model, "unknown"] {
            let req = ChatRequest { model: id.to_owned(), ..tool_history() };
            assert!(p.chat(&req, &|_| {}, &CancellationToken::new()).await.is_err());
        }
        let sent = seen.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["body"].pointer(path), Some(&json!("medium")), "{kind:?}");
        assert!(sent[1]["body"].pointer(path).is_none());
    }
}

#[tokio::test]
async fn effort_retries_only_lower_values_with_the_same_messages() {
    let unsupported = |status| effort_error(status, "reasoning_effort", "unsupported_value");
    let (url, seen) = serve(vec![unsupported(400), unsupported(422), unsupported(400), chat_done()]).await;
    let mut c = cfg(ProviderKind::OpenaiCompatible, &url);
    c.extra_body.insert("reasoning_effort".into(), json!("xhigh"));
    let p = create("local", &c).unwrap();
    let r = p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await.unwrap();
    assert_eq!(r.text, "done");
    let sent = seen.lock().unwrap();
    assert_eq!(sent.len(), 4);
    for (wire, level) in sent.iter().zip(["xhigh", "high", "medium", "low"]) {
        let mut expected = sent[0]["body"].clone();
        expected["reasoning_effort"] = json!(level);
        assert_eq!(wire["body"], expected);
    }
}

#[tokio::test]
async fn effort_preserves_nested_options_and_accepts_an_anthropic_validation_error() {
    let (url,seen) = serve(vec![
        (400,"application/json",json!({"error":{"type":"invalid_request_error","message":"output_config.effort: 'xhigh' is not supported for this model"}}).to_string()),
        (200,"application/json",json!({"type":"message","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}).to_string()),
    ]).await;
    let mut c = cfg(ProviderKind::Anthropic, &url);
    c.supports_streaming = false;
    c.extra_body.insert("output_config".into(), json!({"effort":"xhigh","other":"keep"}));
    let p = create("a", &c).unwrap();
    p.chat(&tool_history(), &|_| {}, &CancellationToken::new()).await.unwrap();
    let sent = seen.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["body"]["output_config"], json!({"effort":"high","other":"keep"}));
}

#[tokio::test]
async fn effort_session_choice_beats_provider_level_without_mutating_other_requests() {
    let ok = || {
        (
            200,
            "text/event-stream",
            sse(&[json!({"type":"response.completed","response":{"status":"completed","output":[]}})]),
        )
    };
    let (url, seen) = serve(vec![effort_error(422, "reasoning.effort", "invalid_value"), ok(), ok(), ok()]).await;
    let mut c = cfg(ProviderKind::Openai, &url);
    c.extra_body.insert("reasoning".into(), json!({"effort":"max","summary":"auto"}));
    let p = create("o", &c).unwrap();
    let got = Mutex::new(Vec::new());
    let req = ChatRequest { effort: Some("medium".into()), ..tool_history() };
    let sink = |e| {
        if let StreamEvent::EffortLowered { from, to } = e {
            got.lock().unwrap().push((from, to));
        }
    };
    p.chat(&req, &sink, &CancellationToken::new()).await.unwrap();
    p.chat(&tool_history(), &sink, &CancellationToken::new()).await.unwrap();
    c.supports_effort = Some(false);
    create("off", &c).unwrap().chat(&req, &sink, &CancellationToken::new()).await.unwrap();
    assert_eq!(*got.lock().unwrap(), [("medium".to_owned(), "low".to_owned())]);
    let sent = seen.lock().unwrap();
    assert_eq!(sent.len(), 4);
    for (wire, level) in sent.iter().zip(["medium", "low", "max"]) {
        assert_eq!(wire["body"]["reasoning"], json!({"effort":level,"summary":"auto"}));
    }
    assert_eq!(sent[3]["body"]["reasoning"], json!({"summary":"auto"}));
}

#[tokio::test]
async fn effort_does_not_resend_for_other_errors_or_after_streaming() {
    let decline = |message: &str| {
        (400, "application/json", json!({"error":{"type":"invalid_request_error","message":message}}).to_string())
    };
    for error in [
        effort_error(400, "reasoning_effort", "unsupported_parameter"),
        effort_error(400, "temperature", "unsupported_value"),
        effort_error(401, "reasoning_effort", "unsupported_value"),
        effort_error(403, "reasoning_effort", "unsupported_value"),
        effort_error(408, "reasoning_effort", "unsupported_value"),
        effort_error(429, "reasoning_effort", "unsupported_value"),
        effort_error(503, "reasoning_effort", "unsupported_value"),
        decline("reasoning_effort is not supported by the medium model"),
        decline("Other option not supported. The reasoning_effort value is medium."),
        (
            200,
            "text/event-stream",
            sse(&[
                json!({"choices":[{"delta":{"content":"partial"}}]}),
                json!({"error":{"code":"unsupported_value","param":"reasoning_effort"}}),
            ]),
        ),
    ] {
        let (url, seen) = serve(vec![error, chat_done()]).await;
        let mut c = cfg(ProviderKind::OpenaiCompatible, &url);
        c.supports_effort = Some(true);
        let p = create("local", &c).unwrap();
        let sink = |e| assert!(!matches!(e, StreamEvent::EffortLowered { .. }));
        assert!(p.chat(&tool_history(), &sink, &CancellationToken::new()).await.is_err());
        let sent = seen.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["body"]["reasoning_effort"], "medium");
    }
}

#[tokio::test]
async fn effort_stops_at_low_and_respects_cancellation_between_attempts() {
    for level in ["low", "xhigh"] {
        let (url, seen) = serve(vec![effort_error(400, "reasoning_effort", "unsupported_value"), chat_done()]).await;
        let mut c = cfg(ProviderKind::OpenaiCompatible, &url);
        c.supports_effort = Some(true);
        let p = create("proxy", &c).unwrap();
        let cancel = CancellationToken::new();
        let req = ChatRequest { effort: Some(level.into()), ..tool_history() };
        let err = p
            .chat(
                &req,
                &|e| {
                    if matches!(e, StreamEvent::EffortLowered { .. }) {
                        cancel.cancel()
                    }
                },
                &cancel,
            )
            .await
            .unwrap_err();
        assert_eq!(matches!(err, ProviderError::Cancelled), level == "xhigh");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
