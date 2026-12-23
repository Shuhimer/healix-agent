//! Taking back what the agent did to files with its file tools.
//!
//! Only a person does that. A file that somebody changed afterwards is never
//! touched, and then nothing of the prompt is taken back.
use crate::runtime::Runtime;
use crate::tool::ToolCtx;
use crate::tools::files::{decode, store, unified_diff};
use anyhow::{Context, Result, bail};
use healix_core::{now, sha256_hex};
use healix_storage::rusqlite::{Row, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// Larger files are changed but not kept.
const MAX_FILE: usize = 2 * 1024 * 1024;
/// Changes kept per session. Older prompts go as a whole: half of one could
/// only be undone to a state that never was.
const MAX_CHANGES: i64 = 300;

/// Keep a file as it is before `new` replaces it.
pub(crate) fn keep(c: &ToolCtx, p: &Path, new: &str) -> Result<i64> {
    let turn = c.session.live().turn.clone();
    let turn = turn.unwrap_or_else(|| crate::session::Turn {
        id: c.session.id.clone(),
        session: c.session.id.clone(),
        prompt: String::new(),
    });
    // A link stays; the file behind it changes.
    let real = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let before = read(&real)?;
    let (existed, kept) = (before.is_some(), before.as_ref().is_none_or(|b| b.len() <= MAX_FILE));
    c.rt.db.tx(|t| {
        t.execute(
            "INSERT INTO file_changes(session_id,turn,prompt,path,before,existed,kept,hash,at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                turn.session, turn.id, turn.prompt, real.to_string_lossy(), before.filter(|_| kept), existed, kept,
                sha256_hex(new), now()
            ],
        )?;
        let id = t.last_insert_rowid();
        t.execute(
            "DELETE FROM file_changes WHERE session_id=?1 AND turn<>?3 AND turn IN (SELECT turn FROM file_changes WHERE session_id=?1 ORDER BY id DESC LIMIT -1 OFFSET ?2)",
            params![turn.session, MAX_CHANGES, turn.id],
        )?;
        Ok(id)
    })
}

/// The change did not happen after all.
pub(crate) fn forget(c: &ToolCtx, id: i64) {
    let _ = c.rt.db.exec("DELETE FROM file_changes WHERE id=?1", [id]);
}

fn read(p: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(p) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| p.display().to_string()),
    }
}

/// All changes of one file in one prompt.
struct File {
    path: String,
    last: i64,
    /// What was there first, and last by the agent.
    before: Option<Vec<u8>>,
    kept: bool,
    hash: String,
    after: Option<Vec<u8>>,
}

/// Rows joined per file, in order.
fn files(rt: &Runtime, filter: &str, args: [&str; 2]) -> Result<Vec<File>> {
    let map = |r: &Row| {
        Ok(File {
            last: r.get(0)?,
            path: r.get(1)?,
            before: r.get(2)?,
            kept: r.get(3)?,
            hash: r.get(4)?,
            after: r.get(5)?,
        })
    };
    let sql =
        format!("SELECT id,path,before,kept,hash,after FROM file_changes WHERE session_id=?1 AND {filter} ORDER BY id");
    let rows: Vec<File> = rt.db.with(|c| c.prepare(&sql)?.query_map(args, map)?.collect())?;
    let mut out: BTreeMap<String, File> = BTreeMap::new();
    for f in rows {
        match out.get_mut(&f.path) {
            Some(o) => (o.last, o.hash, o.after) = (f.last, f.hash, f.after),
            None => {
                out.insert(f.path.clone(), f);
            }
        }
    }
    Ok(out.into_values().collect())
}

/// What the agent changed in a session and has not been taken back, compared
/// with the files as they are now.
pub fn changes(rt: &Runtime, session: &str) -> Result<Vec<Value>> {
    let mut out = vec![];
    for f in files(rt, "undone IS NULL AND ?2=''", [session, ""])? {
        let p = Path::new(&f.path);
        let now = read(p)?;
        let text = |b: &Option<Vec<u8>>| b.as_deref().map_or(Ok(String::new()), |b| decode(b, p));
        let diff = match (f.kept, text(&f.before), text(&now)) {
            (false, ..) => "(the file was too large to keep)".into(),
            (_, Ok(a), Ok(b)) => unified_diff(&a, &b, "before", "now"),
            _ => "(not text)".into(),
        };
        let state = match (&f.before, &now) {
            _ if !f.kept => "changed",
            (None, None) => continue,
            (None, _) => "created",
            (_, None) => "deleted",
            (a, b) if a == b => continue,
            _ => "changed",
        };
        let ours = now.as_ref().is_some_and(|b| sha256_hex(b) == f.hash);
        out.push(
            json!({"path": f.path, "state": state, "changed_since": !ours, "diff": healix_core::redact::redact(&diff)}),
        );
    }
    Ok(out)
}

/// Take back the latest prompt that changed files, or do it again.
pub async fn undo(rt: &Runtime, session: &str, again: bool) -> Result<Value> {
    let _files = rt.files.lock().await;
    let pick = if again {
        "SELECT turn, prompt FROM file_changes WHERE session_id=?1 AND undone IS NOT NULL ORDER BY undone DESC, id DESC LIMIT 1"
    } else {
        "SELECT turn, prompt FROM file_changes WHERE session_id=?1 AND undone IS NULL ORDER BY id DESC LIMIT 1"
    };
    let Some(t) = rt.db.row(pick, [session])? else {
        bail!(if again { "nothing was undone" } else { "the agent has changed no files here that could be undone" });
    };
    let turn = t["turn"].as_str().unwrap_or("");
    let all = files(rt, "turn=?2", [session, turn])?;
    let mut wrong = vec![];
    let mut now_there = vec![];
    for f in &all {
        let current = read(Path::new(&f.path))?;
        let expected = if again { f.before.as_ref().map(sha256_hex) } else { Some(f.hash.clone()) };
        if !f.kept {
            wrong.push(format!("{}: it was too large to keep", f.path));
        } else if current.as_ref().map(sha256_hex) != expected {
            wrong.push(format!("{}: it was changed since", f.path));
        }
        now_there.push(current);
    }
    if !wrong.is_empty() {
        bail!("nothing was changed, because of\n  {}", wrong.join("\n  "));
    }
    let mut done = vec![];
    for (f, current) in all.iter().zip(now_there) {
        let p = Path::new(&f.path);
        let r = match if again { &f.after } else { &f.before } {
            Some(b) => store(p, b),
            None => std::fs::remove_file(p).with_context(|| f.path.clone()),
        };
        if let Err(e) = r {
            bail!("{e:#}; done before that: {done:?}");
        }
        // One file at a time, so that a failure leaves a true record.
        rt.db.tx(|c| {
            let when = (!again).then(now);
            c.execute(
                "UPDATE file_changes SET undone=?3 WHERE session_id=?1 AND turn=?2 AND path=?4",
                params![session, turn, when, f.path],
            )?;
            if !again {
                c.execute("UPDATE file_changes SET after=?2 WHERE id=?1", params![f.last, current])?;
            }
            Ok(())
        })?;
        done.push(f.path.clone());
    }
    Ok(json!({"prompt": t["prompt"], "files": done}))
}
