//! Keeps one host's data current: a snapshot, then only changes.
use crate::model::Update;
use async_trait::async_trait;
use healix_client::transport::{ConnectError, Connector};
use healix_client::{Feed, Filter, Link, RpcError};
use healix_platform::ipc::Stream;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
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

/// Keep the history and supplement it with all live sessions. A newer
/// summary wins if the controller changed since the initial snapshot.
async fn live_sessions(link: &Link, snap: &mut Value, instance: &str) -> Result<(), RpcError> {
    let sessions = snap["sessions"].as_array_mut().ok_or_else(RpcError::lost)?;
    let mut positions = HashMap::new();
    for (i, row) in sessions.iter().enumerate() {
        positions.insert(row["id"].as_str().ok_or_else(RpcError::lost)?.to_owned(), i);
    }
    let mut seen = HashSet::new();
    let mut cursor = Value::Null;
    loop {
        let params = json!({"live":true,"limit":100,"cursor":cursor});
        let mut page = link.get("session.list", params).await?;
        if link.hello().instance_id != instance {
            return Err(RpcError::lost());
        }
        cursor = page["next_cursor"].take();
        let rows = page["rows"].as_array_mut().ok_or_else(RpcError::lost)?;
        if rows.is_empty() && !cursor.is_null() {
            return Err(RpcError::lost());
        }
        for row in rows.drain(..) {
            let id = row["id"].as_str().ok_or_else(RpcError::lost)?.to_owned();
            if let Some(&i) = positions.get(&id) {
                // The lightweight directory omits fields such as title,
                // labels and step that are available in recent history.
                let current = sessions[i].as_object_mut().ok_or_else(RpcError::lost)?;
                let Value::Object(fields) = row else { return Err(RpcError::lost()) };
                current.extend(fields);
            } else {
                positions.insert(id, sessions.len());
                sessions.push(row);
            }
        }
        if cursor.is_null() {
            return Ok(());
        }
        if !seen.insert(cursor.as_str().ok_or_else(RpcError::lost)?.to_owned()) {
            return Err(RpcError::lost());
        }
    }
}

/// Keep the initial event cursor until all pages have arrived. Changes
/// during the reads will be replayed on top of the assembled snapshot.
async fn snapshot(link: &Link) -> Result<Value, RpcError> {
    const LIMIT: usize = 5000;
    let hello = link.hello();
    let params = if hello.capabilities.iter().any(|c| c == "snapshot.task_pages") {
        json!({"tasks":LIMIT, "task_summaries":true})
    } else {
        // Older daemons return prompt and result text for every task.
        json!({"tasks":500})
    };
    let mut snap = link.get("daemon.snapshot", params).await?;
    if hello.capabilities.iter().any(|c| c == "live_sessions") {
        live_sessions(link, &mut snap, &hello.instance_id).await?;
    }
    let mut cursor = snap["tasks_next"].take();
    let tasks = snap["tasks"].as_array_mut().ok_or_else(RpcError::lost)?;
    while !cursor.is_null() && tasks.len() < LIMIT {
        let remaining = LIMIT - tasks.len();
        let mut page = link.get("task.page", json!({"cursor":cursor, "limit":remaining})).await?;
        cursor = page["tasks_next"].take();
        let rows = page["tasks"].as_array_mut().ok_or_else(RpcError::lost)?;
        if rows.is_empty() && !cursor.is_null() {
            return Err(RpcError::lost());
        }
        tasks.extend(rows.drain(..).take(remaining));
    }
    if link.hello().instance_id != hello.instance_id {
        return Err(RpcError::lost());
    }
    Ok(snap)
}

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
        let mut cursor: Option<(String, i64)> = None;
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
            let hello = link.hello();
            let snap = match snapshot(&link).await {
                Ok(v) => v,
                Err(e) => {
                    send(Update::Problem(e.message)).await.ok()?;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
            };
            let seq = snap["seq"].as_i64().unwrap_or(0);
            if link.hello().instance_id != hello.instance_id {
                continue;
            }
            let link_instance = hello.instance_id.clone();
            let server = hello.server_id.clone();
            let after = cursor.as_ref().filter(|(id, _)| *id == server).map(|(_, n)| *n);
            send(Update::Snapshot(Box::new(hello), snap)).await.ok()?;
            // Text of conversations and command output stay where they are.
            let f = Filter { exclude: vec!["message.delta".into(), "tool.output".into()], ..Default::default() };
            let mut start = seq;
            if after != Some(seq) {
                let history = Filter {
                    exclude: vec!["message.delta".into(), "tool.output".into(), "usage".into()],
                    ..Default::default()
                };
                let limit = after.map_or(200, |n| (seq - n).clamp(1, crate::model::EVENTS as i64));
                let query = json!({"filter": history, "before": seq.saturating_add(1), "limit": limit});
                match link.get("event.query", query).await {
                    Ok(v) => {
                        if link.hello().instance_id != link_instance {
                            continue;
                        }
                        send(Update::History(serde_json::from_value(v).unwrap_or_default())).await.ok()?;
                    }
                    Err(e) => {
                        // A large history reply may not fit in a frame. The
                        // feed can still deliver those events one at a time.
                        start = after.unwrap_or(seq).min(seq);
                        send(Update::Problem(e.message)).await.ok()?;
                    }
                }
            }
            cursor = Some((server, start));
            let mut feed = link.feed(f, start);
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + refresh, refresh);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut n = 0;
            loop {
                tokio::select! {
                    f = feed.recv() => match f {
                        Some(Feed::Event(e)) => {
                            if let Some((_, n)) = &mut cursor {
                                *n = (*n).max(e.seq);
                            }
                            if e.seq > 0 && e.seq <= seq {
                                send(Update::History(vec![e])).await.ok()?;
                            } else {
                                send(Update::Event(e)).await.ok()?;
                            }
                        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use healix_client::{LinkOptions, Role, client::Identity, proto, transport::Memory};
    use tokio::io::{AsyncWriteExt, BufReader};

    async fn daemon(live: bool, repeat: bool) -> Arc<Link> {
        let connector = Memory(Box::new(move || {
            let (client, server) = tokio::io::duplex(4096);
            tokio::spawn(async move {
                let (read, mut write) = tokio::io::split(server);
                let mut reader = BufReader::new(read);
                while let Some(line) = proto::read_frame(&mut reader).await.unwrap() {
                    let req: Value = serde_json::from_str(&line).unwrap();
                    let mut caps = vec!["snapshot.task_pages"];
                    if live {
                        caps.push("live_sessions");
                    }
                    let result = match req["method"].as_str().unwrap() {
                        "ping" => json!({}),
                        "hello" => json!({"protocol":1,"server_id":"s","instance_id":"i","capabilities":caps}),
                        "daemon.snapshot" => json!({"seq":12,"tasks":[],"sessions":[{"id":"a","step":9},{"id":"b"}]}),
                        "session.list" if live && req["params"]["live"] == true => {
                            if repeat || req["params"]["cursor"].is_null() {
                                json!({"rows":[{"id":"a","controller":"Alice"}],"next_cursor":"one"})
                            } else {
                                assert_eq!(req["params"]["cursor"], "one");
                                json!({"rows":[{"id":"old","state":"running"}],"next_cursor":null})
                            }
                        }
                        _ => panic!("unexpected dashboard request"),
                    };
                    let reply = proto::response(&req["id"], Ok(result));
                    write.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                }
            });
            Box::new(client)
        }));
        Link::connect(Arc::new(connector), LinkOptions::new(Identity::new("dashboard", Role::Observer))).await.unwrap()
    }

    #[tokio::test]
    async fn live_sessions_beyond_history_reach_the_dashboard_once() {
        let link = daemon(true, false).await;
        let snap = snapshot(&link).await.unwrap();
        link.close();
        assert_eq!(snap["seq"], 12);
        let rows = snap["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().any(|s| s["id"] == "a" && s["controller"] == "Alice" && s["step"] == 9));
        assert!(rows.iter().any(|s| s["id"] == "b"));
        assert!(rows.iter().any(|s| s["id"] == "old" && s["state"] == "running"));
    }

    #[tokio::test]
    async fn a_repeating_page_cannot_hold_up_the_dashboard() {
        let link = daemon(true, true).await;
        assert!(tokio::time::timeout(Duration::from_secs(2), snapshot(&link)).await.unwrap().is_err());
        link.close();
    }

    #[tokio::test]
    async fn older_daemons_keep_their_history_without_live_requests() {
        let link = daemon(false, false).await;
        assert_eq!(snapshot(&link).await.unwrap()["sessions"], json!([{"id":"a","step":9},{"id":"b"}]));
        link.close();
    }
}
