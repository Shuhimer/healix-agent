//! Long-term operational memory: short notes that outlive sessions.
use anyhow::{Result, bail};
use healix_core::i18n::Said;
use healix_core::{new_id, now, redact::redact};
use healix_storage::Db;
use healix_storage::rusqlite::params;
use serde_json::Value;
use std::collections::HashSet;

const MAX_CONTENT: usize = 8000;

/// Overlap of words, and of character pairs for text without word spacing
/// such as Korean compounds. 0 means unrelated.
pub fn similarity(query: &str, text: &str) -> f64 {
    fn features(s: &str) -> HashSet<String> {
        let mut out = HashSet::new();
        for w in s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            if w.is_ascii() {
                if w.len() > 1 {
                    out.insert(w.to_string());
                }
            } else {
                let c: Vec<char> = w.chars().collect();
                out.extend(c.windows(2).map(|p| p.iter().collect::<String>()));
                if c.len() == 1 {
                    out.insert(w.to_string());
                }
            }
        }
        out
    }
    let (q, t) = (features(query), features(text));
    if q.is_empty() { 0.0 } else { q.intersection(&t).count() as f64 / q.len() as f64 }
}

pub fn save(db: &Db, kind: &str, title: &str, content: &str, tags: &str, source: &str, scope: &str) -> Result<String> {
    if content.len() > MAX_CONTENT {
        bail!(Said::new("e.a_memory_is_limited_to_bytes_store").with("max", MAX_CONTENT));
    }
    let id = new_id("mem");
    let t = now();
    db.exec(
        "INSERT INTO memories VALUES(?1,?2,?3,?4,?5,?6,?7,?7,?8)",
        params![id, kind, redact(title), redact(content), tags, source, t, scope],
    )?;
    Ok(id)
}

pub fn update(db: &Db, id: &str, content: &str) -> Result<()> {
    update_in(db, id, content, &[])
}

/// The same for a session, which finds only memories of the given scopes. No
/// scope means all of them.
pub fn update_in(db: &Db, id: &str, content: &str, scopes: &[String]) -> Result<()> {
    if content.len() > MAX_CONTENT {
        bail!(Said::new("e.a_memory_is_limited_to_bytes_store").with("max", MAX_CONTENT));
    }
    let changed = db.exec(
        "UPDATE memories SET content=?2, updated_at=?3
         WHERE id=?1 AND (?4='[]' OR scope IN (SELECT value FROM json_each(?4)))",
        params![id, redact(content), now(), serde_json::to_string(scopes)?],
    )?;
    if changed == 0 {
        bail!(Said::new("e.no_memory").with("id", format!("{:?}", id)));
    }
    Ok(())
}

/// One memory by its identifier or the end of it.
pub fn get(db: &Db, id: &str) -> Result<Value> {
    let mut v = db.rows("SELECT * FROM memories WHERE id=?1 OR (length(?1)>=4 AND id LIKE '%'||?1) LIMIT 2", [id])?;
    match v.len() {
        1 => Ok(v.remove(0)),
        0 => bail!(Said::new("e.no_memory").with("id", format!("{:?}", id))),
        _ => bail!(Said::new("e.matches_several_memories").with("id", format!("{:?}", id))),
    }
}

pub fn delete(db: &Db, id: &str) -> Result<bool> {
    Ok(db.exec("DELETE FROM memories WHERE id=?1", [id])? > 0)
}

/// Best matches first; everything recent when the query is empty. Only
/// memories of the given scopes are considered; no scope means all of them.
pub fn search(db: &Db, query: &str, limit: usize, scopes: &[String]) -> Result<Vec<Value>> {
    let rows = db.rows("SELECT * FROM memories ORDER BY updated_at DESC LIMIT 5000", [])?;
    let rows: Vec<Value> =
        rows.into_iter().filter(|r| scopes.is_empty() || scopes.iter().any(|s| r["scope"] == s.as_str())).collect();
    if query.trim().is_empty() {
        return Ok(rows.into_iter().take(limit).collect());
    }
    let mut scored: Vec<(f64, Value)> = rows
        .into_iter()
        .map(|r| {
            let f = |k: &str| r[k].as_str().unwrap_or("").to_string();
            let score =
                2.0 * similarity(query, &format!("{} {}", f("title"), f("tags"))) + similarity(query, &f("content"));
            (score, r)
        })
        .filter(|(s, _)| *s > 0.3)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(scored.into_iter().take(limit).map(|(_, r)| r).collect())
}

/// Scope new memories get, and the scopes a session may read.
pub fn scopes(s: &crate::session::Session) -> (String, Vec<String>) {
    use healix_core::config::MemoryScope::*;
    let ws = format!("workspace:{}", s.workspace.display());
    let own = format!("session:{}", s.id);
    match s.settings.memory {
        Shared => ("shared".into(), vec!["shared".into(), ws]),
        Workspace => (ws.clone(), vec!["shared".into(), ws]),
        Session => (own.clone(), vec![own]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_korean_and_english() {
        let db = Db::memory().unwrap();
        save(&db, "fact", "결제서버 재시작 절차", "nginx를 먼저 내린다", "payment", "t", "shared").unwrap();
        let id =
            save(&db, "fact", "disk cleanup", "logs rotate at 3am, password=hunter2222", "", "t", "shared").unwrap();
        assert_eq!(search(&db, "결제 서버", 5, &[]).unwrap().len(), 1);
        let hit = search(&db, "disk full cleanup", 5, &[]).unwrap();
        assert_eq!(hit[0]["id"], id.as_str());
        assert!(!hit[0]["content"].as_str().unwrap().contains("hunter2222"));
        assert!(search(&db, "kubernetes", 5, &[]).unwrap().is_empty());
        assert!(search(&db, "disk", 5, &["session:x".into()]).unwrap().is_empty());
        update(&db, &id, "new").unwrap();
        assert!(update(&db, "mem_x", "new").is_err() && delete(&db, &id).unwrap());
    }
}
