//! Stored, ordered events. A subscriber reads them from the database at its
//! own pace, so a slow client neither loses events nor delays anybody.
use anyhow::Result;
use healix_client::{Event, Filter};
use healix_core::{now, redact::redact_json};
use healix_storage::Db;
use healix_storage::rusqlite::{ToSql, params_from_iter};
use serde_json::Value;
use tokio::sync::watch;

#[derive(Clone)]
pub struct Hub {
    db: Db,
    tip: watch::Sender<i64>,
}

impl Hub {
    pub fn new(db: Db) -> Result<Self> {
        let tip = db.count("SELECT max(seq) FROM session_events", [])?;
        Ok(Self { db, tip: watch::channel(tip).0 })
    }

    /// Store an event and wake subscribers. Secrets are masked here so that
    /// no caller can forget to.
    pub fn emit(&self, session: &str, task: Option<&str>, kind: &str, payload: Value) -> i64 {
        let payload = redact_json(&payload).to_string();
        let r = self.db.with(|c| {
            c.prepare_cached("INSERT INTO session_events(at,session_id,task_id,kind,payload) VALUES(?1,?2,?3,?4,?5)")?
                .execute((now(), session, task, kind, payload))?;
            Ok(c.last_insert_rowid())
        });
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
                0
            }
        }
    }

    pub fn tip(&self) -> Result<i64> {
        self.db.count("SELECT max(seq) FROM session_events", [])
    }
    pub fn watch(&self) -> watch::Receiver<i64> {
        self.tip.subscribe()
    }

    /// Streamed pieces are replaced by the complete message.
    pub fn drop_deltas(&self, session: &str) {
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
        self.db.with(|c| {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
