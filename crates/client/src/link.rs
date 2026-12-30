//! A connection that is kept alive: it reconnects with backoff, insists on
//! talking to the same daemon and resumes event streams where they stopped.
use crate::client::{Client, Identity, PART};
use crate::proto::*;
use crate::transport::{ConnectError, Connector, ErrorKind};
use healix_core::i18n::{self, Said};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LinkState {
    Connecting,
    /// The transport is up; the daemon has not accepted us yet.
    Authenticating,
    Connected {
        latency_ms: u64,
    },
    /// Connected, but the daemon answers late or not at all.
    Degraded,
    Reconnecting {
        attempt: u32,
        reason: String,
        retry_ms: u64,
    },
    /// Gave up; only `reconnect` tries again.
    Failed {
        kind: ErrorKind,
        reason: String,
    },
    Disconnected,
}
impl LinkState {
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Connected { .. } | Self::Degraded)
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Authenticating => "authenticating",
            Self::Connected { .. } => "connected",
            Self::Degraded => "degraded",
            Self::Reconnecting { .. } => "reconnecting",
            Self::Failed { kind: ErrorKind::Unauthorized, .. } => "unauthorized",
            Self::Failed { kind: ErrorKind::Incompatible, .. } => "incompatible",
            Self::Failed { .. } => "unavailable",
            Self::Disconnected => "disconnected",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LinkOptions {
    pub identity: Identity,
    /// Identity the daemon must have; empty accepts the first one seen.
    pub server_id: String,
    pub hello_timeout: Duration,
    pub ping_every: Duration,
    /// Failed attempts in a row before giving up; `None` keeps trying.
    pub max_attempts: Option<u32>,
    pub max_backoff: Duration,
}
impl LinkOptions {
    pub fn new(identity: Identity) -> Self {
        Self {
            identity,
            server_id: String::new(),
            hello_timeout: Duration::from_secs(15),
            ping_every: Duration::from_secs(15),
            max_attempts: Some(12),
            max_backoff: Duration::from_secs(30),
        }
    }
}

/// An item of a resumable event stream.
#[derive(Debug, Clone, PartialEq)]
pub enum Feed {
    Event(Event),
    /// The connection is gone; missed events will follow after `Resumed`.
    Interrupted(String),
    Resumed,
    /// The link gave up.
    Ended(String),
}

/// Pings in a row without an answer that end a connection.
const MISSED: u32 = 3;
/// The same while a long request is on its way through the buffers of the
/// system and of SSH, where nobody sees whether it moves.
const MISSED_IN_TRANSIT: u32 = 8;
/// How often a long request is sent before the link gives it up.
const LONG_TRIES: u32 = 3;
/// The same for any request, when each connection is soon lost over it: its
/// answer may be what the line or this side does not stand.
const LOST_TRIES: u32 = 5;
/// A request that had been open for so long begins to count anew.
const ENDURED: Duration = Duration::from_secs(600);
/// A connection that stood for so long was a good one.
const LASTED: Duration = Duration::from_secs(30);

pub struct Link {
    connector: Arc<dyn Connector>,
    opts: LinkOptions,
    current: watch::Sender<Option<Arc<Client>>>,
    state: watch::Sender<LinkState>,
    expected: Mutex<String>,
    hello: Mutex<Hello>,
    notices: Mutex<Vec<String>>,
    wake: Notify,
    stop: CancellationToken,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Link {
    /// Start connecting in the background.
    pub fn spawn(connector: Arc<dyn Connector>, opts: LinkOptions) -> Arc<Self> {
        let link = Arc::new(Self {
            expected: Mutex::new(opts.server_id.clone()),
            connector,
            opts,
            current: watch::channel(None).0,
            state: watch::channel(LinkState::Connecting).0,
            hello: Default::default(),
            notices: Default::default(),
            wake: Notify::new(),
            stop: CancellationToken::new(),
        });
        tokio::spawn(link.clone().maintain());
        link
    }

    /// Connect now, and fail if that is not possible.
    pub async fn connect(connector: Arc<dyn Connector>, mut opts: LinkOptions) -> Result<Arc<Self>, ConnectError> {
        let first = Self::open(&*connector, &opts, &opts.server_id).await?;
        opts.server_id = first.hello.server_id.clone();
        let link = Arc::new(Self {
            expected: Mutex::new(opts.server_id.clone()),
            hello: Mutex::new(first.hello.clone()),
            connector,
            opts,
            state: watch::channel(LinkState::Connected { latency_ms: 0 }).0,
            current: watch::channel(Some(first)).0,
            notices: Default::default(),
            wake: Notify::new(),
            stop: CancellationToken::new(),
        });
        tokio::spawn(link.clone().maintain());
        Ok(link)
    }

    async fn open(c: &dyn Connector, o: &LinkOptions, expected: &str) -> Result<Arc<Client>, ConnectError> {
        let stream = c.open().await?;
        Self::greet(stream, o, expected).await
    }
    async fn greet(
        stream: healix_platform::ipc::Stream,
        o: &LinkOptions,
        expected: &str,
    ) -> Result<Arc<Client>, ConnectError> {
        let client = Client::start(stream, &o.identity, o.hello_timeout).await.map_err(|e| {
            let kind = match e.code {
                code::INCOMPATIBLE => ErrorKind::Incompatible,
                code::DENIED => ErrorKind::Unauthorized,
                _ => ErrorKind::Unavailable,
            };
            ConnectError { kind, message: e.message, data: e.data }
        })?;
        if !expected.is_empty() && client.hello.server_id != expected {
            let m = Said::new("e.different_daemon")
                .with("found", client.hello.server_id.clone())
                .with("expected", expected.to_string());
            return Err(ConnectError::said(ErrorKind::Identity, m));
        }
        Ok(client)
    }

    fn set(&self, s: LinkState) {
        self.state.send_if_modified(|old| {
            let changed = *old != s;
            *old = s;
            changed
        });
    }

    async fn maintain(self: Arc<Self>) {
        let mut attempt = 0;
        // Connections in a row that did not last.
        let mut brief = 0;
        while !self.stop.is_cancelled() {
            let client = self.current.borrow().clone();
            let reason = match client {
                // Also one that has ended already: it counts as brief.
                Some(c) => {
                    let began = tokio::time::Instant::now();
                    self.watch(&c).await;
                    c.close();
                    self.current.send_replace(None);
                    if self.stop.is_cancelled() {
                        break;
                    }
                    // Immediately, then with growing delays, also if it is the
                    // daemon that greets and hangs up.
                    brief = if began.elapsed() < LASTED { brief + 1 } else { 1 };
                    let lost = ConnectError {
                        kind: ErrorKind::Unavailable,
                        message: "connection lost".into(),
                        data: Value::Null,
                    };
                    if brief == 1 {
                        // Failures count for one outage, not for all of them.
                        attempt = 0;
                        self.set(LinkState::Reconnecting { attempt: 1, reason: lost.message, retry_ms: 0 });
                        continue;
                    }
                    attempt = brief - 2;
                    lost
                }
                None => {
                    if attempt == 0 && !matches!(*self.state.borrow(), LinkState::Reconnecting { .. }) {
                        self.set(LinkState::Connecting);
                    }
                    let expected = lock(&self.expected).clone();
                    let r = tokio::select! {
                        r = async {
                            let stream = self.connector.open().await?;
                            self.set(LinkState::Authenticating);
                            Self::greet(stream, &self.opts, &expected).await
                        } => r,
                        _ = self.stop.cancelled() => break,
                    };
                    match r {
                        Ok(c) => {
                            if let Some(n) = self.connector.notice() {
                                self.note(n);
                            }
                            *lock(&self.expected) = c.hello.server_id.clone();
                            *lock(&self.hello) = c.hello.clone();
                            self.current.send_replace(Some(c));
                            self.set(LinkState::Connected { latency_ms: 0 });
                            continue;
                        }
                        Err(e) => e,
                    }
                }
            };
            attempt += 1;
            let give_up = !reason.transient() || self.opts.max_attempts.is_some_and(|m| attempt >= m);
            if give_up {
                self.set(LinkState::Failed { kind: reason.kind, reason: reason.text(i18n::screen()) });
                (attempt, brief) = (0, 0);
                tokio::select! { _ = self.wake.notified() => self.set(LinkState::Connecting), _ = self.stop.cancelled() => break }
                continue;
            }
            let delay = backoff(attempt, self.opts.max_backoff);
            self.set(LinkState::Reconnecting {
                attempt,
                reason: reason.text(i18n::screen()),
                retry_ms: delay.as_millis() as u64,
            });
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = self.wake.notified() => (attempt, brief) = (0, 0),
                _ = self.stop.cancelled() => break,
            }
        }
        self.current.send_replace(None);
        self.set(LinkState::Disconnected);
    }

    /// Measure latency until the connection ends or stops answering.
    async fn watch(&self, c: &Arc<Client>) {
        let (mut missed, mut seen) = (0, c.moved().0);
        loop {
            let t = tokio::time::Instant::now();
            let ping =
                tokio::time::timeout(self.opts.ping_every.max(Duration::from_secs(5)), c.call("ping", json!({})));
            let r = tokio::select! { r = ping => r, _ = self.stop.cancelled() => return, _ = c.closed() => return };
            match r {
                Ok(Ok(_)) => {
                    (missed, seen) = (0, c.moved().0);
                    self.set(LinkState::Connected { latency_ms: t.elapsed().as_millis() as u64 });
                }
                Ok(Err(_)) => return,
                Err(_) => {
                    // A ping waits behind a long request, and its answer behind
                    // another. As long as anything moves, the line is slow and
                    // not dead.
                    let (now, in_transit) = c.moved();
                    missed = if now == seen { missed + 1 } else { 0 };
                    seen = now;
                    self.set(LinkState::Degraded);
                    if missed >= if in_transit { MISSED_IN_TRANSIT } else { MISSED } {
                        return;
                    }
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(self.opts.ping_every) => {}
                _ = c.closed() => return,
                _ = self.stop.cancelled() => return,
            }
        }
    }

    fn note(&self, n: String) {
        let mut v = lock(&self.notices);
        if v.len() < 20 {
            v.push(n);
        }
    }
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.notices))
    }

    pub fn state(&self) -> LinkState {
        self.state.borrow().clone()
    }
    pub fn watch_state(&self) -> watch::Receiver<LinkState> {
        self.state.subscribe()
    }
    pub fn hello(&self) -> Hello {
        lock(&self.hello).clone()
    }
    pub fn connector(&self) -> &Arc<dyn Connector> {
        &self.connector
    }
    pub fn client_id(&self) -> &str {
        &self.opts.identity.id
    }
    /// The live connection, without waiting for one.
    pub fn live(&self) -> Option<Arc<Client>> {
        self.current.borrow().clone().filter(|c| !c.is_closed())
    }
    /// Try again now, also after giving up.
    pub fn reconnect(&self) {
        if let Some(c) = self.live() {
            c.close();
        }
        self.wake.notify_one();
    }
    pub fn close(&self) {
        self.stop.cancel();
    }

    async fn client(&self) -> Result<Arc<Client>, RpcError> {
        let mut cur = self.current.subscribe();
        let mut st = self.state.subscribe();
        loop {
            if let Some(c) = cur.borrow_and_update().clone().filter(|c| !c.is_closed()) {
                return Ok(c);
            }
            if let LinkState::Failed { reason, .. } = &*st.borrow_and_update() {
                return Err(RpcError::new(code::LOST, reason.clone()));
            }
            tokio::select! {
                _ = cur.changed() => {}
                _ = st.changed() => {}
                _ = self.stop.cancelled() => return Err(RpcError::new(code::LOST, "disconnected")),
            }
        }
    }

    /// Read something. Repeated on a new connection if the old one is lost, but
    /// only a few times: the request or its answer may be what ends it.
    pub async fn get(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let mut lost = 0;
        loop {
            let c = self.client().await?;
            let began = tokio::time::Instant::now();
            match c.call(method, params.clone()).await {
                Err(e) if e.code == code::LOST => {
                    // One that went on for long was not lost over this.
                    lost = if began.elapsed() < ENDURED { lost + 1 } else { 1 };
                    if lost >= LONG_TRIES {
                        let size = params.to_string().len();
                        if size > PART {
                            let mb = format!("{:.1}", size as f64 / 1e6);
                            let m = format!("the connection was lost {lost} times while {mb} MB were being sent");
                            return Err(RpcError { data: json!({"mb": mb}), ..RpcError::new(code::UNSENT, m) });
                        }
                    }
                    if lost >= LOST_TRIES {
                        let said = Said::new("e.the_connection_was_lost_each_time")
                            .with("method", method)
                            .with("count", lost.to_string());
                        return Err(RpcError::said(code::LOST, said));
                    }
                    tokio::task::yield_now().await;
                }
                r => return r,
            }
        }
    }

    /// Expand a task preview only where the caller will use the whole answer.
    pub async fn complete_result(&self, mut task: Value) -> Result<Value, RpcError> {
        // Older summaries retain 4,000 bytes plus a marker when shortened.
        let cut = task["result_truncated"]
            .as_bool()
            .unwrap_or_else(|| task["result"].as_str().is_some_and(|s| s.len() > 4000));
        if cut {
            if !self.hello().capabilities.iter().any(|c| c == "task.result") {
                return Err(RpcError::said(
                    code::INCOMPATIBLE,
                    Said::new("e.result_short").with("id", task["id"].as_str().unwrap_or("")),
                ));
            }
            let mut full = String::new();
            let mut total = None;
            let invalid = || RpcError::said(code::INVALID, Said::new("e.result_page"));
            loop {
                let params = json!({"id":task["id"],"attempt":task["attempt"],"offset":full.len()});
                let page: TaskResultPage =
                    serde_json::from_value(self.get("task.result", params).await?).map_err(|_| invalid())?;
                if page.text.is_empty()
                    || *total.get_or_insert(page.total) != page.total
                    || (full.len() + page.text.len()) as u64 > page.total
                {
                    return Err(invalid());
                }
                full.push_str(&page.text);
                if full.len() as u64 == page.total {
                    task["result"] = Value::String(full);
                    break;
                }
            }
        }
        task["result_truncated"] = json!(false);
        Ok(task)
    }

    /// A whole conversation, in several answers if the daemon can: one alone
    /// may be larger than a line of the protocol.
    pub async fn export(&self, session: &str) -> Result<Value, RpcError> {
        self.client().await?;
        if !self.hello().capabilities.iter().any(|c| c == "session.export_pages") {
            return self.get("session.export", json!({"session": session})).await;
        }
        let mut p = json!({"session": session, "pages": true});
        let mut all = Value::Null;
        loop {
            let mut v = self.get("session.export", p.clone()).await?;
            let next = v.as_object_mut().and_then(|o| o.remove("next")).unwrap_or_default();
            if all.is_null() {
                // A name may change hands before the next page.
                p["session"] = v["session"]["id"].clone();
                all = v;
            } else {
                for k in ["messages", "tool_executions"] {
                    if let (Some(to), Some(more)) = (all[k].as_array_mut(), v[k].as_array_mut()) {
                        to.append(more);
                    }
                }
            }
            if next.is_null() || next == p["cursor"] {
                return Ok(all);
            }
            p["cursor"] = next;
        }
    }

    /// Change something exactly once. The request carries an identifier the
    /// daemon remembers, so asking again after a lost connection returns the
    /// first result instead of repeating the change.
    pub async fn act(&self, method: &str, mut params: Value) -> Result<Value, RpcError> {
        params["request_id"] = json!(healix_core::new_id("req"));
        self.get(method, params).await
    }

    /// Like [`act`](Self::act), but only on the connection that exists now.
    /// For actions that must not happen late.
    pub async fn act_now(&self, method: &str, mut params: Value) -> Result<Value, RpcError> {
        params["request_id"] = json!(healix_core::new_id("req"));
        let c = self.live().ok_or_else(|| RpcError::new(code::LOST, "not connected"))?;
        c.call(method, params).await
    }

    /// Events after `after`, without gaps or repetition over reconnects.
    pub fn feed(self: &Arc<Self>, filter: Filter, mut after: i64) -> mpsc::Receiver<Feed> {
        let (tx, rx) = mpsc::channel(1024);
        let link = self.clone();
        tokio::spawn(async move {
            let mut interrupted = false;
            loop {
                let c = tokio::select! { c = link.client() => c, _ = tx.closed() => return };
                let c = match c {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx.send(Feed::Ended(e.text(i18n::screen()))).await;
                        return;
                    }
                };
                let batch = matches!(link.connector.transport(), "ssh" | "kubernetes" | "command");
                match c.subscribe_with_batch(&filter, after, batch).await {
                    Ok(mut sub) => {
                        if std::mem::take(&mut interrupted) && tx.send(Feed::Resumed).await.is_err() {
                            return;
                        }
                        loop {
                            let e = tokio::select! { e = sub.next() => e, _ = tx.closed() => None };
                            let Some(e) = e else { break };
                            // Without a number it could not be stored, and
                            // comes only once.
                            if e.seq > 0 {
                                if e.seq <= after {
                                    continue;
                                }
                                after = e.seq;
                            }
                            if tx.send(Feed::Event(e)).await.is_err() {
                                break;
                            }
                        }
                        if tx.is_closed() {
                            let _ = c.call("event.unsubscribe", json!({"sub": sub.id})).await;
                            return;
                        }
                        if !c.is_closed() {
                            continue; // Fell behind; read the rest from the server's store.
                        }
                    }
                    Err(e) if e.code == code::LOST => {}
                    Err(e) => {
                        let _ = tx.send(Feed::Ended(e.text(i18n::screen()))).await;
                        return;
                    }
                }
                interrupted = true;
                if tx.send(Feed::Interrupted("connection lost".into())).await.is_err() {
                    return;
                }
            }
        });
        rx
    }
}

/// Doubling delay with up to 25 % jitter.
fn backoff(attempt: u32, max: Duration) -> Duration {
    let base = Duration::from_millis(500 * (1 << attempt.saturating_sub(1).min(10))).min(max);
    base.mul_f64(rand::random_range(0.75..1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A daemon behind a line that takes so many bytes a second, and stops
    /// for good after `dies` bytes.
    struct Line {
        speed: usize,
        dies: usize,
        opened: AtomicU32,
    }
    #[async_trait::async_trait]
    impl Connector for Line {
        async fn open(&self) -> Result<healix_platform::ipc::Stream, ConnectError> {
            self.opened.fetch_add(1, Ordering::Relaxed);
            let (near, far) = tokio::io::duplex(PART);
            let (speed, dies) = (self.speed, self.dies);
            tokio::spawn(async move {
                let (mut r, mut w) = tokio::io::split(far);
                let (mut line, mut buf, mut all) = (vec![], vec![0; speed], 0);
                while let Ok(n @ 1..) = r.read(&mut buf).await {
                    all += n;
                    if all > dies {
                        std::future::pending::<()>().await;
                    }
                    tokio::time::sleep(Duration::from_secs_f64(n as f64 / speed as f64)).await;
                    line.extend_from_slice(&buf[..n]);
                    while let Some(i) = line.iter().position(|b| *b == b'\n') {
                        let v: Value = serde_json::from_slice(&line.drain(..=i).collect::<Vec<_>>()).unwrap();
                        let r = if v["method"] == "hello" { json!(Hello::default()) } else { json!({"ok": true}) };
                        w.write_all(format!("{}\n", response(&v["id"], Ok(r))).as_bytes()).await.unwrap();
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
    /// A daemon that greets, and then answers as `answers` says: with so many
    /// bytes, or by closing the connection. The line takes `speed` bytes a second.
    struct Odd {
        answers: Option<usize>,
        speed: usize,
        opened: AtomicU32,
    }
    #[async_trait::async_trait]
    impl Connector for Odd {
        async fn open(&self) -> Result<healix_platform::ipc::Stream, ConnectError> {
            self.opened.fetch_add(1, Ordering::Relaxed);
            let (near, far) = tokio::io::duplex(PART);
            let (answers, speed) = (self.answers, self.speed);
            tokio::spawn(async move {
                let (r, mut w) = tokio::io::split(far);
                let mut r = tokio::io::BufReader::new(r);
                while let Ok(Some(l)) = read_frame(&mut r).await {
                    let v: Value = serde_json::from_str(&l).unwrap();
                    let r = match (v["method"].as_str().unwrap(), answers) {
                        ("hello", _) => json!(Hello::default()),
                        ("ping", Some(_)) => json!({}),
                        (_, Some(n)) => json!("x".repeat(n)),
                        (_, None) => return,
                    };
                    let line = format!("{}\n", response(&v["id"], Ok(r)));
                    for part in line.as_bytes().chunks(speed.min(PART)) {
                        if w.write_all(part).await.is_err() {
                            return;
                        }
                        tokio::time::sleep(Duration::from_secs_f64(part.len() as f64 / speed as f64)).await;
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
    async fn odd(answers: Option<usize>, speed: usize) -> (Arc<Odd>, Arc<Link>) {
        let line = Arc::new(Odd { answers, speed, opened: Default::default() });
        let opts = LinkOptions::new(Identity::new("test", Role::Operator));
        (line.clone(), Link::connect(line, opts).await.unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn an_old_daemon_cannot_return_a_preview_as_a_complete_answer() {
        let (_, link) = odd(None, usize::MAX).await;
        let summary = |n| json!({"id":"one","result":"가".repeat(n)});
        assert_eq!(link.complete_result(summary(1333)).await.unwrap()["result_truncated"], false);
        assert_eq!(link.complete_result(summary(1340)).await.unwrap_err().code, code::INCOMPATIBLE);
    }

    /// An older daemon sends it all the same.
    #[tokio::test(start_paused = true)]
    async fn an_answer_that_is_too_large_is_not_asked_for_for_ever() {
        let (line, link) = odd(Some(MAX_FRAME), usize::MAX).await;
        let r = tokio::time::timeout(Duration::from_secs(600), link.get("session.export", json!({}))).await;
        let e = r.expect("it ends").unwrap_err();
        assert_eq!((e.code, e.data["say"].as_str()), (code::LOST, Some("e.the_connection_was_lost_each_time")), "{e}");
        assert!(line.opened.load(Ordering::Relaxed) <= LOST_TRIES + 1);
        // The link itself is not at an end.
        assert!(!matches!(link.state(), LinkState::Failed { .. }));
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_answer_is_waited_for() {
        let (line, link) = odd(Some(3_000_000), 10_000).await;
        let v = link.get("session.export", json!({})).await.unwrap();
        assert_eq!(v.as_str().unwrap().len(), 3_000_000);
        assert_eq!(line.opened.load(Ordering::Relaxed), 1, "what arrives shows that the line lives");
    }

    #[tokio::test(start_paused = true)]
    async fn a_daemon_that_hangs_up_after_the_greeting_is_not_stormed() {
        let (line, link) = odd(None, usize::MAX).await;
        // The ping of the link ends each connection.
        tokio::time::sleep(Duration::from_secs(60)).await;
        let n = line.opened.load(Ordering::Relaxed);
        assert!((3..=10).contains(&n), "{n} connections in a minute");
        assert!(matches!(link.state(), LinkState::Reconnecting { .. }), "{:?}", link.state());
        // Who waits is told when the link gives up.
        assert_eq!(link.act("task.submit", json!({})).await.unwrap_err().code, code::LOST);
        assert!(matches!(link.state(), LinkState::Failed { .. }), "{:?}", link.state());
    }

    /// A daemon on a line that is there for a minute, and then away for three
    /// attempts.
    struct Shaky(AtomicU32);
    #[async_trait::async_trait]
    impl Connector for Shaky {
        async fn open(&self) -> Result<healix_platform::ipc::Stream, ConnectError> {
            if !self.0.fetch_add(1, Ordering::Relaxed).is_multiple_of(4) {
                return Err(ConnectError { kind: ErrorKind::Unavailable, message: "away".into(), data: Value::Null });
            }
            let (near, far) = tokio::io::duplex(PART);
            tokio::spawn(tokio::time::timeout(Duration::from_secs(60), async move {
                let (r, mut w) = tokio::io::split(far);
                let mut r = tokio::io::BufReader::new(r);
                while let Ok(Some(l)) = read_frame(&mut r).await {
                    let v: Value = serde_json::from_str(&l).unwrap();
                    let r = if v["method"] == "hello" { json!(Hello::default()) } else { json!({}) };
                    let _ = w.write_all(format!("{}\n", response(&v["id"], Ok(r))).as_bytes()).await;
                }
            }));
            Ok(Box::new(near))
        }
        fn transport(&self) -> &'static str {
            "memory"
        }
        fn endpoint(&self) -> String {
            String::new()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn outages_with_good_connections_between_do_not_add_up() {
        let line = Arc::new(Shaky(Default::default()));
        let link = Link::connect(line.clone(), LinkOptions::new(Identity::new("test", Role::Operator))).await.unwrap();
        let mut state = link.watch_state();
        // Ten outages, with more failures than one may have.
        while line.0.load(Ordering::Relaxed) <= 40 {
            tokio::time::timeout(Duration::from_secs(300), state.changed()).await.expect("it goes on").unwrap();
            let s = link.state();
            assert!(!matches!(s, LinkState::Failed { .. }), "{s:?} after {:?}", line.0);
            if let LinkState::Reconnecting { attempt, .. } = s {
                assert!(attempt <= 3, "{s:?}: each outage begins anew");
            }
        }
    }

    async fn over(speed: usize, dies: usize) -> (Arc<Line>, Arc<Link>) {
        let line = Arc::new(Line { speed, dies, opened: Default::default() });
        let opts = LinkOptions::new(Identity::new("test", Role::Operator));
        (line.clone(), Link::connect(line, opts).await.unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_line_carries_a_long_request_once() {
        let (line, link) = over(4_000, usize::MAX).await;
        let t = tokio::time::Instant::now();
        let r = link.act("task.submit", json!({"data": "x".repeat(2_000_000)})).await;
        assert_eq!(r.unwrap()["ok"], true);
        assert!(t.elapsed() > Duration::from_secs(400), "{:?}", t.elapsed());
        assert_eq!(line.opened.load(Ordering::Relaxed), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_line_that_dies_is_noticed_and_a_long_request_given_up() {
        let (line, link) = over(100_000, 500_000).await;
        let e = link.act("task.submit", json!({"data": "x".repeat(2_000_000)})).await.unwrap_err();
        assert_eq!((e.code, e.data["mb"].as_str()), (code::UNSENT, Some("2.0")), "{e}");
        // The link may be up again already.
        assert!((3..=4).contains(&line.opened.load(Ordering::Relaxed)));

        // Without a long request nothing takes longer than before, also if
        // there was one.
        for upload in [0, 500_000] {
            let (line, link) = over(100_000, 500 + upload).await;
            if upload > 0 {
                link.act("task.submit", json!({"data": "x".repeat(upload)})).await.unwrap();
            }
            let mut state = link.watch_state();
            state.wait_for(|s| *s == LinkState::Degraded).await.unwrap();
            let t = tokio::time::Instant::now();
            while line.opened.load(Ordering::Relaxed) < 2 {
                state.changed().await.unwrap();
            }
            // Two more pings, of which each may take as long as the pause before.
            assert!(t.elapsed() <= Duration::from_secs(61), "{upload}: {:?}", t.elapsed());
        }
    }
}
