//! One connection. Any number of requests and subscriptions share it.
use crate::proto::*;
use healix_core::i18n::Said;
use healix_platform::ipc::Stream;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWriteExt, BufReader, ReadBuf};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// Events held for a subscriber that does not keep up. Beyond this the
/// subscription ends, and can be resumed from the last event seen because the
/// server stores events.
const SUB_BUFFER: usize = 4096;

/// Longer requests are written in parts of this size, so that one can see
/// whether a slow line still takes them.
pub(crate) const PART: usize = 64 * 1024;

/// What the line has carried: how far the writing of long requests has come,
/// and all that has arrived.
#[derive(Default)]
struct Traffic {
    /// Bytes of answers and events, also of one that is not complete.
    received: AtomicU64,
    /// Parts that the line has taken.
    parts: AtomicU64,
    /// One is being written.
    writing: AtomicBool,
    /// Long requests without an answer.
    open: AtomicU64,
}

/// Counts what arrives.
struct Counted<R>(R, Arc<Traffic>);
impl<R: AsyncRead + Unpin> AsyncRead for Counted<R> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.0).poll_read(cx, buf);
        self.1.received.fetch_add((buf.filled().len() - before) as u64, Ordering::Relaxed);
        r
    }
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>;

pub struct Client {
    out: mpsc::Sender<String>,
    pending: Mutex<Pending>,
    subs: Mutex<HashMap<String, mpsc::Sender<Event>>>,
    next: AtomicU64,
    closed: CancellationToken,
    traffic: Arc<Traffic>,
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
        let traffic = Arc::new(Traffic::default());
        let up = traffic.clone();
        tokio::spawn(async move {
            while let Some(mut line) = tokio::select! { l = rx.recv() => l, _ = done.cancelled() => None } {
                line.push('\n');
                let long = line.len() > PART;
                up.writing.store(long, Ordering::Relaxed);
                let send = async {
                    for part in line.as_bytes().chunks(PART) {
                        w.write_all(part).await?;
                        up.parts.fetch_add(long.into(), Ordering::Relaxed);
                    }
                    w.flush().await?;
                    up.writing.store(false, Ordering::Relaxed);
                    Ok::<_, std::io::Error>(())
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
            traffic: traffic.clone(),
            hello: Hello::default(),
        };
        let mut r = BufReader::new(Counted(r, traffic));
        let params = json!({"protocol": PROTOCOL, "protocol_min": PROTOCOL_MIN, "role": me.role,
            "client": {"id": me.id, "name": me.name, "version": healix_core::brand::VERSION}});
        let _ = c.out.send(request(0, "hello", &params)).await;
        let answer = tokio::time::timeout(limit, read_frame(&mut r)).await;
        let line = match answer {
            Ok(Ok(Some(l))) => l,
            Ok(Ok(None)) => return Err(RpcError::lost()),
            Ok(Err(e)) => return Err(RpcError::new(code::INCOMPATIBLE, e.to_string())),
            Err(_) => return Err(RpcError::said(code::LOST, Said::new("e.no_answer_in_time"))),
        };
        let v: Value = serde_json::from_str(&line)
            .map_err(|_| RpcError::said(code::INCOMPATIBLE, Said::new("e.not_this_protocol")))?;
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
        let line = request(id, method, &params);
        // Counts it as open until there is an answer or nobody waits any more.
        struct Open<'a>(&'a AtomicU64, u64);
        impl Drop for Open<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(self.1, Ordering::Relaxed);
            }
        }
        let long = u64::from(line.len() > PART);
        self.traffic.open.fetch_add(long, Ordering::Relaxed);
        let _open = Open(&self.traffic.open, long);
        if self.closed.is_cancelled() || self.out.send(line).await.is_err() {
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
        self.subscribe_with_batch(filter, after, false).await
    }

    pub(crate) async fn subscribe_with_batch(
        &self,
        filter: &Filter,
        after: i64,
        batch: bool,
    ) -> Result<Subscription, RpcError> {
        let id = format!("s{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel(SUB_BUFFER);
        lock(&self.subs).insert(id.clone(), tx);
        let mut params = json!({"sub": id, "filter": filter, "after": after});
        if batch {
            params["batch_previews"] = json!(true);
        }
        let r = self.call("event.subscribe", params).await;
        if let Err(e) = r {
            lock(&self.subs).remove(&id);
            return Err(e);
        }
        Ok(Subscription { id, rx })
    }

    /// A number that grows as long as the line takes parts of long requests or
    /// brings anything, and whether it has all of a long request whose answer
    /// is still to come.
    pub(crate) fn moved(&self) -> (u64, bool) {
        let (t, r) = (&self.traffic, Ordering::Relaxed);
        (t.parts.load(r) + t.received.load(r), t.open.load(r) > 0 && !t.writing.load(r))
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
