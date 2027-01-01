//! Durable conversations.
use crate::image::{FOLLOWS, READ};
use crate::prompt::Frame;
use anyhow::{Result, bail};
use healix_core::config::{Profile, SessionPreset};
use healix_core::i18n::Said;
use healix_core::{new_id, now};
use healix_providers::{Message, ToolCall, Usage};
use healix_storage::Db;
use healix_storage::rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// A session that is open in this process.
pub struct Session {
    pub id: String,
    pub workspace: PathBuf,
    pub profile: Profile,
    pub incident: Option<String>,
    /// Nesting level of subagents.
    pub depth: u8,
    pub settings: SessionPreset,
    /// Set to stop at the next safe point between steps.
    pub pause: AtomicBool,
    /// Shared with what replaces this one when settings change meanwhile.
    pub live: Arc<Mutex<Live>>,
}

/// Tools the model has loaded, in that order. A new one stands last, so that
/// the list before it stays as it was.
#[derive(Debug, Clone, Default)]
pub struct Loaded(Vec<String>);
impl Loaded {
    pub fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|n| n == name)
    }
    pub fn insert(&mut self, name: String) {
        if !self.contains(&name) {
            self.0.push(name);
        }
    }
    pub fn names(&self) -> &[String] {
        &self.0
    }
}
impl Extend<String> for Loaded {
    fn extend<I: IntoIterator<Item = String>>(&mut self, names: I) {
        names.into_iter().for_each(|n| self.insert(n));
    }
}

/// State that matters only while the session is open, except `activated`,
/// `seen` and `made`, which are part of the checkpoint, and `frame`, which is stored.
#[derive(Default)]
pub struct Live {
    /// Controller consent, never stored or copied to a child.
    pub auto: crate::auto::Auto,
    /// Signed or encrypted reasoning by message sequence, never checkpointed.
    pub(crate) replay: HashMap<i64, Value>,
    /// On-demand tools the model has loaded.
    pub activated: Loaded,
    /// The instructions this conversation began with.
    pub frame: Option<Arc<Frame>>,
    /// Scopes the operator allowed for this session.
    pub allowed: HashSet<String>,
    /// Files as last seen by the model.
    pub seen: HashMap<PathBuf, crate::tools::body::Seen>,
    /// Files that it has made and may remove again.
    pub made: crate::made::Made,
    /// Remarks for the model, added to the conversation at the next step.
    pub inbox: Vec<String>,
    /// Messages with pictures, added after them.
    pub images: Vec<Message>,
    /// What the current turn runs as, which decides on the model.
    pub task: String,
    /// How the model counts.
    pub measure: crate::context::Measure,
    /// Calls in the latest answer, which share the room for results.
    pub calls: usize,
    /// Held during a turn: two at once would mix up the conversation.
    pub busy: Arc<tokio::sync::Mutex<()>>,
    /// The prompt that is being worked on. Subagents share that of their parent.
    pub turn: Option<Turn>,
    /// Whether the hooks for the start have run.
    pub greeted: bool,
    /// Why hooks of the project do not run, as far as the person has heard of
    /// it: the state, whether calls ask because of it, and the last decision.
    pub hooks_told: HashSet<(crate::project_hooks::State, bool, String)>,
    /// What was said about descriptions of subagents.
    pub remarks: HashSet<String>,
    /// Changes the profile while a task runs.
    pub permission: Option<Profile>,
    /// Edits of files in the workspace need no approval, as if a person had
    /// approved the first one for the session.
    pub accept_edits: bool,
    /// Of a subagent: the session that started it, which it never exceeds.
    pub above: Option<Above>,
    /// While it is set, everything is judged as read-only. Subagents share it
    /// with their parent, so that it also holds for one that runs already.
    pub planning: Arc<AtomicBool>,
    /// A plan that nobody was there to decide on. It is the result of the turn.
    pub plan: Option<String>,
    /// How long this turn has waited for people to read a plan.
    pub waited: Duration,
    /// The list of operations that a tool waits for. It tells the answer.
    pub proposing: Option<String>,
    /// The settings let `interactive` edit files without asking.
    pub auto_edits: bool,
    /// Of a subagent that was started to only read: nothing raises its level,
    /// nor that of those below it. See [`SessionInfo::only_reads`].
    pub only_reads: bool,
}

/// What a session may do now, for the subagents that it has started.
#[derive(Clone)]
pub struct Above {
    live: Arc<Mutex<Live>>,
    profile: Profile,
}
/// The level of a session, limited by all that are above it.
fn level(live: &Mutex<Live>, own: Profile, planning_counts: bool) -> Profile {
    let (own, above, edits) = {
        let live = live.lock().unwrap_or_else(|e| e.into_inner());
        if live.only_reads || planning_counts && live.planning.load(Ordering::SeqCst) {
            return Profile::ReadOnly;
        }
        (live.permission.unwrap_or(own), live.above.clone(), live.auto_edits)
    };
    above.map_or(own, |a| own.at_most(level(&a.live, a.profile, planning_counts), edits))
}

/// One prompt and the work on it, as the unit of undoing.
#[derive(Debug, Clone)]
pub struct Turn {
    /// The dispatcher claim that started this turn, shared with its subagents.
    pub attempt: Option<i64>,
    pub(crate) auto_blocked: bool,
    pub id: String,
    /// The session that a person sees.
    pub session: String,
    pub prompt: String,
    /// A person gave this work. Schedules, monitors and other agents did not.
    pub attended: bool,
    /// Nobody answered a request for approval of this work, so further ones do
    /// not hold it up. Subagents share it.
    pub unanswered: Arc<AtomicBool>,
    /// What of its commands needed approval, with the request for it.
    pub(crate) requested: Arc<Mutex<Vec<(String, String)>>>,
}
impl Turn {
    pub fn new(id: &str, session: &str, prompt: &str) -> Self {
        let prompt = healix_core::redact::redact(prompt).replace(char::is_control, " ");
        Self {
            id: id.into(),
            attempt: None,
            auto_blocked: false,
            session: session.into(),
            prompt: healix_core::text::fit(prompt.trim(), 80),
            attended: true,
            unanswered: Default::default(),
            requested: Default::default(),
        }
    }
}

impl Session {
    /// The profile that applies now.
    pub fn permission(&self) -> Profile {
        level(&self.live, self.profile, true)
    }
    /// The profile that applies when planning has ended.
    pub fn permission_after(&self) -> Profile {
        level(&self.live, self.profile, false)
    }
    /// Never permit more than `parent` does at the moment, and plan with it.
    pub fn follow(&self, parent: &Session) {
        let above = Above { live: parent.live.clone(), profile: parent.profile };
        let planning = parent.live().planning.clone();
        let mut live = self.live();
        (live.above, live.planning) = (Some(above), planning);
    }
    pub fn planning(&self) -> bool {
        self.live().planning.load(Ordering::SeqCst)
    }
    pub(crate) fn restore_replay(&self, active: &mut [(i64, Message)]) {
        let mut live = self.live();
        live.replay.retain(|seq, _| active.binary_search_by_key(seq, |(n, _)| *n).is_ok());
        for (seq, m) in active {
            if let Message::Assistant { meta, .. } = m
                && let Some(saved) = live.replay.get(seq)
            {
                meta.clone_from(saved);
            }
        }
    }

    pub fn live(&self) -> std::sync::MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub parent_id: Option<String>,
    pub kind: String,
    pub title: String,
    pub workspace: String,
    pub profile: Profile,
    pub status: String,
    pub objective: String,
    pub summary: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Part of the input that the service read from its cache, as it reports.
    pub cached_tokens: u64,
    pub created_at: String,
    pub updated_at: String,
    pub name: Option<String>,
    pub description: String,
    pub labels: Vec<String>,
    /// Session profile it was created from.
    pub preset: String,
    pub state: String,
    pub settings: SessionPreset,
    pub incident_id: Option<String>,
    /// Nothing is changed until a person has agreed to a plan. `profile` is
    /// the one from before.
    pub planning: bool,
}

impl SessionInfo {
    /// Whether it is a subagent that was started to only read. That stands in
    /// its settings, which nobody changes later, unlike `profile`.
    pub fn only_reads(&self) -> bool {
        self.kind == "subagent" && self.settings.permission == Some(Profile::ReadOnly)
    }
    /// Name if it has one, otherwise a short identifier.
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.id[self.id.len().saturating_sub(8)..].to_string())
    }
}

/// Everything that can be chosen for a new session.
#[derive(Debug, Clone, Default)]
pub struct NewSession {
    pub kind: String,
    pub workspace: PathBuf,
    pub profile: Profile,
    pub parent: Option<String>,
    pub name: Option<String>,
    pub description: String,
    pub labels: Vec<String>,
    pub preset: String,
    pub settings: SessionPreset,
    pub incident: Option<String>,
    pub planning: bool,
}

fn profile_name(p: Profile) -> String {
    serde_json::to_value(p).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

fn check_name(n: &str) -> Result<()> {
    let ok = !n.is_empty()
        && n.chars().count() <= 64
        && n.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c))
        && !n.starts_with('-');
    if ok { Ok(()) } else { bail!(Said::new("e.a_session_name_may_contain_letters_digits")) }
}

#[derive(Clone)]
pub struct Sessions {
    pub db: Db,
}

/// How far an export in parts has come.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Exported {
    seq: i64,
    /// When the last tool call began, and its id.
    tool: (String, String),
}

/// Without metadata of the provider, which may contain private reasoning.
fn portable(m: &Message) -> Result<Value> {
    let mut v = serde_json::to_value(m)?;
    if let Some(o) = v.as_object_mut() {
        o.remove("meta");
    }
    Ok(v)
}

impl Sessions {
    pub fn create(&self, kind: &str, workspace: &Path, profile: Profile, parent: Option<&str>) -> Result<SessionInfo> {
        self.create_with(NewSession {
            kind: kind.into(),
            workspace: workspace.into(),
            profile,
            parent: parent.map(String::from),
            preset: "coding".into(),
            ..Default::default()
        })
    }

    pub fn create_with(&self, n: NewSession) -> Result<SessionInfo> {
        self.create_as(&new_id("ses"), n)
    }
    /// With an id that the caller can find again.
    pub fn create_as(&self, id: &str, n: NewSession) -> Result<SessionInfo> {
        if let Some(name) = &n.name {
            check_name(name)?;
            if self.db.count("SELECT count(*) FROM sessions WHERE name=?1", [name])? > 0 {
                bail!(Said::new("e.a_session_named_already_exists").with("name", format!("{:?}", name)));
            }
        }
        self.db.tx(|db| {
            db.execute(
                "INSERT INTO sessions(id,parent_id,kind,workspace,profile,created_at,updated_at,name,description,labels,preset,settings,incident_id,planning,title)
                 VALUES(?1,?2,?3,?4,?5,?6,?6,?7,?8,?9,?10,?11,?12,?13,coalesce(?7,''))",
                params![
                    id, n.parent, n.kind, n.workspace.to_string_lossy(), profile_name(n.profile), now(), n.name, n.description,
                    serde_json::to_string(&n.labels)?, n.preset, serde_json::to_string(&n.settings)?, n.incident, n.planning
                ],
            )?;
            if let Some(effort) = n.settings.effort.as_deref() {
                db.execute("INSERT INTO kv VALUES(?1,?2,?3)",params![format!("session.effort.{id}"),effort,now()])?;
            }
            Ok(())
        })?;
        self.get(id)
    }

    pub fn rename(&self, id: &str, name: Option<&str>) -> Result<()> {
        if let Some(n) = name {
            check_name(n)?;
            if self.db.count("SELECT count(*) FROM sessions WHERE name=?1 AND id<>?2", params![n, id])? > 0 {
                bail!(Said::new("e.a_session_named_already_exists").with("name", format!("{:?}", n)));
            }
        }
        self.db.exec("UPDATE sessions SET name=?2 WHERE id=?1", params![id, name])?;
        Ok(())
    }

    pub fn set_state(&self, id: &str, state: &str) -> Result<bool> {
        Ok(self.db.exec("UPDATE sessions SET state=?2 WHERE id=?1 AND state<>?2", params![id, state])? > 0)
    }

    pub fn update_settings(&self, id: &str, s: &SessionPreset) -> Result<()> {
        self.db.tx(|db| {
            db.execute("UPDATE sessions SET settings=?2 WHERE id=?1", params![id, serde_json::to_string(s)?])?;
            let key = format!("session.effort.{id}");
            if let Some(effort) = s.effort.as_deref() {
                db.execute("INSERT OR REPLACE INTO kv VALUES(?1,?2,?3)", params![key, effort, now()])?;
            } else {
                db.execute("DELETE FROM kv WHERE key=?1", [key])?;
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn set_planning(&self, id: &str, planning: bool) -> Result<()> {
        self.db.exec("UPDATE sessions SET planning=?2 WHERE id=?1", params![id, planning])?;
        Ok(())
    }

    /// Remove a session and its conversation. Audit and incident records stay.
    pub fn delete(&self, id: &str) -> Result<()> {
        self.db.tx(|db| {
            db.execute("DELETE FROM session_events WHERE session_id=?1", [id])?;
            db.execute("DELETE FROM kv WHERE key=?1", [format!("session.effort.{id}")])?;
            db.execute("DELETE FROM kv WHERE key=?1", [format!("session.quarantine.{id}")])?;
            db.execute("DELETE FROM sessions WHERE id=?1", [id])?;
            Ok(())
        })?;
        self.db.clean_transcripts()
    }

    const COLS: &str = "id,parent_id,kind,title,workspace,profile,status,objective,summary,input_tokens,output_tokens,created_at,updated_at,name,description,labels,preset,state,settings,incident_id,cached_tokens,planning,(SELECT value FROM kv WHERE key='session.effort.'||sessions.id)";

    fn map(r: &healix_storage::rusqlite::Row) -> healix_storage::rusqlite::Result<SessionInfo> {
        let p: String = r.get(5)?;
        let mut settings: SessionPreset = serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default();
        settings.effort = r.get(22)?;
        Ok(SessionInfo {
            id: r.get(0)?,
            parent_id: r.get(1)?,
            kind: r.get(2)?,
            title: r.get(3)?,
            workspace: r.get(4)?,
            profile: serde_json::from_value(json!(p)).unwrap_or(Profile::ReadOnly),
            status: r.get(6)?,
            objective: r.get(7)?,
            summary: r.get(8)?,
            input_tokens: r.get::<_, i64>(9)? as u64,
            output_tokens: r.get::<_, i64>(10)? as u64,
            created_at: r.get(11)?,
            updated_at: r.get(12)?,
            name: r.get(13)?,
            description: r.get(14)?,
            labels: serde_json::from_str(&r.get::<_, String>(15)?).unwrap_or_default(),
            preset: r.get(16)?,
            state: r.get(17)?,
            settings,
            incident_id: r.get(19)?,
            cached_tokens: r.get::<_, i64>(20)? as u64,
            planning: r.get(21)?,
        })
    }

    /// Find by full identifier or unique suffix, which is the varying part.
    pub fn get(&self, id: &str) -> Result<SessionInfo> {
        let find = |which: &str| -> Result<Vec<SessionInfo>> {
            let sql = format!("SELECT {} FROM sessions WHERE {which}", Self::COLS);
            self.db.read(|c| c.prepare(&sql)?.query_map([id], Self::map)?.collect())
        };
        // An exact name wins over an identifier, and both over the end of one,
        // for which every session has to be looked at.
        let mut v = find("id=?1 OR name=?1 ORDER BY name IS ?1 DESC LIMIT 1")?;
        if v.is_empty() && id.len() >= 4 {
            v = find("id LIKE '%'||?1 LIMIT 2")?;
        }
        match v.len() {
            1 => Ok(v.remove(0)),
            0 => bail!(Said::new("e.no_session").with("id", format!("{:?}", id))),
            _ => bail!(Said::new("e.matches_several_sessions").with("id", format!("{:?}", id))),
        }
    }

    pub fn list(&self, limit: usize, archived: bool) -> Result<Vec<SessionInfo>> {
        let sql = format!(
            "SELECT {} FROM sessions WHERE status='active' OR ?2 ORDER BY updated_at DESC, id DESC LIMIT ?1",
            Self::COLS
        );
        self.db.read(|c| c.prepare(&sql)?.query_map(params![limit as i64, archived], Self::map)?.collect())
    }

    /// Newest first, with the identifier breaking timestamp ties. Bind the
    /// literal search term so that '%' and '_' are ordinary characters.
    pub fn list_page(
        &self,
        before: Option<(&str, &str)>,
        limit: usize,
        all: bool,
        running: bool,
        cwd: Option<&str>,
        search: (&str, bool),
    ) -> Result<Vec<SessionInfo>> {
        let (search, search_workspace) = search;
        let range = if before.is_some() { "(updated_at,id) < (?1,?2)" } else { "1" };
        let sql = format!(
            "SELECT {} FROM sessions WHERE {range}
             AND (?3 OR (status='active' AND kind<>'subagent'))
             AND (NOT ?4 OR (status='active' AND state IN ('running','waiting_for_input','waiting_for_approval')))
             AND (?5 IS NULL OR workspace=?5)
             AND (?6='' OR instr(lower(id),lower(?6)) OR instr(lower(name),lower(?6)) OR instr(lower(title),lower(?6))
                  OR (?8 AND instr(lower(workspace),lower(?6))))
             ORDER BY updated_at DESC,id DESC LIMIT ?7",
            Self::COLS
        );
        let (time, id) = before.unwrap_or_default();
        self.db.read(|c| {
            c.prepare_cached(&sql)?
                .query_map(params![time, id, all, running, cwd, search, limit as i64, search_workspace], Self::map)?
                .collect()
        })
    }

    /// Resolve only the directory page requested by the server. IDs are exact,
    /// never names or the varying suffix accepted at the command line.
    pub fn directory(&self, ids: &[&str]) -> Result<Vec<SessionInfo>> {
        let sql = format!(
            "SELECT {} FROM sessions WHERE id IN (SELECT value FROM json_each(?1))
             AND kind <> 'subagent' ORDER BY id",
            Self::COLS
        );
        let ids = serde_json::to_string(ids)?;
        self.db.read(|c| c.prepare_cached(&sql)?.query_map([ids], Self::map)?.collect())
    }

    /// The subagents of a session, and theirs.
    pub fn below(&self, id: &str) -> Result<Vec<String>> {
        let sql =
            "WITH RECURSIVE below(id) AS (SELECT ?1 UNION SELECT s.id FROM sessions s JOIN below b ON s.parent_id=b.id
                     WHERE s.kind='subagent') SELECT id FROM below WHERE id<>?1";
        self.db.read(|c| c.prepare(sql)?.query_map([id], |r| r.get(0))?.collect())
    }

    /// Most recent conversation started by a person.
    pub fn latest_chat(&self) -> Result<Option<SessionInfo>> {
        Ok(self.list(200, false)?.into_iter().find(|s| s.kind == "chat"))
    }

    pub fn append(&self, id: &str, m: &Message) -> Result<i64> {
        self.put(id, m, true)
    }

    /// Add what nobody has said now, so that the conversation does not count as
    /// the one that somebody was last at.
    pub fn append_aside(&self, id: &str, m: &Message) -> Result<i64> {
        self.put(id, m, false)
    }

    fn put(&self, id: &str, m: &Message, now_at: bool) -> Result<i64> {
        let role = match m {
            Message::User { .. } => "user",
            Message::Assistant { .. } => "assistant",
            Message::Tool { .. } => "tool",
        };
        let t = now();
        let body = match m {
            Message::Assistant { text, tool_calls, .. } => serde_json::to_string(&Message::Assistant {
                text: text.clone(),
                tool_calls: tool_calls.clone(),
                meta: m.durable_meta(),
            })?,
            _ => serde_json::to_string(m)?,
        };
        self.db.message_tx(id, &body, |c, put| {
            let seq = put(role, &t)?;
            if now_at {
                c.execute("UPDATE sessions SET updated_at=?2 WHERE id=?1", params![id, t])?;
            }
            Ok(seq)
        })
    }

    /// Messages in model context, oldest first, with their sequence numbers.
    pub fn active(&self, id: &str) -> Result<Vec<(i64, Message)>> {
        let mut active = self.load(id, true)?;
        // Also protect requests from legacy rows without rewriting history.
        for (_, m) in &mut active {
            let safe = m.durable_meta();
            if let Message::Assistant { meta, .. } = m {
                *meta = safe;
            }
        }
        Ok(active)
    }
    /// The complete conversation, including compacted parts, but not what a
    /// person has gone back over.
    pub fn history(&self, id: &str) -> Result<Vec<(i64, Message)>> {
        self.load(id, false)
    }
    pub fn history_page(&self, id: &str, before: i64, limit: usize) -> Result<Vec<(i64, Message)>> {
        self.db.history_page(id, before, limit)?.into_iter().map(|(s, b)| Ok((s, serde_json::from_str(&b)?))).collect()
    }
    fn load(&self, id: &str, active: bool) -> Result<Vec<(i64, Message)>> {
        let rows = self.db.messages(id, active)?;
        rows.into_iter().map(|(s, b)| Ok((s, serde_json::from_str(&b)?))).collect()
    }

    pub fn set_objective(&self, id: &str, text: &str) -> Result<()> {
        self.db.exec(
            "UPDATE sessions SET objective=?2, title=CASE WHEN title='' THEN ?3 ELSE title END WHERE id=?1 AND objective=''",
            params![id, text, healix_core::text::fit(text, 60)],
        )?;
        Ok(())
    }
    pub fn set_title(&self, id: &str, title: &str) -> Result<()> {
        // An empty title goes back to an automatic one.
        self.db.exec(
            "UPDATE sessions SET title=?2, titled=CASE WHEN ?2='' THEN 0 ELSE -1 END WHERE id=?1",
            params![id, title],
        )?;
        Ok(())
    }
    /// Count one answer of a model for the session and the day.
    pub fn add_usage(&self, id: &str, model: &str, u: &Usage) -> Result<()> {
        self.db.tx(|c| Self::count_usage(c, id, model, u, &now()[..10]))
    }

    /// Count a request on its own from now on: nobody has to wait, and who
    /// stops waiting or is dropped loses nothing. A failure is only logged, as
    /// it says nothing about the answer. The day is that of this call.
    pub(crate) fn keep_usage(&self, id: &str, model: &str, u: &Usage) -> JoinHandle<()> {
        self.keep_usage_of(id, model, u, now())
    }
    fn keep_usage_of(&self, id: &str, model: &str, u: &Usage, at: String) -> JoinHandle<()> {
        let (all, id, model, u) = (self.clone(), id.to_string(), model.to_string(), *u);
        tokio::spawn(async move {
            if let Err(e) = all.when_free(&id, &model, &u, &at, &CancellationToken::new()).await {
                let cost = u.cost_picousd.map_or("unknown".into(), |n| format!("{n} picodollars"));
                tracing::warn!("usage of {model} for {id} is not recorded, cost {cost}: {e:#}");
            }
        })
    }

    /// Wait for them, so that what follows sees the numbers, but not for long
    /// behind a database that is busy, and less after a stop. They go on.
    pub(crate) async fn kept(work: Vec<JoinHandle<()>>, cancel: &CancellationToken) {
        let stopped = async {
            cancel.cancelled().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        tokio::select! {
            biased;
            _ = futures::future::join_all(work) => {}
            _ = stopped => {}
            _ = tokio::time::sleep(Duration::from_secs(45)) => {}
        }
    }

    /// Count an answer whose result stands whether or not that succeeds.
    pub async fn count_answer(&self, id: &str, model: &str, u: &Usage, cancel: &CancellationToken) {
        Self::kept(vec![self.keep_usage(id, model, u)], cancel).await;
    }

    /// Count the answer of a turn. False if the turn was stopped.
    pub(crate) async fn record_answer_usage(
        &self,
        id: &str,
        model: &str,
        u: &Usage,
        cancel: &CancellationToken,
    ) -> Result<bool> {
        let at = now();
        let done = self.when_free(id, model, u, &at, cancel).await?;
        if done.is_none() && u.cost_picousd.is_some() {
            // What was paid is paid. The turn does not wait for it.
            drop(self.keep_usage_of(id, model, u, at));
        }
        Ok(done.unwrap_or(false))
    }

    /// Keep it in memory while SQLite is busy. Retry only a refused BEGIN
    /// IMMEDIATE, never the model request, the statements or COMMIT. `None` if
    /// it was given up for a stop.
    async fn when_free(
        &self,
        id: &str,
        model: &str,
        u: &Usage,
        at: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<bool>> {
        use healix_storage::rusqlite::{Error, ErrorCode};
        let until = tokio::time::Instant::now() + Duration::from_secs(40);
        let mut delay = Duration::from_millis(50);
        loop {
            let mut entered = false;
            let result = self.db.tx(|c| {
                entered = true;
                let goes_on = !cancel.is_cancelled();
                // What was paid is paid, whatever becomes of the answer.
                if goes_on || u.cost_picousd.is_some() {
                    Self::count_usage(c, id, model, u, &at[..10])?;
                }
                Ok(goes_on)
            });
            let e = match result {
                Ok(goes_on) => return Ok(Some(goes_on)),
                Err(e) => e,
            };
            if entered || e.downcast_ref::<Error>().and_then(Error::sqlite_error_code) != Some(ErrorCode::DatabaseBusy)
            {
                return Err(e);
            }
            if tokio::time::Instant::now() + delay >= until {
                return Err(e);
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(None),
                _ = tokio::time::sleep(delay) => {}
            }
            if tokio::time::Instant::now() >= until {
                return Err(e);
            }
            delay = (delay * 2).min(Duration::from_secs(1));
        }
    }

    fn count_usage(
        c: &healix_storage::rusqlite::Connection,
        id: &str,
        model: &str,
        u: &Usage,
        day: &str,
    ) -> Result<()> {
        let (input, output, cached) = (i64::try_from(u.input)?, i64::try_from(u.output)?, i64::try_from(u.cached)?);
        let writes = i64::try_from(u.cache_write)?;
        let fresh = input - cached;
        // What the service said wins, so nothing is left to be estimated.
        let known = u.cost_picousd.is_none() && !u.incomplete && (input > 0 || output > 0) && fresh >= writes;
        let picousd = u.cost_picousd.map(i64::try_from).transpose()?;
        c.execute(
            "UPDATE sessions SET input_tokens=input_tokens+?2, output_tokens=output_tokens+?3,
                 cached_tokens=cached_tokens+?4 WHERE id=?1",
            params![id, input, output, cached],
        )?;
        c.execute(
            "INSERT INTO usage_daily(day,model,session_id,requests,input,output,cached,metered,fresh,cache_read,cache_write,generated,
             reported,reported_picousd)
             VALUES(?1,?2,?3,1,?4,?5,?6,?7,?7*(?4-?6-?8),?7*?6,?7*?8,?7*?5,?9,?10)
             ON CONFLICT DO UPDATE SET requests=requests+1, input=input+?4, output=output+?5, cached=cached+?6,
             metered=metered+excluded.metered, fresh=fresh+excluded.fresh, cache_read=cache_read+excluded.cache_read,
             cache_write=cache_write+excluded.cache_write, generated=generated+excluded.generated,
             reported=reported+excluded.reported, reported_picousd=reported_picousd+excluded.reported_picousd",
            params![day, model, id, input, output, cached, known, writes, picousd.is_some(), picousd.unwrap_or(0)],
        )?;
        Ok(())
    }

    /// The instructions the conversation began with, if it has begun.
    pub fn frame(&self, id: &str) -> Result<Option<Frame>> {
        Ok(self.stored_frame(id)?.filter(Frame::begun))
    }
    /// Also what is only kept for the next beginning.
    pub(crate) fn stored_frame(&self, id: &str) -> Result<Option<Frame>> {
        let row = self.db.row("SELECT frame FROM sessions WHERE id=?1", [id])?;
        Ok(row.and_then(|r| serde_json::from_str(r["frame"].as_str()?).ok()))
    }
    pub fn set_frame(&self, id: &str, f: &Frame) -> Result<()> {
        self.db.exec("UPDATE sessions SET frame=?2 WHERE id=?1", params![id, serde_json::to_string(f)?])?;
        Ok(())
    }
    pub fn archive(&self, id: &str, archived: bool) -> Result<()> {
        let s = if archived { "archived" } else { "active" };
        self.db.exec("UPDATE sessions SET status=?2 WHERE id=?1", params![id, s])?;
        Ok(())
    }

    /// Move everything up to `last_seq` out of the active context. `seen` is
    /// the latest message that the summary was made from, `next` what the new
    /// beginning has to know of the old one.
    pub fn compact(&self, id: &str, last_seq: i64, seen: i64, summary: &str, next: Option<Frame>) -> Result<()> {
        let next = next.map_or(Ok(String::new()), |f| serde_json::to_string(&f))?;
        self.db.tx(|c| {
            let there: bool = c.query_row(
                "SELECT count(*)>0 FROM messages WHERE session_id=?1 AND seq=?2 AND active=1 AND rewound IS NULL",
                params![id, seen],
                |r| r.get(0),
            )?;
            if !there {
                bail!(Said::new("e.the_conversation_has_changed_meanwhile"));
            }
            // For going back to a point before this.
            c.execute(
                "INSERT INTO compactions(session_id,seq,cut,summary,frame)
                 SELECT id,?2,?3,summary,frame FROM sessions WHERE id=?1 ON CONFLICT DO UPDATE SET cut=excluded.cut",
                params![id, seen, last_seq],
            )?;
            c.execute("UPDATE messages SET active=0 WHERE session_id=?1 AND seq<=?2", params![id, last_seq])?;
            // The beginning is new anyway, so what changed since can go in.
            c.execute("UPDATE sessions SET summary=?2, frame=?3 WHERE id=?1", params![id, summary, next])?;
            Ok(())
        })
    }

    /// A message as it was stored first.
    pub fn whole(&self, seq: i64) -> Result<Message> {
        let body = self.db.message(seq)?;
        Ok(serde_json::from_str(&body)?)
    }
    /// What the model gets to see of these messages from now on.
    pub fn shorten(&self, id: &str, msgs: &[(i64, Message)]) -> Result<()> {
        for (seq, m) in msgs {
            let body = serde_json::to_string(m)?;
            self.db.shorten_message(id, *seq, &body)?;
        }
        Ok(())
    }

    /// Copy a session so that both can continue independently. Processes,
    /// approvals, locks and schedules stay with the original.
    ///
    /// While the original is `busy`, its unfinished step is left out.
    pub fn branch(&self, id: &str, name: Option<&str>, history: bool, busy: bool) -> Result<SessionInfo> {
        let s = self.get(id)?;
        let new = self.create_with(NewSession {
            kind: s.kind.clone(),
            workspace: s.workspace.clone().into(),
            profile: s.profile,
            parent: Some(s.id.clone()),
            name: name.map(String::from),
            description: s.description.clone(),
            labels: s.labels.clone(),
            preset: s.preset.clone(),
            settings: s.settings.clone(),
            incident: None,
            planning: s.planning,
        })?;
        if !history {
            return Ok(new);
        }
        let end = if busy { self.open_step(&s.id)? } else { None }.unwrap_or(i64::MAX);
        let frame = match self.stored_frame(&s.id)? {
            Some(f) => serde_json::to_string(&f.copied())?,
            None => String::new(),
        };
        let copied = self.db.tx(|c| {
            self.db.session_store().fork(c, &s.id, &new.id, end)?;
            c.execute(
                "UPDATE sessions SET title=?2, objective=?3, summary=?4, frame=?5 WHERE id=?1",
                params![new.id, format!("{} (branch)", s.title), s.objective, s.summary, frame],
            )?;
            // What was before the summary stays with the original.
            c.execute(
                "INSERT INTO compactions(session_id,seq,cut)
                 SELECT ?1,max(seq),coalesce(max(CASE WHEN active=0 THEN seq END),0) FROM messages
                 WHERE session_id=?1 HAVING ?2<>'' OR min(active)=0",
                params![new.id, s.summary],
            )?;
            // Work that goes on in the original is not that of the copy.
            if !busy {
                crate::steps::copy(c, &s.id, &new.id)?;
            }
            // With the same tools the copy begins like the original, so the
            // service can go on from what it has in its cache.
            c.execute(
                "INSERT INTO checkpoints SELECT ?2,'idle',0,json_object('activated',json_extract(state,'$.activated')),updated_at
                 FROM checkpoints WHERE session_id=?1",
                params![s.id, new.id],
            )?;
            Ok(())
        });
        if let Err(error) = copied {
            self.delete(&new.id)?;
            return Err(error);
        }
        self.repair(&new.id)?;
        if busy {
            self.append(
                &new.id,
                &Message::notice(
                    "this conversation is a copy. The original session goes on with the work above; do not continue \
                     it here. Do only what the user asks from now on.",
                ),
            )?;
        }
        self.get(&new.id)
    }

    /// Where the last step begins if some of its calls have no result yet.
    fn open_step(&self, id: &str) -> Result<Option<i64>> {
        let msgs = self.active(id)?;
        let Some(at) = msgs.iter().rposition(|(_, m)| matches!(m, Message::Assistant { .. })) else { return Ok(None) };
        let Message::Assistant { tool_calls, .. } = &msgs[at].1 else { return Ok(None) };
        let done = |c: &ToolCall| {
            msgs[at + 1..].iter().any(|(_, m)| matches!(m, Message::Tool { call_id, .. } if *call_id == c.id))
        };
        Ok((!tool_calls.iter().all(done)).then_some(msgs[at].0))
    }

    /// Replace the summary of what is no longer in the context word for word.
    pub fn set_summary(&self, id: &str, text: &str) -> Result<()> {
        self.db.exec("UPDATE sessions SET summary=?2 WHERE id=?1", params![id, text])?;
        Ok(())
    }

    /// Portable form without provider-internal reasoning.
    pub fn export(&self, id: &str) -> Result<Value> {
        let s = self.get(id)?;
        let messages: Vec<Value> =
            self.history(&s.id)?.into_iter().map(|(_, m)| portable(&m)).collect::<Result<_>>()?;
        let tools = self.db.rows(
            "SELECT tool,risk,status,args,summary,duration_ms,started_at FROM tool_executions WHERE session_id=?1 AND rewound IS NULL ORDER BY started_at,id",
            [&s.id],
        )?;
        Ok(json!({"format": 1, "session": s, "messages": messages, "tool_executions": tools}))
    }

    /// The same in parts of about `most` bytes. With `next` there is more, and
    /// that is the `cursor` for it. What is added meanwhile comes at the end.
    /// An error if something was gone back over that an earlier part has.
    pub fn export_page(&self, id: &str, cursor: &Value, most: usize) -> Result<Value> {
        let changed = || Said::new("e.the_conversation_has_changed_meanwhile");
        let s = self.get(id)?;
        let from: Exported = match cursor {
            Value::Null => Exported::default(),
            c => serde_json::from_value(c.clone()).map_err(|_| anyhow::anyhow!(changed()))?,
        };
        let mut to = from.clone();
        let (mut messages, mut tools) = (vec![], vec![]);
        let (used, full) = (Cell::new(0), Cell::new(false));
        let fits = |v: &Value| {
            let n = used.get() + v.to_string().len();
            full.set(used.get() > 0 && n > most);
            used.set(n);
            !full.get()
        };
        'messages: loop {
            let next = self.db.rows(
                "SELECT seq FROM messages WHERE session_id=?1 AND seq>?2 AND rewound IS NULL ORDER BY seq LIMIT 200",
                params![s.id, to.seq],
            )?;
            if next.is_empty() {
                break;
            }
            for seq in next.iter().filter_map(|r| r["seq"].as_i64()) {
                let m = portable(&serde_json::from_str(&self.db.message(seq)?)?)?;
                if !fits(&m) {
                    break 'messages;
                }
                to.seq = seq;
                messages.push(m);
            }
        }
        // By time and id: rows before them may be removed at any time.
        'tools: while !full.get() {
            let next = self.db.rows(
                "SELECT id,started_at FROM tool_executions WHERE session_id=?1 AND (started_at,id)>(?2,?3)
                 AND rewound IS NULL ORDER BY started_at,id LIMIT 200",
                params![s.id, to.tool.0, to.tool.1],
            )?;
            if next.is_empty() {
                break;
            }
            for r in next {
                let (at, id) = (r["started_at"].as_str().unwrap_or_default(), r["id"].as_str().unwrap_or_default());
                let sql =
                    "SELECT tool,risk,status,args,summary,duration_ms,started_at FROM tool_executions WHERE id=?1";
                let Some(t) = self.db.row(sql, [id])? else { continue };
                if !fits(&t) {
                    break 'tools;
                }
                to.tool = (at.into(), id.into());
                tools.push(t);
            }
        }
        // Going back takes everything from one message on. So the last one that
        // was sent, and the last one here, tell of it.
        let gone = self.db.count(
            "SELECT (SELECT count(*) FROM (SELECT ?2 q UNION SELECT ?3) WHERE q>0 AND NOT EXISTS
                (SELECT 1 FROM messages WHERE seq=q AND session_id=?1 AND rewound IS NULL))
             + (SELECT count(*) FROM tool_executions WHERE id=?4 AND rewound IS NOT NULL)",
            params![s.id, from.seq, to.seq, from.tool.1],
        )?;
        if gone > 0 {
            bail!(changed());
        }
        let mut v = json!({"format": 1, "session": s, "messages": messages, "tool_executions": tools});
        if full.get() {
            v["next"] = json!(to);
        }
        Ok(v)
    }

    /// Record how far a turn has come. Phase `idle` means nothing is running.
    pub fn checkpoint(&self, id: &str, phase: &str, step: u32, state: &Value) -> Result<()> {
        self.db.exec(
            "INSERT INTO checkpoints VALUES(?1,?2,?3,?4,?5) ON CONFLICT(session_id) DO UPDATE SET phase=?2,step=?3,state=?4,updated_at=?5",
            params![id, phase, step, state.to_string(), now()],
        )?;
        Ok(())
    }
    pub fn load_checkpoint(&self, id: &str) -> Result<Option<Value>> {
        self.db.row("SELECT phase,step,state,updated_at FROM checkpoints WHERE session_id=?1", [id])
    }
    /// Tools that the model had loaded at the last checkpoint.
    pub fn loaded(&self, id: &str) -> Result<Loaded> {
        let mut out = Loaded::default();
        if let Some(c) = self.load_checkpoint(id)? {
            let names = c["state"]["activated"].as_array().into_iter().flatten();
            out.extend(names.filter_map(|v| v.as_str().map(String::from)));
        }
        Ok(out)
    }
    /// Files as the model had seen them at the last checkpoint.
    pub fn seen(&self, id: &str) -> Result<HashMap<PathBuf, crate::tools::body::Seen>> {
        let state = self.load_checkpoint(id)?.map(|mut c| c["state"]["seen"].take());
        // What cannot be read is read again by the model.
        Ok(state.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default())
    }
    /// Files that it had made at the last checkpoint.
    pub fn made(&self, id: &str) -> Result<crate::made::Made> {
        let state = self.load_checkpoint(id)?.map(|mut c| c["state"]["made"].take());
        Ok(state.map(crate::made::Made::read).unwrap_or_default())
    }
    /// Sessions whose turn never finished.
    pub fn interrupted(&self) -> Result<Vec<SessionInfo>> {
        let sql = format!(
            "SELECT {} FROM sessions WHERE status='active' AND id IN (SELECT session_id FROM checkpoints WHERE phase<>'idle')",
            Self::COLS
        );
        self.db.read(|c| c.prepare(&sql)?.query_map([], Self::map)?.collect())
    }

    /// Give every tool call an answer, even if its output was lost.
    pub fn repair(&self, id: &str) -> Result<usize> {
        self.repair_guarded(id, || Ok(()))
    }

    /// Persist a verification requirement before repairing any missing answer
    /// for an operation that could have changed something.
    pub fn repair_guarded(&self, id: &str, guard: impl FnOnce() -> Result<()>) -> Result<usize> {
        let msgs = self.active(id)?;
        let Some(at) = msgs.iter().rposition(|(_, m)| matches!(m, Message::Assistant { .. })) else { return Ok(0) };
        let Message::Assistant { tool_calls, .. } = &msgs[at].1 else { return Ok(0) };
        let answered: HashSet<&str> = msgs[at + 1..]
            .iter()
            .filter_map(|(_, m)| if let Message::Tool { call_id, .. } = m { Some(call_id.as_str()) } else { None })
            .collect();
        let open: Vec<&ToolCall> = tool_calls.iter().filter(|c| !answered.contains(c.id.as_str())).collect();
        let mut guard = Some(guard);
        for c in &open {
            // A provider may reuse a call id in a later answer. The execution
            // must belong to this answer, not to an earlier or rewound turn.
            let execution = self
                .db
                .row(
                    "SELECT status,mutates FROM tool_executions WHERE session_id=?1 AND call_id=?2
                     AND rewound IS NULL AND started_at >= (SELECT created_at FROM messages WHERE seq=?3)
                     ORDER BY started_at DESC, rowid DESC LIMIT 1",
                    params![id, c.id, msgs[at].0],
                )?
                .unwrap_or_default();
            let content = match execution["status"].as_str() {
                Some("ok") => {
                    "INTERRUPTED: this call succeeded but its output was lost. Inspect the current state before deciding whether to repeat it."
                }
                Some("error") => {
                    "INTERRUPTED: this call reported an error but its output was lost. It may have had effects. Inspect the current state before deciding whether to repeat it."
                }
                None | Some("denied") => "NOT EXECUTED: the program stopped before this call started.",
                Some(_) => {
                    "INTERRUPTED: this call had started when the program stopped. Its effect is unknown. Inspect the current state before deciding whether to repeat it."
                }
            };
            if execution["mutates"] == 1
                && execution["status"] != "denied"
                && let Some(check) = guard.take()
            {
                check()?;
            }
            self.append(
                id,
                &Message::Tool { call_id: c.id.clone(), name: c.name.clone(), content: content.into(), is_error: true },
            )?;
        }
        // Results are stored before the pictures they promise.
        let after = || msgs[at + 1..].iter().map(|(_, m)| m);
        let promised = after()
            .filter(
                |m| matches!(m, Message::Tool { name, content, .. } if name == "read" && content.ends_with(FOLLOWS)),
            )
            .count();
        let read = format!("{}{READ} ", Message::NOTICE);
        let there = after().filter(|m| !m.images().is_empty() && m.text().starts_with(&read)).count();
        let lost = Message::notice(
            "an image that you read did not reach this conversation, because the work was interrupted. \
             Read the file again if you need it.",
        );
        if promised > there && !after().any(|m| *m == lost) {
            self.append(id, &lost)?;
        }
        self.db.exec(
            "UPDATE tool_executions SET status='interrupted', finished_at=?2 WHERE session_id=?1 AND status='started'",
            params![id, now()],
        )?;
        Ok(open.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions() -> Sessions {
        Sessions { db: Db::memory().unwrap() }
    }

    #[test]
    fn opaque_blocks_and_unknown_metadata_stay_off_disk() -> Result<()> {
        let s = sessions();
        let id = s.create("chat", Path::new("/"), Profile::Supervised, None)?.id;
        for meta in [
            json!({"format":"anthropic", "model":"claude", "parts":[{"keep":{"type":"thinking","thinking":"private","signature":"opaque"}}]}),
            json!({"format":"openai", "model":"gpt", "parts":[{"keep":{"type":"reasoning","encrypted_content":"opaque"}}]}),
            json!({"reasoning_content":"unused"}),
            json!({"unknown":"not needed"}),
        ] {
            s.append(&id, &Message::Assistant { text: "done".into(), tool_calls: vec![], meta })?;
        }
        for (_, body) in s.db.messages(&id, true)? {
            assert!(serde_json::from_str::<Value>(&body)?.get("meta").is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_stop_does_not_undo_what_an_answer_cost() {
        let s = sessions();
        let id = s.create("chat", Path::new("/"), Profile::Supervised, None).unwrap().id;
        let stop = CancellationToken::new();
        stop.cancel();
        let count = || s.db.count("SELECT sum(requests*1000+reported_picousd) FROM usage_daily", []).unwrap();
        let mut u = Usage { input: 10, output: 5, ..Default::default() };
        assert!(!s.record_answer_usage(&id, "p/m", &u, &stop).await.unwrap());
        assert_eq!(count(), 0, "without an amount it is as before");
        u.cost_picousd = Some(9);
        assert!(!s.record_answer_usage(&id, "p/m", &u, &stop).await.unwrap(), "the turn ends all the same");
        assert_eq!(count(), 1009);

        // The day is the one on which it was priced, however long it waits.
        s.keep_usage_of(&id, "p/late", &u, "2026-01-31T23:59:59.999Z".into()).await.unwrap();
        let day = s.db.row("SELECT day FROM usage_daily WHERE model='p/late'", []).unwrap().unwrap();
        assert_eq!(day["day"], "2026-01-31");
    }

    /// Stopped while another program writes: the turn ends, the amount follows.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_busy_database_does_not_lose_an_amount() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        let s = Sessions { db: Db::open(&path).unwrap() };
        s.db.with(|c| c.busy_timeout(Duration::from_millis(25))).unwrap();
        let id = s.create("chat", dir.path(), Profile::Supervised, None).unwrap().id;
        let other = healix_storage::rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let stop = CancellationToken::new();
        stop.cancel();
        let u = Usage { input: 10, output: 5, cost_picousd: Some(9), ..Default::default() };
        let count = || s.db.count("SELECT sum(reported_picousd) FROM usage_daily", []).unwrap();
        assert!(!s.record_answer_usage(&id, "p/m", &u, &stop).await.unwrap());
        s.count_answer(&id, "p/m", &u, &stop).await;
        assert_eq!(count(), 0);
        other.execute_batch("ROLLBACK").unwrap();
        for _ in 0..400 {
            if count() == 18 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("never recorded: {}", count());
    }

    /// Exercise the real append and read paths, including JSON conversion.
    #[test]
    #[ignore = "manual SQLite timing, see docs/operations/performance.md"]
    fn session_baseline_messages() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.db");
        let open = || Sessions { db: Db::open(&path).unwrap() };
        let s = open();
        let id = s.create("chat", dir.path(), Profile::Supervised, None).unwrap().id;
        let message = Message::user("한글".repeat(170));
        let mut append = vec![];
        let mut seq = vec![];
        for _ in 0..3000 {
            let start = Instant::now();
            let n = s.append(&id, &message).unwrap();
            append.push(start.elapsed());
            seq.push(n);
        }
        s.compact(&id, seq[2899], seq[2999], "요약", None).unwrap();
        drop(s);

        let mut resume = vec![];
        let mut history = vec![];
        for _ in 0..11 {
            let start = Instant::now();
            let s = open();
            let session = s.get(&id).unwrap();
            let active = s.active(&id).unwrap();
            resume.push(start.elapsed());
            assert_eq!(session.summary, "요약");
            assert_eq!(active.len(), 100);
            assert_eq!(active[0].0, seq[2900]);

            let start = Instant::now();
            let all = s.history(&id).unwrap();
            history.push(start.elapsed());
            assert_eq!(all.len(), 3000);
            assert_eq!(all[2900..], active);
            assert_eq!(all[2999].1, message);
        }
        for (label, mut times) in [("append", append), ("resume active", resume), ("read history", history)] {
            times.sort_unstable();
            println!("{label} n={} median={:?} max={:?}", times.len(), times[times.len() / 2], times.last().unwrap());
        }
    }

    #[test]
    fn session_delete_succeeds_while_file_cleanup_is_pending() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let s = Sessions { db: Db::open(&dir.path().join("healix.db"))? };
        let id = s.create("chat", dir.path(), Profile::Supervised, None)?.id;
        s.append(&id, &Message::user("안녕"))?;
        let file = std::fs::read_dir(dir.path().join("sessions"))?.next().unwrap()?.path();
        std::fs::remove_file(&file)?;
        std::fs::create_dir(&file)?;
        s.delete(&id)?;
        assert!(s.get(&id).is_err());
        assert_eq!(s.db.count("SELECT count(*) FROM transcript_cleanup", [])?, 1);
        Ok(())
    }

    #[test]
    fn effort_preserves_legacy_presets_and_forks_independently() -> Result<()> {
        let sessions = sessions();
        let a = sessions.create("chat", Path::new("/work"), Profile::Supervised, None)?;
        let mut prefs = a.settings;
        prefs.deny_tools = vec!["exec".into()];
        prefs.effort = Some("high".into());
        sessions.update_settings(&a.id, &prefs)?;
        let row = sessions.db.row("SELECT settings AS raw FROM sessions WHERE id=?1", [&a.id])?.unwrap();
        let raw: Value = serde_json::from_str(row["raw"].as_str().unwrap())?;
        assert!(raw.get("effort").is_none());
        assert_eq!(raw["deny_tools"], json!(["exec"]));
        let b = sessions.branch(&a.id, None, false, false)?;
        assert_eq!(b.settings, prefs);
        prefs.effort = None;
        sessions.update_settings(&a.id, &prefs)?;
        assert_eq!(sessions.get(&b.id)?.settings.effort.as_deref(), Some("high"));
        sessions.delete(&b.id)?;
        assert_eq!(sessions.db.count("SELECT count(*) FROM kv WHERE key LIKE 'session.effort.%'", [])?, 0);
        Ok(())
    }

    #[test]
    fn create_find_branch_export() {
        let s = sessions();
        let a = s.create("chat", Path::new("/작업"), Profile::Supervised, None).unwrap();
        s.set_objective(&a.id, "서버 점검").unwrap();
        s.set_objective(&a.id, "second is ignored").unwrap();
        s.append(&a.id, &Message::user("안녕")).unwrap();
        let meta = json!({"reasoning_content": "private thoughts"});
        s.append(&a.id, &Message::Assistant { text: "네".into(), tool_calls: vec![], meta }).unwrap();
        assert_eq!(s.get(&a.id[a.id.len() - 8..]).unwrap().id, a.id);
        assert!(s.get("zz").is_err());
        let b = s.branch(&a.id, Some("가지"), true, false).unwrap();
        s.append(&b.id, &Message::user("only in branch")).unwrap();
        assert_eq!((s.active(&a.id).unwrap().len(), s.active(&b.id).unwrap().len()), (2, 3));
        assert_eq!((b.parent_id.as_deref(), b.profile), (Some(a.id.as_str()), Profile::Supervised));
        let e = s.export(&a.id).unwrap().to_string();
        assert!(e.contains("서버 점검") && !e.contains("private thoughts"));
    }

    #[test]
    fn messages_from_before_images_are_read() {
        let old = r#"{"role":"user","text":"안녕"}"#;
        let m: Message = serde_json::from_str(old).unwrap();
        assert_eq!((&m, serde_json::to_string(&m).unwrap().as_str()), (&Message::user("안녕"), old));
    }

    #[test]
    fn repair_answers_interrupted_calls_once() {
        let s = sessions();
        let a = s.create("chat", Path::new("/"), Profile::Interactive, None).unwrap();
        let call = |i: &str| ToolCall::parse(i.into(), "exec".into(), "{}");
        s.append(
            &a.id,
            &Message::Assistant {
                text: "".into(),
                tool_calls: vec![call("1"), call("2"), call("3")],
                meta: Value::Null,
            },
        )
        .unwrap();
        s.append(
            &a.id,
            &Message::Tool { call_id: "1".into(), name: "exec".into(), content: "ok".into(), is_error: false },
        )
        .unwrap();
        s.db.exec("INSERT INTO tool_executions(id,session_id,call_id,tool,risk,args,status,started_at) VALUES('x',?1,'2','exec','R3','{}','started','t')", [&a.id]).unwrap();
        assert_eq!(s.repair(&a.id).unwrap(), 2);
        assert_eq!(s.repair(&a.id).unwrap(), 0);
        let m = s.active(&a.id).unwrap();
        assert!(m[2].1.text().starts_with("INTERRUPTED") && m[3].1.text().starts_with("NOT EXECUTED"));
    }
}
