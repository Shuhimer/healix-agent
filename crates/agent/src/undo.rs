//! Taking back what the agent did to files with its file tools.
//!
//! Only a person does that. If somebody else changed one of the files, in
//! between or afterwards, nothing is taken back. The intention is stored before
//! the first file, so that a crash leaves nothing done by half.
use crate::runtime::Runtime;
use crate::tool::ToolCtx;
use crate::tools::files::{decode, store, unified_diff};
use anyhow::{Context, Result, bail};
use healix_core::{now, sha256_hex};
use healix_providers::Message;
use healix_storage::rusqlite::{Connection, Row, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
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
    let was = before.as_ref().map(sha256_hex);
    c.rt.db.tx(|t| {
        t.execute(
            "INSERT INTO file_changes(session_id,turn,prompt,path,before,existed,kept,hash,at,before_hash,after_seq)
             SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,coalesce(max(seq),0) FROM messages WHERE session_id=?1",
            params![
                turn.session, turn.id, turn.prompt, real.to_string_lossy(), before.filter(|_| kept), existed, kept,
                sha256_hex(new), now(), was
            ],
        )?;
        let id = t.last_insert_rowid();
        let old = "session_id=?1 AND turn<>?3 AND turn IN (SELECT turn FROM file_changes WHERE session_id=?1 ORDER BY id DESC LIMIT -1 OFFSET ?2)";
        // Files cannot go back to a point before what is forgotten here.
        t.execute(
            &format!("UPDATE sessions SET changes_lost=max(changes_lost, coalesce((SELECT max(after_seq) FROM file_changes WHERE {old}),0)) WHERE id=?1"),
            params![turn.session, MAX_CHANGES, turn.id],
        )?;
        t.execute(&format!("DELETE FROM file_changes WHERE {old}"), params![turn.session, MAX_CHANGES, turn.id])?;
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
    first: i64,
    last: i64,
    /// What was there first, and last by the agent.
    before: Option<Vec<u8>>,
    kept: bool,
    hash: String,
    after: Option<Vec<u8>>,
    /// Somebody else changed it between two changes of the agent.
    mixed: bool,
}

/// Rows joined per file, in order.
fn files(rt: &Runtime, filter: &str, args: impl healix_storage::rusqlite::Params) -> Result<Vec<File>> {
    let map = |r: &Row| {
        let f = File {
            first: r.get(0)?,
            last: r.get(0)?,
            path: r.get(1)?,
            before: r.get(2)?,
            kept: r.get(3)?,
            hash: r.get(4)?,
            after: r.get(5)?,
            mixed: false,
        };
        Ok((f, r.get::<_, Option<String>>(6)?))
    };
    let sql = format!(
        "SELECT id,path,before,kept,hash,after,before_hash FROM file_changes WHERE session_id=?1 AND {filter} ORDER BY id"
    );
    let rows: Vec<(File, Option<String>)> = rt.db.with(|c| c.prepare(&sql)?.query_map(args, map)?.collect())?;
    let mut out: BTreeMap<String, File> = BTreeMap::new();
    for (f, was) in rows {
        match out.get_mut(&f.path) {
            Some(o) => {
                let was = was.or_else(|| f.before.as_ref().map(sha256_hex));
                if was.as_ref() != Some(&o.hash) {
                    // Not known is no reason to believe that it was the agent.
                    o.mixed = true;
                }
                (o.last, o.hash, o.after) = (f.last, f.hash, f.after);
            }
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
    for f in files(rt, "undone IS NULL", [session])? {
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

/// What a person takes back or does again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum What {
    /// The latest prompt that changed files.
    Undo,
    /// The one that was undone last.
    Redo,
    /// Everything since a message.
    Since(i64),
}

/// What was asked for, as it is stored until it is done.
#[derive(Debug, Clone, PartialEq)]
pub struct Order {
    pub what: What,
    /// Whether the conversation goes back with the files.
    pub conversation: bool,
    pub by: String,
}

#[derive(Debug)]
pub struct Done {
    /// The latest prompt of those taken back.
    pub prompt: String,
    pub files: Vec<String>,
}

/// One file as it is and as it has to become.
struct Change {
    path: String,
    from: Option<Vec<u8>>,
    to: Option<Vec<u8>>,
}

struct Plan {
    prompt: String,
    /// Per prompt, latest first.
    turns: Vec<Vec<File>>,
    again: bool,
    changes: Vec<Change>,
}

/// Take changes of files back, all or none of them. `also` is done together
/// with the record of it: if it fails, the files stay as they were.
pub async fn take_back<T>(
    rt: &Runtime,
    session: &str,
    order: &Order,
    also: impl FnOnce(&Connection, &[String]) -> Result<T>,
) -> Result<(Done, T)> {
    let _files = rt.files.lock().await;
    let plan = plan(rt, session, order.what, false)?;
    begin(rt, session, order, &plan)?;
    carry_out(rt, session, plan, false, also)
}

/// What a crash has interrupted.
pub fn unfinished(rt: &Runtime, session: &str) -> Result<Option<Order>> {
    let sql = "SELECT what,point,conversation,by FROM undoing WHERE session_id=?1";
    Ok(rt.db.row(sql, [session])?.map(|r| Order {
        what: match r["what"].as_str() {
            Some("undo") => What::Undo,
            Some("redo") => What::Redo,
            _ => What::Since(r["point"].as_i64().unwrap_or(i64::MAX)),
        },
        conversation: r["conversation"] == 1,
        by: r["by"].as_str().unwrap_or("").into(),
    }))
}

/// Finish that, or put back what had been done of it if somebody has changed
/// one of the files since.
pub async fn resume<T>(
    rt: &Runtime,
    session: &str,
    order: &Order,
    also: impl FnOnce(&Connection, &[String]) -> Result<T>,
) -> Result<(Done, T)> {
    let _files = rt.files.lock().await;
    match plan(rt, session, order.what, true) {
        Ok(p) => carry_out(rt, session, p, true, also),
        Err(e) => {
            rt.db.exec("DELETE FROM undoing WHERE session_id=?1", [session])?;
            Err(e)
        }
    }
}

fn plan(rt: &Runtime, session: &str, what: What, resumed: bool) -> Result<Plan> {
    let again = what == What::Redo;
    let latest = |sql: &str, none: &str| {
        let Some(t) = rt.db.row(sql, [session])? else { bail!("{none}") };
        let s = |k: &str| t[k].as_str().unwrap_or("").to_string();
        Ok((s("turn"), s("prompt")))
    };
    let (prompt, mut turns) = match what {
        What::Undo => {
            let sql =
                "SELECT turn, prompt FROM file_changes WHERE session_id=?1 AND undone IS NULL ORDER BY id DESC LIMIT 1";
            let (turn, prompt) = latest(sql, "the agent has changed no files here that could be undone")?;
            (prompt, vec![files(rt, "turn=?2 AND undone IS NULL", [session, &turn])?])
        }
        What::Redo => {
            // Undoing goes from new to old: of one moment, the oldest was the last.
            let sql = "SELECT turn, prompt FROM file_changes WHERE session_id=?1 AND undone IS NOT NULL ORDER BY undone DESC, id LIMIT 1";
            let (turn, prompt) = latest(sql, "nothing was undone")?;
            (prompt, vec![files(rt, "turn=?2 AND undone IS NOT NULL", [session, &turn])?])
        }
        What::Since(seq) => {
            if rt.db.count("SELECT changes_lost FROM sessions WHERE id=?1", [session])? >= seq {
                bail!("nothing was changed: not all changes of files since this prompt are kept");
            }
            let sql = "SELECT turn,prompt FROM file_changes WHERE session_id=?1 AND undone IS NULL AND after_seq>=?2
                       GROUP BY turn ORDER BY max(id) DESC";
            let turns: Vec<(String, String)> = rt.db.with(|c| {
                c.prepare(sql)?.query_map(params![session, seq], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
            })?;
            let Some((_, prompt)) = turns.first().cloned() else {
                bail!("the agent has changed no files since this prompt that could be undone");
            };
            let filter = "undone IS NULL AND after_seq>=?2 AND turn=?3";
            let all = turns.iter().map(|(t, _)| files(rt, filter, params![session, seq, t]));
            (prompt, all.collect::<Result<_>>()?)
        }
    };
    // Prompt by prompt, so that a file that somebody changed between two of
    // them is noticed too.
    let mut then = HashMap::new();
    for f in turns.iter_mut().filter(|_| !resumed) {
        check(f, again, &mut then)?;
    }
    let mut changes: BTreeMap<&str, Change> = BTreeMap::new();
    for f in turns.iter().flatten() {
        let (from, to) = if again { (&f.before, &f.after) } else { (&f.after, &f.before) };
        let c = changes.entry(&f.path).or_insert_with(|| Change { path: f.path.clone(), from: from.clone(), to: None });
        c.to = to.clone();
    }
    let changes = changes.into_values().collect();
    Ok(Plan { prompt, turns, again, changes })
}

/// Whether every file is as the agent left it. `then` has files as they will
/// be after what was checked before. Keeps what is there now for doing it again.
fn check(all: &mut [File], again: bool, then: &mut HashMap<String, Option<Vec<u8>>>) -> Result<()> {
    let mut wrong = vec![];
    for f in all {
        let current = match then.remove(&f.path) {
            Some(b) => b,
            None => read(Path::new(&f.path))?,
        };
        let expected = if again { f.before.as_ref().map(sha256_hex) } else { Some(f.hash.clone()) };
        if !f.kept {
            wrong.push(format!("{}: it was too large to keep", f.path));
        } else if f.mixed && !again {
            wrong.push(format!("{}: somebody else changed it between two changes of the agent", f.path));
        } else if current.as_ref().map(sha256_hex) != expected {
            wrong.push(format!("{}: it was changed since", f.path));
        }
        if !again {
            f.after = current;
        }
        then.insert(f.path.clone(), f.before.clone());
    }
    if !wrong.is_empty() {
        bail!("nothing was changed, because of\n  {}", wrong.join("\n  "));
    }
    Ok(())
}

/// Store the intention and all that is needed to finish it.
fn begin(rt: &Runtime, session: &str, order: &Order, p: &Plan) -> Result<()> {
    let (what, point) = match order.what {
        What::Undo => ("undo", 0),
        What::Redo => ("redo", 0),
        What::Since(seq) => ("rewind", seq),
    };
    rt.db.tx(|c| {
        if !p.again {
            for f in p.turns.iter().flatten() {
                c.execute("UPDATE file_changes SET after=?2 WHERE id=?1", params![f.last, f.after])?;
            }
        }
        c.execute(
            "INSERT INTO undoing(session_id,what,point,conversation,by,at) VALUES(?1,?2,?3,?4,?5,?6)",
            params![session, what, point, order.conversation, order.by, now()],
        )?;
        Ok(())
    })
}

/// Record which files were taken back or done again.
fn record(c: &Connection, session: &str, p: &Plan, only: Option<&[String]>) -> Result<()> {
    let undone = (!p.again).then(now);
    for f in p.turns.iter().flatten().filter(|f| only.is_none_or(|o| o.contains(&f.path))) {
        c.execute(
            "UPDATE file_changes SET undone=?5 WHERE session_id=?1 AND path=?2 AND id BETWEEN ?3 AND ?4
             AND (undone IS NULL)=(?5 IS NOT NULL)",
            params![session, f.path, f.first, f.last, undone],
        )?;
    }
    c.execute("DELETE FROM undoing WHERE session_id=?1", [session])?;
    Ok(())
}

/// Replace one file, if it is still as expected.
fn put(path: &str, from: &Option<Vec<u8>>, to: &Option<Vec<u8>>) -> Result<()> {
    let p = Path::new(path);
    if from == to {
        return Ok(());
    }
    if read(p)? != *from {
        bail!("{path}: it was changed since");
    }
    match to {
        Some(b) => store(p, b),
        None => std::fs::remove_file(p).with_context(|| path.to_string()),
    }
}

fn carry_out<T>(
    rt: &Runtime,
    session: &str,
    p: Plan,
    resumed: bool,
    also: impl FnOnce(&Connection, &[String]) -> Result<T>,
) -> Result<(Done, T)> {
    // With the permissions, which a file that is removed takes with it.
    let mut done: Vec<(&Change, Option<std::fs::Permissions>)> = vec![];
    let mut open: Vec<&Change> = p.changes.iter().collect();
    let work = || {
        if resumed {
            let mut wrong = None;
            let mut rest = vec![];
            for c in open.drain(..) {
                match read(Path::new(&c.path)) {
                    Ok(b) if b == c.to => done.push((c, None)),
                    Ok(b) if b == c.from => rest.push(c),
                    Ok(_) => wrong = Some(anyhow::anyhow!("{}: it was changed since", c.path)),
                    Err(e) => wrong = Some(e),
                }
            }
            if let Some(e) = wrong {
                return Err(e);
            }
            open = rest;
        }
        for c in &open {
            let mode = std::fs::metadata(&c.path).ok().map(|m| m.permissions());
            put(&c.path, &c.from, &c.to)?;
            done.push((c, mode));
        }
        let files: Vec<String> = p.changes.iter().map(|c| c.path.clone()).collect();
        let out = rt.db.tx(|c| {
            record(c, session, &p, None)?;
            also(c, &files)
        })?;
        Ok((files, out))
    };
    let e = match work() {
        Ok((files, out)) => return Ok((Done { prompt: p.prompt, files }, out)),
        Err(e) => e,
    };
    // Not by half: what was done goes back.
    let mut stuck: Vec<String> = vec![];
    let mut why = vec![];
    for (c, mode) in done.iter().rev() {
        if let Err(e) = put(&c.path, &c.to, &c.from) {
            stuck.push(c.path.clone());
            why.push(format!("{e:#}"));
        } else if let Some(m) = mode {
            let _ = std::fs::set_permissions(&c.path, m.clone());
        }
    }
    if stuck.is_empty() {
        rt.db
            .exec("DELETE FROM undoing WHERE session_id=?1", [session])
            .with_context(|| format!("this will be tried again at the next start, because it failed ({e:#})"))?;
        bail!("nothing was changed: {e:#}");
    }
    let what = if p.again { "did changes again" } else { "took back changes" };
    let list: String = stuck.iter().map(|f| format!("\n- {f}")).collect();
    let told = format!(
        "the operator {what} of yours, which failed halfway. Only these files are different now; read them again \
         before you rely on them:{list}"
    );
    rt.db
        .tx(|c| {
            record(c, session, &p, Some(&stuck))?;
            note(c, session, &told)
        })
        .with_context(|| format!("this could not be recorded; changed are now:{list}"))?;
    bail!(
        "it failed halfway: {e:#}. The conversation stays as it is. Only these files were changed and could not be put \
         back:{list}\nbecause of\n  {}",
        why.join("\n  ")
    )
}

/// Tell the model with its next request. Only while nothing runs.
pub fn note(c: &Connection, session: &str, text: &str) -> Result<()> {
    let m = serde_json::to_string(&Message::notice(&healix_core::redact::redact(text)))?;
    c.execute(
        "INSERT INTO messages(session_id,role,body,created_at) VALUES(?1,'user',?2,?3)",
        params![session, m, now()],
    )?;
    Ok(())
}
