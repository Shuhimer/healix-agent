//! Taking back what the agent did to files with its file tools.
//!
//! Only a person does that. If one of the files was changed in another way, in
//! between or afterwards, nothing is taken back unless the person agrees. What
//! was there is stored before the first file, so that a crash leaves nothing
//! done by half.
use crate::runtime::Runtime;
use crate::tool::ToolCtx;
use crate::tools::body::decode;
use crate::tools::files::{FS_LIMIT, unified_diff};
use anyhow::{Context, Result, bail};
use healix_core::i18n::Said;
use healix_core::{now, sha256_hex};
use healix_platform::sys::with_deadline;
use healix_providers::Message;
use healix_storage::Db;
use healix_storage::rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Larger files are changed but not kept.
pub(crate) const MAX_FILE: usize = 2 * 1024 * 1024;
/// Changes kept per session. Older prompts go as a whole: half of one could
/// only be undone to a state that never was.
const MAX_CHANGES: i64 = 300;

/// Stands for the hash of a file that the agent removed.
const GONE: &str = "";

/// Keep a file as it is before `new` replaces it.
pub(crate) fn keep(c: &ToolCtx, p: &Path, new: &[u8]) -> Result<i64> {
    keep_as(c, p, &sha256_hex(new))
}

/// Keep a file that a command is about to remove or replace.
pub(crate) fn keep_going(c: &ToolCtx, p: &Path) -> Result<i64> {
    keep_as(c, p, GONE)
}

/// Record what the command has really left there.
pub(crate) fn settle(c: &ToolCtx, id: i64, p: &Path) -> Result<()> {
    let no_file = is_no_file(p);
    // What came instead may be large or no file. That equals nothing that was kept.
    let now = match p.metadata() {
        Ok(m) if no_file || m.len() > MAX_FILE as u64 => Some("something else".into()),
        _ => read(p)?.map(|b| sha256_hex(&b)),
    };
    c.rt.db.tx(|t| {
        t.execute("DELETE FROM file_changes WHERE id=?1 AND before_hash IS ?2", params![id, now])?;
        if no_file {
            // Nothing was there that somebody could want back.
            t.execute("DELETE FROM file_changes WHERE id=?1 AND existed=0", [id])?;
        }
        t.execute("UPDATE file_changes SET hash=?2 WHERE id=?1", params![id, now.as_deref().unwrap_or(GONE)])?;
        Ok(())
    })
}

fn keep_as(c: &ToolCtx, p: &Path, hash: &str) -> Result<i64> {
    let turn = c.session.live().turn.clone();
    let turn = turn.unwrap_or_else(|| crate::session::Turn::new(&c.session.id, &c.session.id, ""));
    // A link stays; the file behind it changes.
    let real = real(p);
    if is_no_file(&real) {
        bail!(Said::new("e.it_is_no_regular_file").with("path", p.display()));
    }
    let before = read(&real)?;
    let (existed, kept) = (before.is_some(), before.as_ref().is_none_or(|b| b.len() <= MAX_FILE));
    let was = before.as_ref().map(sha256_hex);
    c.rt.db.tx(|t| {
        t.execute(
            "INSERT INTO file_changes(session_id,turn,prompt,path,before,existed,kept,hash,at,before_hash,after_seq)
             SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,coalesce(max(seq),0) FROM messages WHERE session_id=?1",
            params![
                turn.session, turn.id, turn.prompt, real.to_string_lossy(), before.filter(|_| kept), existed, kept,
                hash, now(), was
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

/// The one name of a file, whether it exists or not: links and short names are
/// resolved in the part that exists.
pub(crate) fn real(p: &Path) -> PathBuf {
    for dir in p.ancestors() {
        let Ok(mut out) = dir.canonicalize() else { continue };
        for c in p.strip_prefix(dir).unwrap_or(Path::new("")).components() {
            match c {
                Component::ParentDir => drop(out.pop()),
                Component::CurDir => {}
                c => out.push(c),
            }
        }
        return crate::policy::strip_verbatim(out);
    }
    p.to_path_buf()
}

/// The change did not happen after all.
pub(crate) fn forget(c: &ToolCtx, id: i64) {
    let _ = c.rt.db.exec("DELETE FROM file_changes WHERE id=?1", [id]);
}

/// Whether something stands there that cannot be read as a file. A pipe would
/// not even answer. Going on with an undo that was cut short does not ask: it
/// waits for the disk instead.
fn is_no_file(p: &Path) -> bool {
    p.metadata().is_ok_and(|m| !m.is_file())
}

fn read(p: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(p) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| p.display().to_string()),
    }
}

/// Real names of paths, each looked up once.
#[derive(Default)]
pub(crate) struct Names(HashMap<String, String>);
impl Names {
    pub fn of(&mut self, p: &str) -> String {
        self.0.entry(p.into()).or_insert_with(|| real(Path::new(p)).to_string_lossy().into_owned()).clone()
    }
}

/// All changes of one file in one prompt.
struct File {
    path: String,
    rows: Vec<i64>,
    /// What was there first, and last by the agent.
    before: Option<Vec<u8>>,
    kept: bool,
    hash: String,
    after: Option<Vec<u8>>,
    /// Something else changed it between two changes of the agent.
    mixed: bool,
    moved: bool,
}

/// Rows joined per file, in order.
fn files(rt: &Runtime, filter: &str, args: impl healix_storage::rusqlite::Params) -> Result<Vec<File>> {
    let map = |r: &Row| {
        let f = File {
            rows: vec![r.get(0)?],
            path: r.get(1)?,
            before: r.get(2)?,
            kept: r.get(3)?,
            hash: r.get(4)?,
            after: r.get(5)?,
            mixed: false,
            moved: false,
        };
        Ok((f, r.get::<_, Option<String>>(6)?))
    };
    let sql = format!(
        "SELECT id,path,before,kept,hash,after,before_hash FROM file_changes WHERE session_id=?1 AND {filter} ORDER BY id"
    );
    let rows: Vec<(File, Option<String>)> = rt.db.with(|c| c.prepare(&sql)?.query_map(args, map)?.collect())?;
    let mut out: BTreeMap<String, File> = BTreeMap::new();
    let mut names = Names::default();
    for (mut f, was) in rows {
        // Earlier versions named a file that they created in another way.
        let resolved = names.of(&f.path);
        f.moved = resolved != f.path;
        f.path = resolved;
        match out.get_mut(&f.path) {
            Some(o) => {
                let was = was.or_else(|| f.before.as_ref().map(sha256_hex));
                // Whoever removed it said so, and then it was not there.
                if was.as_ref() != Some(&o.hash) && !(o.hash == GONE && was.is_none()) {
                    // Not known is no reason to believe that it was the agent.
                    o.mixed = true;
                }
                o.moved |= f.moved;
                o.rows.extend(f.rows);
                (o.hash, o.after) = (f.hash, f.after);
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
    report(files(rt, "undone IS NULL", [session])?, None)
}

/// Review exactly the files a selective undo can address. Earlier prompts
/// remain part of the cumulative report, not this one.
pub async fn file_changes(rt: &Arc<Runtime>, workspace: &Path, session: &str, last: i64) -> Result<Vec<Value>> {
    let (rt, ws, id) = (rt.clone(), workspace.to_path_buf(), session.to_owned());
    on_disk(move || {
        let filter = "undone IS NULL AND turn = (SELECT turn FROM file_changes
            WHERE session_id=?1 AND undone IS NULL ORDER BY id DESC LIMIT 1)";
        report(files(&rt, filter, [&id])?, Some((&real(&ws), last)))
    })
    .await
}

fn report(files: Vec<File>, review: Option<(&Path, i64)>) -> Result<Vec<Value>> {
    let mut out = vec![];
    for f in files {
        let p = Path::new(&f.path);
        if let Some((root, _)) = review
            && (f.moved || !p.starts_with(root))
        {
            // Never follow a replacement link or offer an external path.
            continue;
        }
        if is_no_file(p) {
            out.push(json!({"path": f.path, "state": "changed", "changed_since": true, "diff": "(no regular file any more)"}));
            continue;
        }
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
        let ours = now.as_ref().map_or(f.hash == GONE, |b| sha256_hex(b) == f.hash);
        let mut change =
            json!({"path": f.path, "state": state, "changed_since": !ours, "diff": healix_core::redact::redact(&diff)});
        if let Some((root, last)) = review {
            change["file_id"] = json!(f.rows.last());
            change["last"] = json!(last);
            change["relative"] = json!(p.strip_prefix(root)?.to_string_lossy());
            change["changed_since"] = json!(!ours || f.mixed);
            change["can_undo"] = json!(ours && f.kept && !f.mixed);
        }
        out.push(change);
    }
    Ok(out)
}

/// What a person takes back or does again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum What {
    /// The latest prompt that changed files.
    Undo,
    /// Last record of one file from the latest prompt.
    File(i64),
    /// The one that was undone last.
    Redo,
    /// Everything since a message.
    Since(i64),
}

/// Whether changes that the file tools did not make may be lost. Only a person
/// says so, and `/redo` brings them back.
#[derive(Debug, Clone, PartialEq)]
pub enum Discard {
    No,
    /// In these files, which the person was shown.
    Only(Vec<String>),
    All,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Order {
    pub what: What,
    pub discard: Discard,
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

/// Files that were changed in another way than with the file tools.
#[derive(Debug, Clone, PartialEq)]
pub struct Outside {
    pub files: Vec<String>,
    text: String,
}
impl std::fmt::Display for Outside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}
impl std::error::Error for Outside {}

/// The file system did not answer, so what became of the file is not known.
#[derive(Debug)]
struct Stalled;
impl std::fmt::Display for Stalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the file system did not answer within {}s", LIMIT.as_secs())
    }
}
impl std::error::Error for Stalled {}
/// For each file, as the file tools have it.
const LIMIT: Duration = if cfg!(test) { Duration::from_secs(1) } else { FS_LIMIT };

/// One file as it is and as it has to become.
#[derive(Clone)]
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

/// Blocking work on files, apart from the runtime and not for ever.
async fn on_disk<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    match with_deadline(LIMIT, &CancellationToken::new(), f).await {
        Ok(r) => r,
        Err(_) => Err(Stalled.into()),
    }
}

/// Why a file cannot be looked at now: without its disk a file seems to be
/// deleted, and writing would create it in the wrong place.
fn missing(workspace: &Path, c: Option<&Change>) -> Option<String> {
    if !workspace.is_dir() {
        return Some(format!("the workspace {} is not there", workspace.display()));
    }
    let c = c?;
    let dir = Path::new(&c.path).parent()?;
    let known_empty = c.from.is_none() && Path::new(&c.path).starts_with(real(workspace));
    (!dir.is_dir() && !known_empty).then(|| format!("the directory {} is not there", dir.display()))
}

/// Take changes of files back, all or none of them. `also` is done together
/// with the record of it: if it fails, the files stay as they were.
pub async fn take_back<T>(
    rt: &Arc<Runtime>,
    workspace: &Path,
    session: &str,
    order: &Order,
    also: impl FnOnce(&Connection, &[String]) -> Result<T>,
) -> Result<(Done, T)> {
    let _files = rt.files.lock().await;
    let (rt2, ws, id, o) = (rt.clone(), workspace.to_path_buf(), session.to_string(), order.clone());
    let plan = on_disk(move || {
        if let Some(why) = missing(&ws, None) {
            bail!(Said::new("e.nothing_was_changed_why").with("why", &why));
        }
        plan(&rt2, &id, &ws, o.what, &o.discard)
    })
    .await?;
    rt.db.tx(|c| {
        c.execute("INSERT INTO undoing(session_id,by,at) VALUES(?1,?2,?3)", params![session, order.by, now()])?;
        for f in plan.changes.iter().filter(|f| f.from != f.to) {
            c.execute("INSERT INTO undoing_files VALUES(?1,?2,?3,?4)", params![session, f.path, f.from, f.to])?;
        }
        Ok(())
    })?;
    carry_out(rt, session, plan, also).await
}

/// Whether going back was interrupted and files may be in the middle of it.
/// With the reason why that lasts, if the person was told.
pub fn unfinished(db: &Db, session: &str) -> Result<Option<String>> {
    db.with(|c| c.query_row("SELECT told FROM undoing WHERE session_id=?1", [session], |r| r.get(0)).optional())
}

pub fn told(db: &Db, session: &str, why: &str) -> Result<()> {
    db.exec("UPDATE undoing SET told=?2 WHERE session_id=?1", [session, why])?;
    Ok(())
}

/// The files of that.
fn begun(rt: &Runtime, session: &str) -> Result<Vec<Change>> {
    let sql = "SELECT path,old,new FROM undoing_files WHERE session_id=?1 ORDER BY path";
    let map = |r: &Row| Ok(Change { path: r.get(0)?, from: r.get(1)?, to: r.get(2)? });
    rt.db.with(|c| c.prepare(sql)?.query_map([session], map)?.collect())
}

/// Files after an interruption.
#[derive(Debug, Default)]
pub struct Restored {
    pub files: Vec<String>,
    /// Changed by somebody since, and left alone.
    pub left: Vec<String>,
}

/// Put back what an interruption left in the middle. Never goes on with it: the
/// person may have been told that nothing happened. If it fails, nothing is
/// forgotten and it can be tried again.
pub async fn restore(rt: &Arc<Runtime>, workspace: &Path, session: &str) -> Result<Restored> {
    let mut out = Restored::default();
    let mut open = vec![];
    for c in begun(rt, session)? {
        let ws = workspace.to_path_buf();
        let (c, now) = on_disk(move || {
            if let Some(why) = missing(&ws, Some(&c)) {
                bail!("{why}");
            }
            let now = read(Path::new(&c.path))?;
            // Perhaps an empty directory where a disk belongs.
            if now.is_none() && c.from.is_some() && std::fs::read_dir(&ws)?.next().is_none() {
                bail!(Said::new("e.the_workspace_is_empty_as_if_its").with("workspace", ws.display()));
            }
            Ok((c, now))
        })
        .await?;
        if now == c.to {
            open.push(c);
        } else if now != c.from {
            out.left.push(c.path);
        }
    }
    // Only now, so that nobody else waits for a disk that does not answer.
    let _files = rt.files.lock().await;
    for c in open {
        put(&c, true).await?;
        out.files.push(c.path);
    }
    rt.db.exec("DELETE FROM undoing WHERE session_id=?1", [session])?;
    Ok(out)
}

/// Leave the files as an interruption left them, because the person says so.
pub fn give_up(rt: &Runtime, session: &str) -> Result<Vec<String>> {
    let files: Vec<String> = begun(rt, session)?.into_iter().map(|c| c.path).collect();
    let list: String = files.iter().map(|f| format!("\n- {f}")).collect();
    rt.db.tx(|c| {
        if c.execute("DELETE FROM undoing WHERE session_id=?1", [session])? == 0 {
            bail!(Said::new("e.nothing_is_unfinished_in_this_session"));
        }
        note(
            rt.db.session_store(),
            c,
            session,
            &format!(
                "the operator began to take back changes of yours, and that was interrupted. Each of these files may \
                 be as before or as after your changes; read them again before you rely on them:{list}"
            ),
        )
    })?;
    Ok(files)
}

fn plan(rt: &Runtime, session: &str, workspace: &Path, what: What, discard: &Discard) -> Result<Plan> {
    let again = what == What::Redo;
    let latest = |sql: &str, none: &'static str| {
        let Some(t) = rt.db.row(sql, [session])? else { bail!(Said::new(none)) };
        let s = |k: &str| t[k].as_str().unwrap_or("").to_string();
        Ok((s("turn"), s("prompt")))
    };
    let (prompt, mut turns) = match what {
        What::Undo | What::File(_) => {
            let sql =
                "SELECT turn, prompt FROM file_changes WHERE session_id=?1 AND undone IS NULL ORDER BY id DESC LIMIT 1";
            let (turn, prompt) = latest(sql, "e.the_agent_has_changed_no_files_here")?;
            let mut turn_files = files(rt, "turn=?2 AND undone IS NULL", [session, &turn])?;
            if let What::File(id) = what {
                turn_files.retain(|f| f.rows.last() == Some(&id));
                if !matches!(&turn_files[..], [f] if !f.moved && Path::new(&f.path).starts_with(real(workspace)))
                    || discard != &Discard::No
                {
                    bail!(Said::new("undo.unavailable"));
                }
            }
            (prompt, vec![turn_files])
        }
        What::Redo => {
            // Undoing goes from new to old: of one moment, the oldest was the last.
            let sql = "SELECT turn, prompt FROM file_changes WHERE session_id=?1 AND undone IS NOT NULL ORDER BY undone DESC, id LIMIT 1";
            let (turn, prompt) = latest(sql, "e.nothing_was_undone")?;
            // Restore only the paths taken back together. A joined prompt
            // can split a single file's edits across an earlier rewind and
            // a later undo. Keep its whole turn together as before.
            let filter = "turn=?2 AND undone IS NOT NULL AND path IN (
                SELECT path FROM file_changes WHERE session_id=?1 AND turn=?2
                AND undone=(SELECT max(undone) FROM file_changes WHERE session_id=?1))";
            (prompt, vec![files(rt, filter, [session, &turn])?])
        }
        What::Since(seq) => {
            if rt.db.count("SELECT changes_lost FROM sessions WHERE id=?1", [session])? >= seq {
                bail!(Said::new("e.nothing_was_changed_not_all_changes_of"));
            }
            let sql = "SELECT turn,prompt FROM file_changes WHERE session_id=?1 AND undone IS NULL AND after_seq>=?2
                       GROUP BY turn ORDER BY max(id) DESC";
            let turns: Vec<(String, String)> = rt.db.with(|c| {
                c.prepare(sql)?.query_map(params![session, seq], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
            })?;
            let Some((_, prompt)) = turns.first().cloned() else {
                bail!(Said::new("e.the_agent_has_changed_no_files_since"));
            };
            let filter = "undone IS NULL AND after_seq>=?2 AND turn=?3";
            let all = turns.iter().map(|(t, _)| files(rt, filter, params![session, seq, t]));
            (prompt, all.collect::<Result<_>>()?)
        }
    };
    // Prompt by prompt, so that a file that was changed between two of them is
    // noticed too.
    let mut then = HashMap::new();
    let mut outside = BTreeMap::new();
    for f in &mut turns {
        check(f, again, &mut then, &mut outside)?;
    }
    let agreed = match discard {
        Discard::No => false,
        Discard::All => true,
        Discard::Only(f) => outside.keys().all(|p| f.contains(p)),
    };
    if !outside.is_empty() && !agreed {
        let list: String = outside.iter().map(|(p, why)| format!("\n  {p}: {why}")).collect();
        let text = format!(
            "nothing was changed: these files were changed outside the file tools of the agent, by a command or a \
             person, and going back would discard that:{list}"
        );
        return Err(Outside { files: outside.into_keys().collect(), text }.into());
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

/// Whether every file is as the agent left it; `outside` gets those that are
/// not. `then` has files as they will be after what was checked before. Keeps
/// what is there now for doing it again.
fn check(
    all: &mut [File],
    again: bool,
    then: &mut HashMap<String, Option<Vec<u8>>>,
    outside: &mut BTreeMap<String, &str>,
) -> Result<()> {
    let mut wrong = vec![];
    for f in all {
        if is_no_file(Path::new(&f.path)) {
            wrong.push(format!("{}: something else is there now, such as a directory", f.path));
            continue;
        }
        let (current, later) = match then.remove(&f.path) {
            Some(b) => (b, true),
            None => (read(Path::new(&f.path))?, false),
        };
        let expected =
            if again { f.before.as_ref().map(sha256_hex) } else { Some(f.hash.clone()).filter(|h| h != GONE) };
        let differs = current.as_ref().map(sha256_hex) != expected;
        if !f.kept {
            wrong.push(format!("{}: it was too large to keep", f.path));
        } else if again && differs {
            wrong.push(format!("{}: it was changed since", f.path));
        } else if !again && (f.mixed || differs) {
            if current.as_ref().is_some_and(|b| b.len() > MAX_FILE) {
                wrong.push(format!("{}: it was changed outside the file tools and is too large to keep", f.path));
            }
            let why = if f.mixed || later {
                "changed between two changes of the agent"
            } else {
                "changed since the last change of the agent"
            };
            outside.entry(f.path.clone()).or_insert(why);
        }
        if !again {
            f.after = current;
        }
        then.insert(f.path.clone(), f.before.clone());
    }
    if !wrong.is_empty() {
        bail!(Said::new("e.nothing_was_changed_because_of").with("files", wrong.join("\n  ")));
    }
    Ok(())
}

/// Record which files were taken back, with what was there, or done again.
fn record(c: &Connection, session: &str, p: &Plan, only: Option<&[String]>) -> Result<()> {
    // Consecutive undos can complete within one millisecond. Keep batches
    // distinct even then, without changing the schema or the timestamp format.
    let undone = if p.again {
        None
    } else {
        let latest: Option<String> =
            c.query_row("SELECT max(undone) FROM file_changes WHERE session_id=?1", [session], |r| r.get(0))?;
        let mut at = now();
        if let Some(previous) = latest.filter(|l| l >= &at) {
            at = healix_core::fmt_time(
                previous.parse::<chrono::DateTime<chrono::Utc>>()? + chrono::Duration::milliseconds(1),
            );
        }
        Some(at)
    };
    for f in p.turns.iter().flatten().filter(|f| only.is_none_or(|o| o.contains(&f.path))) {
        for id in &f.rows {
            c.execute("UPDATE file_changes SET undone=?2 WHERE id=?1", params![id, undone])?;
        }
        if !p.again {
            c.execute("UPDATE file_changes SET after=?2 WHERE id=?1", params![f.rows.last(), f.after])?;
        }
    }
    c.execute("DELETE FROM undoing WHERE session_id=?1", [session])?;
    Ok(())
}

/// Replace one file, if it is still as expected. Returns the permissions, which
/// a file that is removed takes with it.
async fn put(c: &Change, back: bool) -> Result<Option<std::fs::Permissions>> {
    let c = c.clone();
    let late = Arc::new(AtomicBool::new(false));
    let stop = late.clone();
    let r = on_disk(move || {
        let (from, to) = if back { (&c.to, &c.from) } else { (&c.from, &c.to) };
        let p = Path::new(&c.path);
        if from == to {
            return Ok(None);
        }
        let mode = std::fs::metadata(p).ok().map(|m| m.permissions());
        if real(p) != p || read(p)? != *from {
            bail!(Said::new("e.it_was_changed_since").with("path", &c.path));
        }
        // Nobody waits for this any more.
        if stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        match to {
            Some(b) => healix_platform::file::replace(p, b)?,
            None => std::fs::remove_file(p).with_context(|| c.path.clone())?,
        }
        Ok(mode)
    })
    .await;
    late.store(true, Ordering::Relaxed);
    r
}

async fn carry_out<T>(
    rt: &Runtime,
    session: &str,
    p: Plan,
    also: impl FnOnce(&Connection, &[String]) -> Result<T>,
) -> Result<(Done, T)> {
    let mut done: Vec<(&Change, Option<std::fs::Permissions>)> = vec![];
    let mut failed = None;
    for c in &p.changes {
        match put(c, false).await {
            Ok(mode) => done.push((c, mode)),
            Err(e) => {
                failed = Some(e.context(c.path.clone()));
                break;
            }
        }
    }
    let files: Vec<String> = p.changes.iter().map(|c| c.path.clone()).collect();
    let e = match failed {
        Some(e) => e,
        None => {
            let r = rt.db.tx(|c| {
                record(c, session, &p, None)?;
                also(c, &files)
            });
            match r {
                Ok(out) => return Ok((Done { prompt: p.prompt, files }, out)),
                Err(e) => e,
            }
        }
    };
    if e.is::<Stalled>() {
        return Err(e.context(Said::new("e.it_was_given_up")));
    }
    // Not by half: what was done goes back.
    let mut stuck: Vec<String> = vec![];
    let mut why = vec![];
    for (c, mode) in done.iter().rev() {
        match put(c, true).await {
            Ok(_) => {
                if let Some(m) = mode {
                    let _ = std::fs::set_permissions(&c.path, m.clone());
                }
            }
            Err(b) if b.is::<Stalled>() => return Err(e.context(Said::new("e.it_was_given_up"))),
            Err(b) => {
                stuck.push(c.path.clone());
                why.push(format!("{b:#}"));
            }
        }
    }
    if stuck.is_empty() {
        // If this fails too, the next look finds every file as it was.
        if let Err(d) = rt.db.exec("DELETE FROM undoing WHERE session_id=?1", [session]) {
            tracing::warn!("{session}: {d:#}");
        }
        bail!(Said::new("e.nothing_was_changed_failed").with("error", format!("{:#}", e)));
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
            note(rt.db.session_store(), c, session, &told)
        })
        .with_context(|| Said::new("e.this_could_not_be_recorded_changed_are").with("list", &list))?;
    bail!(
        Said::new("e.it_failed_halfway_the_conversation_stays_as")
            .with("error", format!("{:#}", e))
            .with("list", &list)
            .with("reasons", why.join("\n  "))
    )
}

/// Tell the model with its next request. Only while nothing runs.
pub fn note(store: &dyn healix_storage::SessionStore, c: &Connection, session: &str, text: &str) -> Result<()> {
    let m = serde_json::to_string(&Message::notice(&healix_core::redact::redact(text)))?;
    store.append(c, session, "user", &m, &now())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_disk_that_does_not_answer_is_not_waited_for() {
        let begin = std::time::Instant::now();
        let slow = on_disk(|| {
            std::thread::sleep(Duration::from_secs(4));
            Ok(())
        });
        assert!(slow.await.unwrap_err().is::<Stalled>());
        assert!(begin.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_file_has_one_name_before_and_after_it_exists() {
        let d = tempfile::tempdir().unwrap();
        for p in ["new.txt", "a/b/한글.txt"] {
            let p = d.path().join(p);
            let before = real(&p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "x").unwrap();
            assert_eq!(before, real(&p));
            assert!(!before.to_string_lossy().starts_with(r"\\?\"), "{before:?}");
        }
    }
}
