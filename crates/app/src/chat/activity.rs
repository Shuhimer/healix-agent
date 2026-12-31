//! Session-local, bounded details. Keep consuming the ordinary feed on the
//! alternate screen. The inspector never owns a prompt or answers an approval.
use super::*;
use healix_core::Lang;

const TABS: [&str; 6] = ["all", "agents", "shell", "thinking", "tools", "changes"];
#[derive(Default)]
pub(super) struct Activity {
    rows: VecDeque<Row>,
    pub window: Option<Window>,
    generation: u64,
    thoughts: u64,
    untimed: Option<String>,
    observed: Option<(String, u64)>,
}

struct Row {
    key: String,
    tab: usize,
    task: String,
    title: String,
    body: String,
    status: String,
    stop: Option<(&'static str, Value)>,
    start: Instant,
    last: Option<Instant>,
    bytes: Option<u64>,
    partial: bool,
    pipes: [text::Progress; 2],
    offsets: [u64; 2],
}
impl Row {
    fn new(key: String, tab: usize, task: String, title: String) -> Self {
        Self {
            key,
            tab,
            task,
            title,
            body: String::new(),
            status: "running".into(),
            stop: None,
            start: Instant::now(),
            last: None,
            bytes: None,
            partial: false,
            pipes: Default::default(),
            offsets: [0; 2],
        }
    }
    fn when(&mut self, p: &Value) {
        let since = |v: &Value| -> Option<Instant> {
            let time = chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok()?;
            Instant::now().checked_sub((chrono::Utc::now() - time.to_utc()).to_std().ok()?)
        };
        if let Some(start) = since(&p["started_at"]) {
            self.start = start;
        }
        if let Some(last) = since(&p["last_output_at"]) {
            self.last = Some(last);
        }
    }
    fn header(&self, lang: Lang) -> String {
        let mut s = format!("{} · {}", self.title, lang.t(&format!("activity.{}", self.status)));
        if self.status == "running" || self.status == "approval" {
            s += &format!(" · ({}s)", self.start.elapsed().as_secs());
            if let Some(b) = self.bytes {
                s += &format!(" · {b} B");
            }
            if let Some(last) = self.last {
                s += &format!(" · {} ({}s)", lang.t("activity.silent"), last.elapsed().as_secs());
            }
        }
        s.replace(['\r', '\n'], " ")
    }
    fn final_output(&mut self, preview: &str) {
        if !preview.is_empty() && (self.partial || self.text().trim().len() <= preview.len()) {
            self.body.clear();
            self.pipes = Default::default();
            self.append(preview);
        }
    }
    fn output(&mut self, p: &Value) {
        let i = usize::from(p["stderr"] == true);
        let Some(end) = p["end"].as_u64() else {
            return;
        };
        if end <= self.offsets[i] || self.status != "running" {
            return;
        }
        if p["offset"] != self.offsets[i] {
            self.partial = true;
        }
        self.offsets[i] = end;
        let t = p["chunk"].as_str().unwrap_or_default();
        let pipe = &mut self.pipes[i];
        pipe.push(t);
        if pipe.text.len() > 32768 {
            pipe.text = pipe.text.split_off(text::floor_boundary(&pipe.text, pipe.text.len() - 24576));
            self.partial = true;
        }
        self.last = Some(Instant::now());
    }
    fn text(&self) -> String {
        if self.pipes.iter().all(|p| p.text.is_empty()) {
            return self.body.clone();
        }
        let mut parts = vec![];
        if !self.body.is_empty() {
            parts.push(self.body.clone());
        }
        for pipe in &self.pipes {
            if !pipe.text.is_empty() {
                parts.push(view::clean(&pipe.text));
            }
        }
        parts.join("\n")
    }
    fn append(&mut self, t: &str) {
        self.body.push_str(&view::clean(t));
        if self.body.len() > 65536 {
            let cut = text::floor_boundary(&self.body, self.body.len() - 49152);
            self.body = self.body.split_off(cut);
            self.partial = true;
        }
    }
}

pub(super) struct Window {
    _alt: Option<screen::AltScreen>,
    screen: Screen,
    tab: usize,
    key: String,
    task: String,
    query: String,
    search: bool,
    expanded: bool,
    back: usize,
    confirm: Option<Value>,
    pub(super) command_error: Option<String>,
    shortened: bool,
    pinned: Option<(String, usize)>,
    requested: Option<(String, Instant)>,
}

impl Window {
    pub(super) fn leave_terminal(&mut self) {
        self.confirm = None;
        self._alt = None;
    }
    pub(super) fn reenter(&mut self) -> Result<()> {
        self._alt = Some(screen::AltScreen::enter()?);
        self.screen = Screen::default();
        Ok(())
    }
}

fn field(p: &Value, k: &str) -> String {
    view::clean(p[k].as_str().unwrap_or_default())
}
fn agent_key(p: &Value) -> String {
    let run = field(p, "run_id");
    format!("a:{}", if run.is_empty() { field(p, "id") } else { run })
}

impl Activity {
    fn child_output(&mut self, p: &Value) {
        let key = agent_key(p);
        if let Some(r) = self.rows.iter_mut().find(|r| r.key == key)
            && let Some((_, target)) = &r.stop
            && target["run_id"] == p["run_id"]
            && target["id"] == p["id"]
            && let Some(revision) = p["revision"].as_u64()
            && revision > r.offsets[0]
        {
            // Every revision replaces the complete retained tail. It is
            // safe to miss intermediate revisions on a slow connection.
            let t = field(p, "text");
            r.pipes[0].text = t[t.ceil_char_boundary(t.len().saturating_sub(16384))..].into();
            r.offsets[0] = revision;
            r.partial |= p["partial"] == true || t.len() > 16384;
        }
    }
    pub(super) fn hint_for_summary(&mut self, task: Option<&str>) -> bool {
        task.is_some() && self.untimed.take().as_deref() == task
    }
    pub fn count(&self, id: &str) -> Option<u64> {
        self.observed.as_ref().filter(|(task, _)| task == id).map(|(_, n)| *n)
    }
    pub fn ended(&mut self, id: &str) {
        for r in &mut self.rows {
            if r.task == id && r.status == "running" {
                r.status = "unknown".into();
                r.stop = None;
            }
        }
    }
    pub fn interrupted(&mut self) {
        self.generation += 1;
        self.untimed = None;
        if let Some(w) = &mut self.window {
            w.confirm = None;
        }
        for r in &mut self.rows {
            if matches!(r.status.as_str(), "running" | "approval" | "background") {
                r.status = "unknown".into();
                r.stop = None;
                if r.tab == 1 {
                    r.pipes = Default::default();
                    r.offsets = [0; 2];
                }
                r.partial = true;
            }
        }
    }
    fn row(&mut self, key: String, tab: usize, task: String, title: String) -> &mut Row {
        if let Some(i) = self.rows.iter().position(|r| r.key == key) {
            return &mut self.rows[i];
        }
        if self.rows.len() >= 96 {
            let i = self.rows.iter().rposition(|r| r.stop.is_none()).unwrap_or(95);
            self.rows.remove(i);
        }
        self.rows.push_front(Row::new(key, tab, task, title));
        &mut self.rows[0]
    }
    pub fn has(&self, tab: usize) -> bool {
        self.rows.iter().any(|r| r.tab == tab)
    }
    pub fn agent(&mut self, p: &Value, session: &str, server: &str) {
        let key = agent_key(p);
        if p["run_id"].is_string()
            && p["state"] == "running"
            && self
                .rows
                .iter()
                .any(|r| r.key == key && !matches!(r.status.as_str(), "unknown" | "running" | "approval"))
        {
            return;
        }
        let r = self.row(key, 1, String::new(), field(p, "role"));
        r.title = format!("{} {} {}", field(p, "role"), view::short(&p["id"]), field(p, "tool"));
        r.body.clear();
        let task = field(p, "task");
        let (task, shortened) = text::truncate_middle(&task, 8192);
        r.partial |= shortened;
        r.append(&[task, field(p, "result")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n"));
        r.when(p);
        r.status = match p["state"].as_str() {
            Some("completed" | "running" | "failed" | "cancelled") => field(p, "state"),
            _ => "unknown".into(),
        };
        if r.status == "running" && p["approval_id"].is_string() {
            r.status = "approval".into();
        }
        r.stop = (matches!(r.status.as_str(), "running" | "approval") && p["run_id"].is_string()).then(|| {
            ("agent.cancel_guarded", json!({"session":session,"id":p["id"],"run_id":p["run_id"],"server_id":server}))
        });
        if r.stop.is_none() {
            r.pipes = Default::default();
            r.partial |= p["truncated"] == true;
        } else if p["preview"].is_object() {
            self.child_output(&p["preview"]);
        }
    }
    fn background(&mut self, p: &Value, lang: Lang) {
        let key = format!("b:{}:{}", field(p, "instance_id"), field(p, "id"));
        let r = self.row(key, 2, String::new(), String::new());
        r.title = format!("{} · {} · {}s · {} B", field(p, "id"), field(p, "summary"), p["runtime_secs"], p["bytes"]);
        r.stop = (p["running"] == true && p["instance_id"].is_string()).then(|| {
            (
                "process.stop_guarded",
                json!({"session":p["session_id"],"instance_id":p["instance_id"],"host_id":p["host_id"],"id":p["id"]}),
            )
        });
        r.status = if p["running"] == true {
            "background"
        } else if p["exit_code"] == 0 {
            "completed"
        } else {
            "failed"
        }
        .into();
        if let Some(code) = p["exit_code"].as_i64() {
            r.title += &format!(" · {} {code}", lang.t("activity.exit"));
        }
    }
    fn command(&mut self, p: &Value, session: &str) -> &mut Row {
        let task = field(p, "task_id");
        let key = format!("c:{task}:{}:{}", field(p, "attempt_id"), field(p, "call_id"));
        let r = self.row(key, 2, task, field(p, "summary"));
        if !matches!(r.status.as_str(), "running" | "unknown") {
            return r;
        }
        r.when(p);
        if r.status == "unknown" && p["tail"].is_string() {
            r.status = "running".into();
        }
        if p["cancellable"] == false {
            r.stop = None;
        }
        if !field(p, "summary").is_empty() {
            r.title = field(p, "summary");
        }
        if p["cancellable"] == true && r.status == "running" {
            r.stop = Some((
                "command.stop",
                json!({"session":session,"instance_id":if p["movable"]==true {p["instance_id"].clone()} else {Value::Null},"host_id":p["host_id"],"session_id":p["session_id"],"task_id":p["task_id"],"attempt_id":p["attempt_id"],"call_id":p["call_id"]}),
            ));
        }
        if let Some(bytes) = p["bytes"].as_u64().filter(|n| *n >= r.bytes.unwrap_or(0)) {
            r.bytes = Some(bytes);
            if let Some(t) = p["tail"].as_str() {
                r.body.clear();
                r.pipes = Default::default();
                for i in 0..2 {
                    r.offsets[i] = p["offsets"][i].as_u64().unwrap_or(0);
                }
                let cut = t
                    .char_indices()
                    .scan(0, |n, (at, c)| {
                        *n += c.len_utf16();
                        Some((at, *n))
                    })
                    .find(|(_, n)| *n > p["stdout_chars"].as_u64().unwrap_or(u64::MAX) as usize)
                    .map_or(t.len(), |(at, _)| at);
                r.pipes[0].push(&t[..cut]);
                r.pipes[1].push(t[cut..].strip_prefix('\n').unwrap_or(&t[cut..]));
            }
        }
        r.partial |= p["partial"] == true;
        r
    }
    pub fn event(&mut self, e: &healix_client::Event, server: &str, lang: Lang) {
        let p = &e.payload;
        match e.kind.as_str() {
            "agent.updated" => self.agent(p, &e.session, server),
            "command.moved" => {
                let r = self.command(p, &e.session);
                r.stop = None;
                r.status = "moved".into();
                let previous = r.key.clone();
                let job = format!("b:{}:{}", field(p, "instance_id"), field(p, "id"));
                if !self.rows.iter().any(|r| r.key == job) {
                    self.background(p, lang);
                }
                if let Some(w) = &mut self.window
                    && w.key == previous
                {
                    w.key = job;
                    w.confirm = None;
                    w.back = 0;
                }
            }
            "agent.output" => self.child_output(p),
            "command.started" | "command.output" | "command.finished" => {
                let tool = format!("u:{}:{}", field(p, "task_id"), field(p, "call_id"));
                self.rows.retain(|r| r.key != tool);
                let r = self.command(p, &e.session);
                if e.kind == "command.output" {
                    r.output(p);
                } else if e.kind == "command.finished" {
                    if p["bytes"].as_u64().is_some_and(|n| n > r.offsets.iter().sum::<u64>()) {
                        r.partial = true;
                    }
                    r.stop = None;
                    r.status = if p["cancelled"] == true {
                        "cancelled"
                    } else if p["timed_out"] == true {
                        "timeout"
                    } else if p["ok"] == true {
                        "completed"
                    } else {
                        "failed"
                    }
                    .into();
                    if let Some(signal) = p["signal"].as_i64() {
                        r.title += &format!(" · {} {signal}", lang.t("activity.signal"));
                    }
                    if let Some(code) = p["exit_code"].as_i64() {
                        r.title += &format!(" · {} {code}", lang.t("activity.exit"));
                    }
                }
            }
            "thinking.started" | "thinking.summary" | "thinking.completed" => {
                if e.kind == "thinking.started" || e.kind == "thinking.completed" {
                    self.untimed =
                        if e.kind == "thinking.completed" && !p["elapsed_ms"].is_u64() { e.task.clone() } else { None };
                }
                let current = format!("t:{}", self.thoughts);
                let row = self.rows.iter().find(|r| r.key == current && Some(&r.task) == e.task.as_ref());
                if e.kind == "thinking.summary" && row.is_none() {
                    return;
                }
                if e.kind == "thinking.started"
                    || (e.kind == "thinking.completed" && row.is_none_or(|r| r.status != "running"))
                {
                    self.thoughts += 1;
                }
                let r = self.row(
                    format!("t:{}", self.thoughts),
                    3,
                    e.task.clone().unwrap_or_default(),
                    lang.t("activity.thinking"),
                );
                if e.kind == "thinking.summary" {
                    r.append(&field(p, "text"));
                }
                if e.kind == "thinking.completed" {
                    r.status = "completed".into();
                    if let Some(ms) = p["elapsed_ms"].as_u64() {
                        r.title += &format!(" · {ms}ms");
                    }
                }
            }
            "shell.completed" => {
                if let Some(r) = self.rows.iter_mut().find(|r| {
                    r.key.starts_with("c:")
                        && p["task_id"] == r.task
                        && (p["attempt_id"].is_null()
                            || r.key.starts_with(&format!("c:{}:{}:", r.task, field(p, "attempt_id"))))
                }) {
                    r.final_output(&field(p, "text"));
                }
            }
            "tool.started" | "tool.completed" | "tool.failed" => {
                let task = e.task.clone().unwrap_or_default();
                if e.kind == "tool.started" {
                    self.observed = Some((task.clone(), self.count(&task).unwrap_or(0) + 1));
                }
                let tool = field(p, "tool");
                let call = field(p, "call_id");
                if e.kind != "tool.started"
                    && let Some(r) = self.rows.iter_mut().find(|r| {
                        r.key.starts_with("c:")
                            && r.task == task
                            && r.key.ends_with(&format!(":{call}"))
                            && (p["attempt_id"].is_null()
                                || r.key == format!("c:{task}:{}:{call}", field(p, "attempt_id")))
                    })
                {
                    r.final_output(&field(p, "preview"));
                    return;
                }
                let key = format!("u:{task}:{call}");
                let r =
                    self.row(key, if tool == "shell" { 2 } else { 4 }, task, format!("{tool} {}", field(p, "summary")));
                if e.kind != "tool.started" {
                    if p["diff"] == true {
                        r.tab = 5;
                    }
                    r.status = if e.kind == "tool.failed" { "failed" } else { "completed" }.into();
                    r.append(&field(p, "preview"));
                }
            }
            _ => {}
        }
    }
    pub(super) fn active_children(&self) -> usize {
        self.rows.iter().filter(|row| row.tab == 1 && matches!(row.status.as_str(), "approval" | "running")).count()
    }

    pub(super) fn has_live_details(&self) -> bool {
        self.rows.iter().any(|row| matches!(row.status.as_str(), "approval" | "running"))
    }

    pub(super) fn edits(&self, task: &str) -> impl Iterator<Item = &str> {
        self.rows
            .iter()
            .filter(move |r| r.task == task && r.tab == 5 && r.status == "completed")
            .map(|r| r.title.as_str())
    }

    pub fn live(&self, lang: Lang, room: usize, width: usize) -> Vec<String> {
        let mut rows = self
            .rows
            .iter()
            .filter(|r| r.tab <= 3 && matches!(r.status.as_str(), "approval" | "running"))
            .collect::<Vec<_>>();
        rows.sort_by_key(|r| r.status != "approval");
        let left = rows.len().saturating_sub(room);
        let mut out = Vec::new();
        for row in rows.into_iter().take(room) {
            out.push(text::fit(&row.header(lang), width));
            if row.tab == 3 && room > 1 && left == 0 {
                out.extend(
                    row.body
                        .lines()
                        .rev()
                        .take(2)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .map(|line| text::fit(line, width)),
                );
            }
        }
        out.truncate(room);
        if left > 0
            && let Some(last) = out.last_mut()
        {
            *last = format!("+{left} {last}");
        }
        out
    }
    fn filtered(&self) -> Vec<&Row> {
        let w = self.window.as_ref().unwrap();
        self.rows
            .iter()
            .filter(|r| {
                (w.tab == 0 || r.tab == w.tab)
                    && (w.task.is_empty() || r.task == w.task)
                    && (w.query.is_empty() || r.title.contains(&w.query) || r.text().contains(&w.query))
            })
            .collect()
    }
}
impl Chat<'_> {
    pub(super) fn inspect(&mut self, tab: usize, task: &str) {
        let Ok(alt) = screen::AltScreen::enter() else {
            self.expand();
            return;
        };
        let a = &mut self.activity;
        let mut key = String::new();
        let mut shortened = false;
        if tab == 0
            && task.is_empty()
            && let Some(full) = self.seen.expand()
        {
            key = format!("full:{}", a.generation);
            let r = a.row(key.clone(), 4, String::new(), self.app.lang.t("activity.result"));
            r.status = "completed".into();
            r.append(&text::strip_ansi(&full));
            shortened = true;
        }
        a.window = Some(Window {
            _alt: Some(alt),
            screen: Screen::default(),
            tab,
            key,
            task: task.into(),
            query: String::new(),
            search: false,
            expanded: true,
            back: 0,
            confirm: None,
            command_error: None,
            pinned: None,
            requested: None,
            shortened,
        });
        self.snapshot_activity();
    }
    pub(super) fn snapshot_activity(&mut self) {
        self.activity.generation += 1;
        let generation = self.activity.generation;
        for (cap, method) in [("command.stop", "command.active"), ("agent.list_scoped", "agent.list")] {
            if !self.can(cap) {
                continue;
            }
            let (link, tx, session) = (self.link.clone(), self.tx.clone(), self.id.clone());
            tokio::spawn(async move {
                if let Ok(v) = link.get(method, json!({"session":session})).await {
                    let _ = tx.send(Msg::Snapshot(generation, v));
                }
            });
        }
    }
    pub(super) fn snapshot(&mut self, generation: u64, v: Value) {
        if generation != self.activity.generation {
            return;
        }
        for p in v["background"].as_array().into_iter().flatten() {
            self.activity.background(p, self.app.lang);
        }
        for p in v["items"].as_array().into_iter().flatten() {
            self.activity.command(p, &self.id);
        }
        for p in v.as_array().into_iter().flatten() {
            let id = agent_key(p);
            if self.activity.rows.iter().any(|r| r.key == id && r.status != "unknown") && p["state"] == "running" {
                self.activity.child_output(&p["preview"]);
            } else {
                self.activity.agent(p, &self.id, &self.link.hello().server_id);
            }
        }
    }
    pub(super) fn background_result(&mut self, generation: u64, key: String, value: Value) {
        if self.activity.generation != generation {
            return;
        }
        let exit = self.t("activity.exit");
        if let Some(w) = &mut self.activity.window
            && w.key == key
            && let Some(r) = self.activity.rows.iter_mut().find(|r| r.key == key)
        {
            if value.is_null() {
                r.stop = None;
                r.status = "unknown".into();
                r.partial = true;
                return;
            }
            r.body.clear();
            r.partial = value["partial"] == true;
            r.append(&field(&value, "text"));
            if value["running"] == false {
                r.stop = None;
                r.status = if value["exit_code"] == 0 { "completed" } else { "failed" }.into();
                if let Some(code) = value["exit_code"].as_i64()
                    && !r.title.contains(&format!(" · {exit} "))
                {
                    r.title += &format!(" · {exit} {code}");
                }
            }
        }
    }
    pub(super) fn activity_log(&self, id: &str) {
        let (tx, link, id) = (self.tx.clone(), self.link.clone(), id.to_string());
        tokio::spawn(async move {
            let msg = match link.get("task.logs", json!({"id":id,"since":0})).await {
                Ok(v) => Msg::ActivityLog(id, v),
                Err(e) => Msg::Print(red(&view::clean(&e.text(view::screen())))),
            };
            let _ = tx.send(msg);
        });
    }
    pub(super) fn show_log(&mut self, id: String, v: Value) {
        let mut printer = Printer::default();
        let r = self.activity.row(format!("logs:{id}"), 4, id.clone(), id.clone());
        r.status = "result".into();
        r.body.clear();
        for e in v["events"].as_array().into_iter().flatten() {
            if let Ok(e) = serde_json::from_value::<healix_client::Event>(e.clone())
                && e.session == self.id
                && let Some(line) = printer.event(&e)
            {
                r.append(&line);
                r.append("\n");
            }
        }
        if self.activity.window.is_none() && !self.choosing() && self.editor.buf.is_empty() {
            self.inspect(0, &id);
        }
    }
    fn controls(&self) -> bool {
        self.link.state().is_live() && self.mode == "interactive" && !self.readonly && !self.follow
    }
    pub(super) fn inspector_key(&mut self, k: KeyEvent) {
        let rows = self.activity.filtered();
        let old = self.activity.window.as_ref().unwrap();
        let i = rows.iter().position(|r| r.key == old.key).unwrap_or(0);
        let stop = rows.get(i).and_then(|r| r.stop.clone()).filter(|(cap, _)| self.controls() && self.can(cap));
        let movable = self.can("command.background")
            && rows.get(i).is_some_and(|r| old.key == r.key)
            && stop.as_ref().is_some_and(|(method, p)| *method == "command.stop" && p["instance_id"].is_string());
        let at = |n: usize| rows.get(n).map(|r| r.key.clone()).unwrap_or_default();
        let (up, down) = (at(i.saturating_sub(1)), at((i + 1).min(rows.len().saturating_sub(1))));
        let w = self.activity.window.as_mut().unwrap();
        w.command_error = None;
        if w.search {
            match k.code {
                KeyCode::Esc => {
                    w.search = false;
                    w.query.clear();
                }
                KeyCode::Enter => w.search = false,
                KeyCode::Backspace => {
                    w.query.pop();
                }
                KeyCode::Char(c) if !c.is_control() && w.query.len() < 128 => w.query.push(c),
                _ => {}
            }
            return;
        }
        let confirm = w.confirm.take();
        match k.code {
            KeyCode::Esc | KeyCode::Char('o' | 'c')
                if k.code == KeyCode::Esc || k.modifiers == KeyModifiers::CONTROL =>
            {
                let exhausted = w.shortened && k.code == KeyCode::Char('o') && !self.seen.has_more();
                self.activity.window = None;
                if exhausted {
                    self.print(dim(&self.t("chat.expand_none")));
                }
            }
            KeyCode::Tab | KeyCode::Right | KeyCode::Left | KeyCode::BackTab => {
                w.tab = (w.tab + if matches!(k.code, KeyCode::Left | KeyCode::BackTab) { 5 } else { 1 }) % 6;
                w.key.clear();
                w.back = 0;
            }
            KeyCode::Up | KeyCode::Down => {
                w.key = if k.code == KeyCode::Up { up } else { down };
                w.back = 0;
            }
            KeyCode::Enter => w.expanded = !w.expanded,
            KeyCode::PageUp => w.back = w.back.saturating_add(5),
            KeyCode::PageDown => w.back = w.back.saturating_sub(5),
            KeyCode::End => w.back = 0,
            KeyCode::Char('/') => {
                w.search = true;
                w.query.clear();
            }
            KeyCode::Char('b') if movable && k.modifiers.is_empty() => {
                if let Some((_, p)) = stop {
                    let (link, tx) = (self.link.clone(), self.tx.clone());
                    tokio::spawn(async move {
                        if let Err(e) = link.act_now("command.background", p).await {
                            let _ = tx.send(Msg::CommandError(view::clean(&e.text(view::screen()))));
                        }
                    });
                }
            }
            KeyCode::Char('x') => w.confirm = stop.map(|(_, v)| v),
            KeyCode::Char('y') => {
                if let Some((method, p)) = stop
                    && Some(&p) == confirm.as_ref()
                {
                    let (link, tx) = (self.link.clone(), self.tx.clone());
                    tokio::spawn(async move {
                        if let Err(e) = link.act_now(method, p).await {
                            let _ = tx.send(Msg::CommandError(view::clean(&e.text(view::screen()))));
                        }
                    });
                }
            }
            _ => {}
        }
    }
    pub(super) fn draw_activity(&mut self, size: (u16, u16)) -> std::io::Result<()> {
        let lang = self.app.lang;
        let (width, room) =
            (usize::from(size.0).saturating_sub(1).max(1), usize::from(size.1).saturating_sub(5).max(1));
        let rows = self.activity.filtered();
        let w = self.activity.window.as_ref().unwrap();
        let at = rows.iter().position(|r| r.key == w.key).unwrap_or(0);
        let mut out = vec![bold(&text::fit(
            &format!(
                "{} · {} · {}/{}",
                lang.t("activity.title"),
                lang.t(&format!("activity.{}", TABS[w.tab])),
                (at + 1).min(rows.len()),
                rows.len()
            ),
            width,
        ))];
        let mut key = String::new();
        let mut back = 0;
        let mut pinned = None;
        let mut request = None;
        let mut keys = lang.t("activity.keys");
        if let Some(r) = rows.get(at) {
            key = r.key.clone();
            if let Some((instance, id)) = r.key.strip_prefix("b:").and_then(|s| s.split_once(':'))
                && w.expanded
                && self.link.state().is_live()
                && w.requested.as_ref().is_none_or(|(last, time)| {
                    last != &r.key || (r.status == "background" && time.elapsed() >= Duration::from_secs(2))
                })
            {
                request = Some(json!({"id":id,"session":self.id,"instance_id":instance,"since":0}));
            }
            if r.stop.as_ref().is_some_and(|(cap, _)| self.controls() && self.can(cap)) {
                keys = lang.t("activity.stop") + " " + &keys;
                if self.can("command.background")
                    && r.stop
                        .as_ref()
                        .is_some_and(|(method, p)| *method == "command.stop" && p["instance_id"].is_string())
                {
                    keys = lang.t("activity.move") + " " + &keys;
                }
            }
            if w.expanded {
                out.push(cyan(&text::fit(&r.header(lang), width)));
                let mut body = r.text().lines().flat_map(|l| screen::wrap(l, width)).collect::<Vec<_>>();
                if r.partial {
                    body.insert(0, lang.t("activity.partial"));
                }
                let unread = w
                    .pinned
                    .as_ref()
                    .filter(|(k, _)| k == &r.key && w.back > 0)
                    .map(|(_, len)| body.len().saturating_sub(*len))
                    .unwrap_or(0);
                if unread > 0 {
                    keys = format!("+{unread} · End · {keys}");
                }
                back = (w.back + unread).min(body.len().saturating_sub(room));
                if back > 0 {
                    pinned = Some((key.clone(), body.len()));
                }
                let end = body.len() - back;
                out.extend_from_slice(&body[end.saturating_sub(room)..end]);
            } else {
                for (i, row) in rows.iter().enumerate().skip(at.saturating_sub(room / 2)).take(room) {
                    out.push(text::fit(&format!("{} {}", if i == at { ">" } else { " " }, row.header(lang)), width));
                }
            }
        } else {
            out.push(lang.t("activity.empty"));
        }
        if let Some(error) = &w.command_error {
            keys = error.clone();
        }
        if w.search {
            keys = format!("/{}", w.query);
        }
        if w.confirm.is_some() {
            keys = lang.t("activity.confirm");
        }
        if !self.approvals.is_empty() {
            out.insert(0, yellow(&self.t("chat.approval_required")));
        }
        if !self.link.state().is_live() {
            keys = lang.t("activity.stale");
        }
        let w = self.activity.window.as_mut().unwrap();
        w.key = key.clone();
        if let Some(p) = request {
            w.requested = Some((key.clone(), Instant::now()));
            let (link, tx, g, k) = (self.link.clone(), self.tx.clone(), self.activity.generation, key.clone());
            tokio::spawn(async move {
                let v = tokio::time::timeout(Duration::from_secs(2), link.get("process.output", p))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                let _ = tx.send(Msg::Process(g, k, v));
            });
        }
        w.pinned = pinned;
        w.back = back;
        w.screen.paint(
            None,
            Some(&Live { partial: &out.join("\n"), label: &text::fit(&keys, width), ..Default::default() }),
            size,
            Over::Live,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn emit(a: &mut Activity, kind: &str, payload: Value) {
        a.event(
            &healix_client::Event {
                kind: kind.into(),
                session: "s".into(),
                task: Some("t".into()),
                payload,
                seq: 0,
                at: String::new(),
                v: 1,
            },
            "server",
            Lang::En,
        );
    }

    #[test]
    fn five_calls_and_three_identical_roles_keep_distinct_controls() {
        let mut a = Activity::default();
        for i in 0..3 {
            emit(
                &mut a,
                "agent.updated",
                json!({"id":format!("id{i}"),"run_id":format!("r{i}"),"role":"reviewer","state":"running"}),
            );
        }
        for i in 0..5 {
            emit(
                &mut a,
                "command.started",
                json!({"call_id":"same","task_id":"t","attempt_id":format!("a{i}"),"summary":"test","cancellable":true}),
            );
        }
        emit(&mut a, "command.finished", json!({"task_id":"t","call_id":"same","attempt_id":"a2","cancelled":true}));
        emit(
            &mut a,
            "command.finished",
            json!({"task_id":"t","call_id":"same","attempt_id":"a1","exit_code":42,"ok":false}),
        );
        assert_eq!(a.rows.len(), 8);
        assert_eq!(a.rows.iter().filter(|r| r.stop.is_some()).count(), 6);
        assert_eq!(a.live(Lang::Ko, 1, 12).len(), 1);
        assert_eq!(a.live(Lang::En, 5, 80).len(), 5);
        assert!(a.rows.iter().any(|r| r.title.contains("42") && r.status == "failed"));
        a.interrupted();
        assert!(a.rows.iter().all(|r| r.stop.is_none()));
        assert!(a.live(Lang::En, 5, 80).is_empty());
    }

    #[test]
    fn reconnect_snapshot_deduplicates_each_pipe_and_binds_the_attempt() {
        let mut a = Activity::default();
        let mut p = json!({"task_id":"t","call_id":"c","attempt_id":"a","summary":"test","offsets":[3,4],"tail":"한\noops","separator":1,"stdout_chars":1,"bytes":7});
        a.command(&p, "s");
        p["chunk"] = json!("oops");
        p["stderr"] = json!(true);
        p["end"] = json!(4);
        emit(&mut a, "command.output", p.clone());
        assert_eq!(a.rows[0].text(), "한\noops");
        p["offset"] = json!(4);
        p["end"] = json!(12);
        p["chunk"] = json!("\rworking");
        emit(&mut a, "command.output", p);
        assert_eq!(a.rows[0].text(), "한\nworking");
        emit(&mut a, "command.finished", json!({"task_id":"t","call_id":"c","attempt_id":"a","ok":true}));
        emit(&mut a, "tool.completed", json!({"call_id":"c","attempt_id":"a","preview":"finished successfully"}));
        assert_eq!(a.rows.len(), 1);
        assert_eq!(a.rows[0].text(), "finished successfully");
        a.command(&json!({"task_id":"t","call_id":"c","attempt_id":"a","summary":"stale","bytes":20,"tail":"obsolete","cancellable":true}),"s");
        assert_eq!(a.rows[0].text(), "finished successfully");
        assert!(a.rows[0].stop.is_none());
    }

    #[test]
    fn sparse_history_and_a_long_line_are_bounded() {
        let mut a = Activity::default();
        for i in 0..10000 {
            emit(&mut a, "tool.completed", json!({"call_id":format!("call{i}"),"preview":"done"}));
        }
        emit(&mut a, "thinking.started", json!({"reasoning":"NEVER_DISPLAY"}));
        assert!(a.rows[0].body.is_empty());
        emit(&mut a, "thinking.summary", json!({"text":"a".repeat(1024*1024)+"end"}));
        assert!(a.rows.len() <= 96);
        assert!(a.rows[0].body.len() <= 65536 && a.rows[0].partial && a.rows[0].body.ends_with("end"));
        emit(&mut a, "thinking.completed", json!({"elapsed_ms":12}));
        assert!(a.rows[0].title.contains("12ms"));
    }
    #[test]
    fn child_details_accept_only_newer_snapshots_of_the_same_running_attempt() {
        let mut a = Activity::default();
        let child = json!({"id":"a","run_id":"first","state":"running","task":"scope"});
        emit(&mut a, "agent.updated", child.clone());
        let p = |run: &str, n: usize, text: &str| json!({"id":"a","run_id":run,"revision":n,"text":text});
        emit(&mut a, "agent.output", p("first", 2, "visible"));
        emit(&mut a, "agent.output", p("first", 1, "stale"));
        emit(&mut a, "agent.output", p("wrong", 10, "wrong"));
        emit(&mut a, "agent.updated", child);
        assert_eq!(a.rows[0].text(), "scope\nvisible");
        emit(&mut a, "agent.updated", json!({"id":"a","run_id":"first","state":"completed","result":"done"}));
        emit(&mut a, "agent.output", p("first", 99, "late"));
        assert_eq!(a.rows[0].text().trim(), "done");
        assert!(a.rows[0].stop.is_none());
    }
    #[test]
    fn two_completion_only_summaries_do_not_share_a_timer_or_text() {
        let mut a = Activity::default();
        for value in ["first", "second"] {
            emit(&mut a, "thinking.completed", json!({}));
            emit(&mut a, "thinking.summary", json!({"text":value}));
            assert!(a.hint_for_summary(Some("t")));
            assert!(!a.hint_for_summary(Some("t")));
            assert_eq!(a.rows[0].text(), value);
            assert!(!a.rows[0].title.contains("ms"));
        }
        assert_eq!(a.rows.len(), 2);
    }
}
