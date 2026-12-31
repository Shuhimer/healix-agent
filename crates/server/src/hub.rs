//! Stored, ordered events. A subscriber reads them from the database at its
//! own pace, so a slow client neither loses events nor delays anybody.
use crate::server::lock;
use anyhow::Result;
use healix_client::{Event, Filter};
use healix_core::{now, redact::redact_json};
use healix_storage::Db;
use healix_storage::rusqlite::{ToSql, params_from_iter};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{broadcast, watch};

// Keep previews separate from the fallback channel for critical events.
// A slow subscriber may miss the preview, never the stored final response.
const PREVIEW_SLOTS: usize = 256;
const PREVIEW_BYTES: usize = 16 * 1024;
type ActiveAnswers = HashMap<String, Option<Arc<()>>>;

#[derive(Clone)]
struct Piece {
    answer: Weak<()>,
    first: bool,
    event: Arc<Event>,
}

pub(crate) struct Previews {
    from: broadcast::Receiver<Piece>,
    // Only single-session remote feeds opt in. Persist the batch across
    // select cancellation when a durable event wins the race.
    pub(crate) remote: bool,
    batch: Option<(tokio::time::Instant, Piece)>,
    // A subscriber joining late or falling behind must not print a suffix
    // and then the whole answer. Only accept contiguous prefixes.
    seen: Vec<Weak<()>>,
}

impl Previews {
    pub(crate) async fn next(&mut self, filter: &Filter) -> Event {
        loop {
            let incoming = if let Some((at, _)) = &self.batch {
                tokio::select! {
                    biased;
                    _ = tokio::time::sleep_until(*at) => {
                        if let Some((_, piece)) = self.batch.take()
                            && piece.answer.strong_count() != 0 {
                            return (*piece.event).clone();
                        }
                        continue;
                    }
                    r = self.from.recv() => r,
                }
            } else {
                self.from.recv().await
            };
            match incoming {
                Ok(p) if p.answer.strong_count() != 0 && chosen(filter, &p.event) => {
                    if matches!(p.event.kind.as_str(), "command.output" | "agent.output") {
                        // A global dashboard only needs lifecycle metadata.
                        if !filter.session.is_empty() {
                            return (*p.event).clone();
                        }
                        continue;
                    }
                    if p.first {
                        self.batch = None;
                        self.seen.retain(|a| a.strong_count() != 0);
                        self.seen.push(p.answer);
                    } else if !self.seen.iter().any(|a| a.ptr_eq(&p.answer)) {
                        continue;
                    } else if self.remote && !filter.session.is_empty() {
                        if let Some((_, held)) = &mut self.batch {
                            let event = Arc::make_mut(&mut held.event);
                            let Value::String(text) = &mut event.payload["text"] else { unreachable!() };
                            text.push_str(p.event.payload["text"].as_str().unwrap_or_default());
                            let full = text.len() >= PREVIEW_BYTES;
                            if full {
                                let done = event.clone();
                                self.batch = None;
                                return done;
                            }
                        } else {
                            // Local fragments are already batched for 30 ms.
                            let at = tokio::time::Instant::now() + std::time::Duration::from_millis(50);
                            self.batch = Some((at, p));
                        }
                        continue;
                    }
                    return (*p.event).clone();
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => self.seen.clear(),
                Err(broadcast::error::RecvError::Closed) => return std::future::pending().await,
            }
        }
    }
}

#[derive(Clone)]
pub struct Hub {
    db: Db,
    tip: watch::Sender<i64>,
    /// Events that could not be stored, each with the latest number before it.
    lost: broadcast::Sender<(i64, Event)>,
    previews: broadcast::Sender<Piece>,
    answers: Arc<Mutex<ActiveAnswers>>,
}

/// What a subscriber gets of the events that could not be stored. They have
/// the number 0: they are told once to whoever listens now, and do not move
/// the place from which a client reads on.
pub struct Lost {
    from: broadcast::Receiver<(i64, Event)>,
    filter: Filter,
    waiting: VecDeque<(i64, Event)>,
}

impl Lost {
    /// Call it before reading what is stored, so that both can be put in order.
    pub fn look(&mut self) {
        loop {
            match self.from.try_recv() {
                Ok(l) if chosen(&self.filter, &l.1) => self.waiting.push_back(l),
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    }
    /// Put them where they belong among `stored`, after which `more` follow.
    pub fn among(&mut self, stored: Vec<Event>, more: bool) -> Vec<Event> {
        let mut out = vec![];
        for e in stored {
            while self.waiting.front().is_some_and(|l| l.0 < e.seq) {
                out.extend(self.waiting.pop_front().map(|l| l.1));
            }
            out.push(e);
        }
        if !more {
            out.extend(self.waiting.drain(..).map(|l| l.1));
        }
        out
    }
}

/// The same choice as in `Hub::select`.
fn chosen(f: &Filter, e: &Event) -> bool {
    let named = |l: &[String]| l.iter().any(|k| if k.ends_with('.') { e.kind.starts_with(k) } else { e.kind == *k });
    (f.session.is_empty() || f.session == e.session)
        && (f.task.is_empty() || e.task.as_ref() == Some(&f.task))
        && (f.kinds.is_empty() || named(&f.kinds))
        && !named(&f.exclude)
}

impl Hub {
    pub fn new(db: Db) -> Result<Self> {
        let tip = db.count("SELECT max(seq) FROM session_events", [])?;
        Ok(Self {
            db,
            tip: watch::channel(tip).0,
            lost: broadcast::channel(1024).0,
            previews: broadcast::channel(PREVIEW_SLOTS).0,
            answers: Default::default(),
        })
    }

    /// Store an event and wake subscribers. Secrets are masked here so that
    /// no caller can forget to.
    pub fn emit(&self, session: &str, task: Option<&str>, kind: &str, payload: Value) -> i64 {
        let payload = redact_json(&payload);
        let insert = |c: &healix_storage::rusqlite::Connection| {
            c.prepare_cached("INSERT INTO session_events(at,session_id,task_id,kind,payload) VALUES(?1,?2,?3,?4,?5)")?
                .execute((now(), session, task, kind, payload.to_string()))?;
            Ok(c.last_insert_rowid())
        };
        // Only presence has an authoritative in-memory snapshot. Never
        // delay another tab for its history or reorder it by retrying later.
        let r = if matches!(kind, "client.control" | "client.attached" | "client.detached") {
            match self.db.write_if_idle(insert) {
                Ok(None) => {
                    self.tell(session, task, kind, payload);
                    return 0;
                }
                Ok(Some(seq)) => Ok(seq),
                Err(e) => Err(e),
            }
        } else {
            self.db.with(insert)
        };
        match r {
            Ok(seq) => {
                self.tip.send_if_modified(|t| {
                    *t = seq.max(*t);
                    true
                });
                seq
            }
            Err(e) => {
                tracing::error!("event {kind} was not stored: {e:#}");
                // Who waits for the end of work would wait for ever.
                self.tell(session, task, kind, payload);
                0
            }
        }
    }

    /// Only for whoever listens now, because it cannot be stored.
    pub fn tell(&self, session: &str, task: Option<&str>, kind: &str, payload: Value) {
        let (session, task, kind) = (session.into(), task.map(String::from), kind.into());
        let e = Event { seq: 0, at: now(), session, task, kind, payload: redact_json(&payload), v: 1 };
        let _ = self.lost.send((*self.tip.borrow(), e));
        self.tip.send_modify(|_| {});
    }

    pub fn tip(&self) -> Result<i64> {
        self.db.count("SELECT max(seq) FROM session_events", [])
    }
    pub fn watch(&self) -> watch::Receiver<i64> {
        self.tip.subscribe()
    }

    pub fn lost(&self, filter: &Filter) -> Lost {
        Lost { from: self.lost.subscribe(), filter: filter.clone(), waiting: VecDeque::new() }
    }

    pub(crate) fn previews(&self) -> Previews {
        Previews { from: self.previews.subscribe(), seen: vec![], remote: false, batch: None }
    }

    /// Masked, bounded, non-durable. Byte ranges tell the reader where a
    /// dropped update left a gap. The command owns the lifetime of its pieces.
    pub(crate) fn command_preview(&self, session: &str, task: &str, token: &Arc<()>, payload: &Value) {
        self.detail_preview(session, task, token, "command.output", payload);
    }

    pub(crate) fn detail_preview(&self, session: &str, task: &str, token: &Arc<()>, kind: &str, payload: &Value) {
        let event = Event {
            seq: 0,
            at: now(),
            session: session.to_owned(),
            task: Some(task.to_owned()),
            kind: kind.into(),
            payload: redact_json(payload),
            v: 1,
        };
        let _ = self.previews.send(Piece { answer: Arc::downgrade(token), first: false, event: Arc::new(event) });
    }

    /// Provider callbacks must never wait for a database write. The text of
    /// the completed answer still goes through the ordinary durable event log.
    pub(crate) fn preview(&self, session: &str, task: &str, text: String) {
        // A provider may deliver an entire answer in one callback.
        if text.len() > PREVIEW_BYTES {
            lock(&self.answers).insert(session.into(), None);
            return;
        }
        let event = Event {
            seq: 0,
            at: now(),
            session: session.into(),
            task: Some(task.into()),
            kind: "message.delta".into(),
            payload: redact_json(&serde_json::json!({"text":text})),
            v: 1,
        };
        let mut answers = lock(&self.answers);
        let first = !answers.contains_key(session);
        let answer = answers.entry(session.into()).or_insert_with(|| Some(Arc::new(())));
        let Some(token) = answer else { return };
        let _ = self.previews.send(Piece { answer: Arc::downgrade(token), first, event: Arc::new(event) });
    }

    pub(crate) fn invalidate_preview(&self, session: &str) {
        lock(&self.answers).remove(session);
    }

    /// Streamed pieces are replaced by the complete message.
    pub fn drop_deltas(&self, session: &str) {
        // Invalidate any previews still queued before publishing a final or reset.
        lock(&self.answers).remove(session);
        // Also retire deltas stored by earlier versions.
        let _ = self.db.exec("DELETE FROM session_events WHERE session_id=?1 AND kind='message.delta'", [session]);
    }

    fn select(filter: &Filter, tail: &str, extra: &str) -> (String, Vec<Box<dyn ToSql>>) {
        let mut sql = String::from("SELECT seq,at,session_id,task_id,kind,payload,v FROM session_events WHERE ");
        sql.push_str(extra);
        let mut p: Vec<Box<dyn ToSql>> = vec![];
        if !filter.session.is_empty() {
            p.push(Box::new(filter.session.clone()));
            sql.push_str(&format!(" AND session_id=?{}", p.len()));
        }
        if !filter.task.is_empty() {
            p.push(Box::new(filter.task.clone()));
            sql.push_str(&format!(" AND task_id=?{}", p.len()));
        }
        for (list, not) in [(&filter.kinds, false), (&filter.exclude, true)] {
            if list.is_empty() {
                continue;
            }
            let mut any = vec![];
            for k in list {
                p.push(Box::new(k.clone()));
                any.push(if k.ends_with('.') {
                    format!("substr(kind,1,{})=?{}", k.chars().count(), p.len())
                } else {
                    format!("kind=?{}", p.len())
                });
            }
            sql.push_str(&format!(" AND {}({})", if not { "NOT " } else { "" }, any.join(" OR ")));
        }
        sql.push_str(tail);
        (sql, p)
    }

    fn load(&self, (sql, p): (String, Vec<Box<dyn ToSql>>)) -> Result<Vec<Event>> {
        self.db.read(|c| {
            c.prepare_cached(&sql)?
                .query_map(params_from_iter(p), |r| {
                    Ok(Event {
                        seq: r.get(0)?,
                        at: r.get(1)?,
                        session: r.get(2)?,
                        task: r.get(3)?,
                        kind: r.get(4)?,
                        payload: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or(Value::Null),
                        v: r.get(6)?,
                    })
                })?
                .collect()
        })
    }

    pub fn after(&self, filter: &Filter, after: i64, limit: usize) -> Result<Vec<Event>> {
        self.load(Self::select(filter, &format!(" ORDER BY seq LIMIT {limit}"), &format!("seq>{after}")))
    }

    /// The latest events up to `before`, oldest first.
    pub fn latest(&self, filter: &Filter, before: i64, since: Option<&str>, limit: usize) -> Result<Vec<Event>> {
        let since = since.and_then(healix_core::parse_time).map(healix_core::fmt_time).unwrap_or_default();
        let extra = format!("seq<={before} AND at>='{since}'");
        let mut v = self.load(Self::select(filter, &format!(" ORDER BY seq DESC LIMIT {limit}"), &extra))?;
        v.reverse();
        Ok(v)
    }

    /// The same for who opens a session. The list of steps is part of the
    /// answer anyway, so its changes, and calls that changed it, would only
    /// take the place of the conversation. What failed is told.
    pub fn conversation(&self, f: &Filter, mut before: i64, since: Option<&str>, limit: usize) -> Result<Vec<Event>> {
        const PAGE: usize = 500;
        let mut f = f.clone();
        f.exclude.push("steps.changed".into());
        let (mut out, mut done) = (vec![], HashSet::new());
        loop {
            let page = self.latest(&f, before, since, PAGE)?;
            let last = page.len() < PAGE;
            for e in page.into_iter().rev() {
                before = e.seq - 1;
                let step = matches!(e.payload["tool"].as_str(), Some("task_create" | "task_update"));
                let call = || e.payload["call_id"].as_str().unwrap_or("").to_string();
                match e.kind.as_str() {
                    "tool.completed" if step => {
                        done.insert(call());
                        continue;
                    }
                    "tool.started" if step && done.remove(&call()) => continue,
                    _ => {}
                }
                out.push(e);
                if out.len() == limit {
                    break;
                }
            }
            if last || out.len() == limit {
                out.reverse();
                return Ok(out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn remote_previews_group_followups_but_never_stale_text() {
        let h = Hub::new(Db::memory().unwrap()).unwrap();
        let f = Filter { session: "a".into(), ..Default::default() };
        let mut live = h.previews();
        live.remote = true;
        h.preview("a", "t", "first".into());
        h.preview("a", "t", "two".into());
        h.preview("a", "t", "three".into());
        assert_eq!(live.next(&f).await.payload["text"], "first");
        assert_eq!(live.next(&f).await.payload["text"], "twothree");
        h.preview("a", "t", "stale".into());
        assert!(tokio::time::timeout(std::time::Duration::from_millis(5), live.next(&f)).await.is_err());
        h.drop_deltas("a");
        h.preview("a", "u", "new".into());
        assert_eq!(live.next(&f).await.payload["text"], "new");
    }

    #[tokio::test]
    async fn previews_need_no_database_and_never_replay_after_the_answer() {
        let h = Hub::new(Db::memory().unwrap()).unwrap();
        let f = Filter { session: "a".into(), ..Default::default() };
        let mut live = h.previews();
        let mut tip = h.watch();
        let mut lost = h.lost(&f);
        let (tx, rx) = std::sync::mpsc::channel();
        let (ready, begun) = std::sync::mpsc::channel();
        let db = h.db.clone();
        let held = std::thread::spawn(move || {
            db.tx(|_| {
                ready.send(()).unwrap();
                let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
                Ok(())
            })
        });
        begun.recv().unwrap();
        h.preview("b", "u", "other".into());
        h.preview("a", "t", "password=hunter22".into());
        let e = tokio::time::timeout(std::time::Duration::from_secs(1), live.next(&f)).await.unwrap();
        tx.send(()).unwrap();
        held.join().unwrap().unwrap();
        assert_eq!((e.seq, e.kind.as_str(), e.session.as_str()), (0, "message.delta", "a"));
        assert!(!e.payload.to_string().contains("hunter22"));
        assert!(!tip.has_changed().unwrap());
        assert!(h.after(&f, 0, 10).unwrap().is_empty());
        let mut late = h.previews();
        h.preview("a", "t", "suffix".into());
        assert_eq!(live.next(&f).await.payload["text"], "suffix");
        assert!(tokio::time::timeout(std::time::Duration::from_millis(20), late.next(&f)).await.is_err());
        h.preview("a", "t", "stale".into());
        h.drop_deltas("a");
        h.emit("a", Some("t"), "message.assistant", json!({"text":"complete"}));
        tip.changed().await.unwrap();
        assert_eq!(h.after(&f, 0, 10).unwrap()[0].payload["text"], "complete");
        h.preview("a", "t", "next".into());
        assert_eq!(live.next(&f).await.payload["text"], "next");
        lost.look();
        assert!(lost.among(vec![], false).is_empty());
    }

    #[tokio::test]
    async fn a_lagging_preview_waits_for_the_next_answer_and_keeps_critical_events() {
        let h = Hub::new(Db::memory().unwrap()).unwrap();
        let f = Filter::default();
        let mut slow = h.previews();
        let mut critical = h.lost(&f);
        h.tell("a", Some("t"), "task.completed", json!({}));
        h.preview("a", "u", "start".into());
        slow.next(&f).await;
        for _ in 0..=PREVIEW_SLOTS {
            h.preview("a", "u", "gap".into());
        }
        h.preview("b", "v", "x".repeat(PREVIEW_BYTES + 1));
        h.preview("b", "v", "suffix".into());
        h.preview("c", "w", "fresh".into());
        assert_eq!(slow.next(&f).await.payload["text"], "fresh");
        critical.look();
        assert_eq!(critical.among(vec![], false)[0].kind, "task.completed");
    }

    #[test]
    fn steps_do_not_push_the_conversation_out() {
        let h = Hub::new(Db::memory().unwrap()).unwrap();
        h.emit("a", None, "message.user", json!({"text": "x"}));
        // Some services count calls anew in each answer.
        for (i, end) in (0..900).map(|i| (i, "tool.completed")).chain([(3, "tool.failed")]) {
            let call = json!({"call_id": format!("c{}", i % 7), "tool": "task_update"});
            h.emit("a", None, "tool.started", call.clone());
            h.emit("a", None, end, call);
            h.emit("a", None, "steps.changed", json!({}));
        }
        h.emit("a", None, "tool.started", json!({"call_id": "c1", "tool": "task_create"}));
        h.emit("a", None, "tool.started", json!({"call_id": "r", "tool": "read"}));
        h.emit("a", None, "tool.completed", json!({"call_id": "r", "tool": "read"}));
        let tip = h.tip().unwrap();
        let kinds = |n| -> Vec<String> {
            let v = h.conversation(&Filter::default(), tip, None, n).unwrap();
            v.into_iter().map(|e| e.kind).collect()
        };
        let calls = ["tool.started", "tool.failed", "tool.started", "tool.started", "tool.completed"];
        assert_eq!(kinds(200), [&["message.user"], &calls[..]].concat());
        assert_eq!(kinds(5), calls);
        assert_eq!(kinds(2), calls[3..]);
    }

    #[test]
    fn a_busy_external_writer_leaves_presence_live_and_the_writer_deadline_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let db = Db::open(&path).unwrap();
        db.with(|c| c.busy_timeout(std::time::Duration::from_millis(420))).unwrap();
        let h = Hub::new(db).unwrap();
        let filter = Filter { session: "a".into(), ..Default::default() };
        let mut lost = h.lost(&filter);
        let writer = healix_storage::rusqlite::Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_eq!(h.emit("a", None, "client.control", json!({"client":"one"})), 0);
        writer.execute_batch("ROLLBACK").unwrap();
        lost.look();
        let stored = h.emit("a", None, "client.control", json!({"client":"two"}));
        assert!(stored > 0);
        let replay = h.after(&filter, 0, 5).unwrap();
        assert_eq!(replay.len(), 1);
        let events = lost.among(replay, false);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].payload["client"], "one");
        assert_eq!(events[1].payload["client"], "two");
        let deadline: i64 = h.db.with(|c| c.query_row("PRAGMA busy_timeout", [], |row| row.get(0))).unwrap();
        assert_eq!(deadline, 420);
    }

    #[test]
    fn what_cannot_be_stored_is_told_in_its_place() {
        let h = Hub::new(Db::memory().unwrap()).unwrap();
        let f = Filter { session: "a".into(), kinds: vec!["x.".into()], ..Default::default() };
        let mut lost = h.lost(&f);
        let full = "CREATE TRIGGER full BEFORE INSERT ON session_events WHEN new.kind LIKE '%.lost'
                    BEGIN SELECT RAISE(ABORT,'full'); END";
        h.db.exec(full, []).unwrap();
        h.emit("a", None, "x.1", json!({}));
        assert_eq!(h.emit("a", None, "x.lost", json!({"text": "password=hunter22"})), 0);
        h.emit("b", None, "x.lost", json!({}));
        h.emit("a", None, "y.lost", json!({}));
        h.emit("a", None, "x.2", json!({}));
        h.emit("a", None, "x.lost", json!({}));
        lost.look();
        let first = lost.among(h.after(&f, 0, 1).unwrap(), true);
        let rest = lost.among(h.after(&f, 1, 9).unwrap(), false);
        let seen: Vec<_> = first.iter().chain(&rest).map(|e| (e.seq, e.kind.as_str())).collect();
        assert_eq!(seen, [(1, "x.1"), (0, "x.lost"), (2, "x.2"), (0, "x.lost")]);
        assert!(!rest[0].payload.to_string().contains("hunter22"));
        lost.look();
        assert!(lost.among(vec![], false).is_empty(), "once");
    }

    #[test]
    fn stores_filters_and_masks() {
        let h = Hub::new(Db::memory().unwrap()).unwrap();
        h.emit("a", Some("t"), "message.delta", json!({"text": "x"}));
        h.emit("a", Some("t"), "message.assistant", json!({"text": "password=hunter22 끝"}));
        h.emit("b", None, "task.failed", json!({}));
        let all = h.after(&Filter::default(), 0, 10).unwrap();
        assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(!all[1].payload.to_string().contains("hunter22"));
        let f = Filter {
            session: "a".into(),
            kinds: vec!["message.".into()],
            exclude: vec!["message.delta".into()],
            ..Default::default()
        };
        assert_eq!(h.after(&f, 0, 10).unwrap().len(), 1);
        h.drop_deltas("a");
        assert_eq!(h.after(&Filter::default(), 0, 10).unwrap().len(), 2);
        assert_eq!(h.latest(&Filter::default(), 3, None, 1).unwrap()[0].kind, "task.failed");
        assert!(h.latest(&Filter::default(), 3, Some("2999-01-01T00:00:00Z"), 9).unwrap().is_empty());
    }
}
