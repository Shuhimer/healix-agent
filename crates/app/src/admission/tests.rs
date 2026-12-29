use super::*;
use healix_client::client::Identity;
use healix_client::proto::{Hello, read_frame, response};
use healix_client::{ConnectError, Connector, LinkOptions, Role};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;

/// Drop the first connection after the prompt arrives and before any receipt.
/// The next connection can read the task, or only a misleading suffix match.
struct Broken {
    seen: Arc<Mutex<Vec<Value>>>,
    exact: bool,
    wrong_receipt: bool,
    sent: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl Connector for Broken {
    async fn open(&self) -> Result<healix_platform::ipc::Stream, ConnectError> {
        let (near, far) = tokio::io::duplex(8192);
        let seen = self.seen.clone();
        let exact = self.exact;
        let wrong_receipt = self.wrong_receipt;
        let sent = self.sent.clone();
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(far);
            let mut r = tokio::io::BufReader::new(r);
            while let Ok(Some(l)) = read_frame(&mut r).await {
                let v: Value = serde_json::from_str(&l).unwrap();
                let answer = match v["method"].as_str().unwrap() {
                    "hello" => json!(Hello::default()),
                    "task.submit" => {
                        seen.lock().unwrap().push(v.clone());
                        sent.notify_one();
                        if !wrong_receipt {
                            return;
                        }
                        json!({"id":"tsk_unrelated"})
                    }
                    "task.get" => {
                        seen.lock().unwrap().push(v.clone());
                        let id = v["params"]["id"].as_str().unwrap();
                        json!({"id":if exact { id.to_owned() } else { format!("other_{id}") }})
                    }
                    "task.cancel" => {
                        seen.lock().unwrap().push(v.clone());
                        json!({})
                    }
                    _ => json!({}),
                };
                if w.write_all(format!("{}\n", response(&v["id"], Ok(answer))).as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        Ok(Box::new(near))
    }

    fn transport(&self) -> &'static str {
        "memory"
    }

    fn endpoint(&self) -> String {
        String::new()
    }
}

#[tokio::test]
async fn a_lost_receipt_only_retries_reads_and_requires_an_exact_task() {
    for exact in [true, false] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let line = Arc::new(Broken { seen: seen.clone(), exact, wrong_receipt: false, sent: Default::default() });
        let opts = LinkOptions::new(Identity::new("test", Role::Operator));
        let link = Link::connect(line, opts).await.unwrap();
        let result = submit(&link, Lang::En, json!({"session":"check","prompt":"private prompt"})).await;
        link.close();
        let calls = seen.lock().unwrap();
        let task = submitted_task(calls[0]["params"]["request_id"].as_str().unwrap());
        assert!((2..=6).contains(&calls.len()), "{calls:?}");
        assert!(calls[1..].iter().all(|v| v["method"] == "task.get" && v["params"] == json!({"id":task})));
        if exact {
            assert_eq!(result.unwrap()["id"], task);
        } else {
            let err = result.unwrap_err().downcast::<Exit>().unwrap();
            assert_eq!(err.0, exit::UNREACHABLE);
            assert!(err.1.contains(&task) && !err.1.contains("private prompt"));
        }
    }
}

#[tokio::test]
async fn interrupt_waits_for_the_receipt_before_requesting_cancellation() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(tokio::sync::Notify::new());
    let line = Arc::new(Broken { seen: seen.clone(), exact: true, wrong_receipt: false, sent: sent.clone() });
    let opts = LinkOptions::new(Identity::new("test", Role::Operator));
    let link = Link::connect(line, opts).await.unwrap();
    let result = submit_until(&link, Lang::En, json!({"session":"check","prompt":"hello"}), || sent.notified()).await;
    link.close();
    let calls = seen.lock().unwrap();
    assert_eq!(calls.iter().map(|c| &c["method"]).collect::<Vec<_>>(), ["task.submit", "task.get", "task.cancel"]);
    assert_eq!(calls[2]["params"]["id"], calls[1]["params"]["id"]);
    let err = result.unwrap_err().downcast::<Exit>().unwrap();
    assert_eq!(err.0, exit::INTERRUPTED);
    assert!(err.1.contains("Cancellation requested"));
}

#[tokio::test]
async fn a_mismatched_receipt_cannot_redirect_the_event_stream() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let line = Arc::new(Broken { seen: seen.clone(), exact: false, wrong_receipt: true, sent: Default::default() });
    let opts = LinkOptions::new(Identity::new("test", Role::Operator));
    let link = Link::connect(line, opts).await.unwrap();
    let result = submit(&link, Lang::En, json!({"session":"check","prompt":"hello"})).await;
    link.close();
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 1);
    let task = submitted_task(calls[0]["params"]["request_id"].as_str().unwrap());
    let err = result.unwrap_err().downcast::<Exit>().unwrap();
    assert_eq!(err.0, exit::UNREACHABLE);
    assert!(err.1.contains(&task) && !err.1.contains("tsk_unrelated"));
}
