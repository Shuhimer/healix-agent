//! Keeps one host's data current: a snapshot, then only changes.
use crate::model::Update;
use async_trait::async_trait;
use healix_client::transport::{ConnectError, Connector};
use healix_client::{Feed, Filter, Link};
use healix_platform::ipc::Stream;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

/// Lets only so many hosts connect at the same time.
pub struct Limited {
    pub inner: Arc<dyn Connector>,
    pub slots: Arc<Semaphore>,
}
#[async_trait]
impl Connector for Limited {
    async fn open(&self) -> Result<Stream, ConnectError> {
        let _slot = self.slots.acquire().await;
        self.inner.open().await
    }
    fn transport(&self) -> &'static str {
        self.inner.transport()
    }
    fn endpoint(&self) -> String {
        self.inner.endpoint()
    }
    fn notice(&self) -> Option<String> {
        self.inner.notice()
    }
}

/// Snapshots that correct whatever events could not express.
const CHECK_EVERY: u32 = 12;

/// Feeds `tx` until the link is closed. A full channel slows this host's
/// stream down; the daemon keeps what was not yet delivered.
pub async fn run(
    host: String,
    link: Arc<Link>,
    tx: mpsc::Sender<(String, Update)>,
    refresh: Duration,
    resync: Arc<Notify>,
    stop: CancellationToken,
) {
    let work = async {
        let mut state = link.watch_state();
        let send = |u: Update| tx.send((host.clone(), u));
        let mut fresh = true;
        loop {
            loop {
                let s = state.borrow_and_update().clone();
                let live = s.is_live();
                send(Update::State(s)).await.ok()?;
                if live {
                    break;
                }
                state.changed().await.ok()?;
            }
            for n in link.take_notices() {
                send(Update::Notice(n)).await.ok()?;
            }
            let snap = match link.get("daemon.snapshot", json!({"tasks": 5000})).await {
                Ok(v) => v,
                Err(e) => {
                    send(Update::Problem(e.message)).await.ok()?;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
            };
            let seq = snap["seq"].as_i64().unwrap_or(0);
            send(Update::Snapshot(Box::new(link.hello()), snap)).await.ok()?;
            // Text of conversations and command output stay where they are.
            let f = Filter { exclude: vec!["message.delta".into(), "tool.output".into()], ..Default::default() };
            if std::mem::take(&mut fresh)
                && let Ok(v) = link.get("event.query", json!({"filter": f, "before": seq + 1, "limit": 200})).await
            {
                send(Update::History(serde_json::from_value(v).unwrap_or_default())).await.ok()?;
            }
            let mut feed = link.feed(f, seq);
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + refresh, refresh);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut n = 0;
            loop {
                tokio::select! {
                    f = feed.recv() => match f {
                        Some(Feed::Event(e)) => send(Update::Event(e)).await.ok()?,
                        Some(Feed::Interrupted(_)) => {}
                        Some(Feed::Resumed | Feed::Ended(_)) | None => break,
                    },
                    c = state.changed() => {
                        c.ok()?;
                        let s = state.borrow_and_update().clone();
                        send(Update::State(s)).await.ok()?;
                    }
                    _ = resync.notified() => break,
                    _ = tick.tick(), if link.state().is_live() => {
                        n += 1;
                        if n == CHECK_EVERY {
                            break;
                        }
                        match tokio::time::timeout(refresh * 2, link.get("resource.snapshot", json!({}))).await {
                            Ok(Ok(v)) => send(Update::Resources(v)).await.ok()?,
                            Ok(Err(e)) => send(Update::Problem(e.message)).await.ok()?,
                            Err(_) => {}
                        }
                    }
                }
            }
        }
        #[allow(unreachable_code)]
        Some(())
    };
    tokio::select! { _ = work => {}, _ = stop.cancelled() => {} }
}
