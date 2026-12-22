//! One connection. Any number of requests and subscriptions share it.
use crate::proto::*;
use healix_platform::ipc::Stream;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// Events held for a subscriber that does not keep up. Beyond this the
/// subscription ends, and can be resumed from the last event seen because the
/// server stores events.
const SUB_BUFFER: usize = 4096;

type Pending = HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>;

pub struct Client {
    out: mpsc::Sender<String>,
    pending: Mutex<Pending>,
    subs: Mutex<HashMap<String, mpsc::Sender<Event>>>,
    next: AtomicU64,
    closed: CancellationToken,
    pub hello: Hello,
}

/// Ends (`None`) when the connection is lost or the subscriber fell behind.
pub struct Subscription {
    pub id: String,
    rx: mpsc::Receiver<Event>,
}
impl Subscription {
    pub async fn next(&mut self) -> Option<Event> {
        self.rx.recv().await
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// How a client introduces itself.
#[derive(Debug, Clone)]
pub struct Identity {
    /// Stays the same when the client reconnects.
    pub id: String,
    pub name: String,
    pub role: Role,
}
impl Identity {
    pub fn new(name: &str, role: Role) -> Self {
        Self { id: healix_core::new_id("cli"), name: name.into(), role }
    }
}

impl Client {
    /// Take over a stream and introduce this client.
    pub async fn start(stream: Stream, me: &Identity, limit: Duration) -> Result<Arc<Self>, RpcError> {
        let (r, mut w) = tokio::io::split(stream);
        let (out, mut rx) = mpsc::channel::<String>(256);
        let closed = CancellationToken::new();
        let done = closed.clone();
        tokio::spawn(async move {
            while let Some(mut line) = tokio::select! { l = rx.recv() => l, _ = done.cancelled() => None } {
                line.push('\n');
                let send = async {
                    w.write_all(line.as_bytes()).await?;
                    w.flush().await
                };
                if tokio::select! { r = send => r.is_err(), _ = done.cancelled() => true } {
                    break;
                }
            }
            done.cancel();
            let _ = w.shutdown().await;
        });
        let mut c = Self {
            out,
            pending: Default::default(),
            subs: Default::default(),
            next: AtomicU64::new(1),
            closed,
            hello: Hello::default(),
        };
        let mut r = BufReader::new(r);
        let params = json!({"protocol": PROTOCOL, "protocol_min": PROTOCOL_MIN, "role": me.role,
            "client": {"id": me.id, "name": me.name, "version": healix_core::brand::VERSION}});
        let _ = c.out.send(request(0, "hello", &params)).await;
        let answer = tokio::time::timeout(limit, read_frame(&mut r)).await;
        let line = match answer {
            Ok(Ok(Some(l))) => l,
            Ok(Ok(None)) => return Err(RpcError::lost()),
            Ok(Err(e)) => return Err(RpcError::new(code::INCOMPATIBLE, e.to_string())),
            Err(_) => return Err(RpcError::new(code::LOST, "the server did not answer in time")),
        };
        let v: Value = serde_json::from_str(&line)
            .map_err(|_| RpcError::new(code::INCOMPATIBLE, "the other side does not speak this protocol"))?;
        if let Ok(e) = serde_json::from_value::<RpcError>(v["error"].clone()) {
            return Err(e);
        }
        c.hello = serde_json::from_value(v["result"].clone())
            .map_err(|e| RpcError::new(code::INCOMPATIBLE, format!("unexpected greeting: {e}")))?;
        let c = Arc::new(c);
        let me = Arc::downgrade(&c);
        let done = c.closed.clone();
        tokio::spawn(async move {
            loop {
                let line = tokio::select! { l = read_frame(&mut r) => l, _ = done.cancelled() => break };
                let (Ok(Some(line)), Some(c)) = (line, me.upgrade()) else { break };
                c.receive(&line);
            }
            done.cancel();
            if let Some(c) = me.upgrade() {
                lock(&c.pending).clear();
                lock(&c.subs).clear();
            }
        });
        Ok(c)
    }

    fn receive(&self, line: &str) {
        let Ok(mut v) = serde_json::from_str::<Value>(line) else {
            tracing::warn!("the server sent a line that is not JSON");
            return;
        };
        if v["method"] == "event" {
            let sub = v["params"]["sub"].as_str().unwrap_or("").to_string();
            let Ok(e) = serde_json::from_value::<Event>(v["params"]["event"].take()) else { return };
            let mut subs = lock(&self.subs);
            if subs.get(&sub).is_some_and(|tx| tx.try_send(e).is_err()) {
                subs.remove(&sub);
                drop(subs);
                let _ = self.out.try_send(request(0, "event.unsubscribe", &json!({"sub": sub})));
            }
            return;
        }
        let Some(tx) = v["id"].as_u64().and_then(|id| lock(&self.pending).remove(&id)) else { return };
        let _ = tx.send(match serde_json::from_value::<RpcError>(v["error"].take()) {
            Ok(e) => Err(e),
            Err(_) => Ok(v["result"].take()),
        });
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(id, tx);
        if self.closed.is_cancelled() || self.out.send(request(id, method, &params)).await.is_err() {
            lock(&self.pending).remove(&id);
            return Err(RpcError::lost());
        }
        // Removes the entry if the caller gives up waiting.
        struct Guard<'a>(&'a Client, u64);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                lock(&self.0.pending).remove(&self.1);
            }
        }
        let _g = Guard(self, id);
        tokio::select! {
            r = rx => r.unwrap_or_else(|_| Err(RpcError::lost())),
            _ = self.closed.cancelled() => Err(RpcError::lost()),
        }
    }

    /// Receive events after `after`, first stored ones, then live ones.
    pub async fn subscribe(&self, filter: &Filter, after: i64) -> Result<Subscription, RpcError> {
        let id = format!("s{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel(SUB_BUFFER);
        lock(&self.subs).insert(id.clone(), tx);
        let r = self.call("event.subscribe", json!({"sub": id, "filter": filter, "after": after})).await;
        if let Err(e) = r {
            lock(&self.subs).remove(&id);
            return Err(e);
        }
        Ok(Subscription { id, rx })
    }

    pub fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
    }
    pub async fn closed(&self) {
        self.closed.cancelled().await
    }
    pub fn close(&self) {
        self.closed.cancel();
    }
    pub fn has(&self, capability: &str) -> bool {
        self.hello.capabilities.iter().any(|c| c == capability)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}
