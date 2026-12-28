//! A read-only view of active sessions before a terminal chooses where to work.
use super::history::is_here;
use super::list::{List, Shown};
use crate::connect::{App, Conn};
use crate::view::{self, cyan, dim};
use anyhow::Result;
use crossterm::event::{Event as Term, KeyCode, KeyEventKind, KeyModifiers};
use healix_core::{Lang, redact::redact, text};
use serde_json::{Value, json};
use std::collections::HashMap;

pub enum Choice {
    New,
    Join { id: String, readonly: bool },
    Cancel,
}

fn active(row: &Value) -> bool {
    matches!(row["state"].as_str(), Some("running" | "waiting_for_input" | "waiting_for_approval"))
}

/// An older daemon may omit a field. Do not assume that control is available.
fn join(row: &Value) -> Choice {
    Choice::Join {
        id: row["id"].as_str().unwrap_or_default().into(),
        readonly: row.get("controller") != Some(&Value::Null),
    }
}

fn field(v: &Value) -> String {
    redact(&view::cell(v))
}

fn work(lang: Lang, session: &Value, tasks: &HashMap<&str, &Value>) -> String {
    if let Some(t) = tasks.get(session["id"].as_str().unwrap_or(""))
        && t["title"].as_str().is_some_and(|title| !title.is_empty())
    {
        return field(&t["title"]);
    }
    if session["tool"].as_str().is_some_and(|s| !s.is_empty()) {
        return field(&session["tool"]);
    }
    if let Some(activity) = session["activity"].as_str().filter(|s| !s.is_empty()) {
        let key = format!("chat.doing.{activity}");
        let label = lang.t(&key);
        return redact(&view::clean(if label == key { activity } else { &label }));
    }
    field(&session["title"])
}

pub async fn pick(app: &App, conn: &Conn) -> Result<Choice> {
    let caps = conn.link.hello().capabilities;
    if !caps.iter().any(|c| c == "sessions") {
        return Ok(Choice::New);
    }
    let list = conn.link.get("session.list", json!({})).await?;
    let mut rows = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| active(s) && s["kind"] != "subagent" && s["id"].as_str().is_some_and(|id| !id.is_empty()))
        .collect::<Vec<_>>();
    rows.sort_by_cached_key(|s| std::cmp::Reverse(s["updated_at"].as_str().unwrap_or_default()));
    let (here, other): (Vec<_>, Vec<_>) = rows.into_iter().partition(|s| s["workspace"].as_str().is_some_and(is_here));
    if here.is_empty() {
        return Ok(Choice::New);
    }
    // Live tasks come first. One page bounds the work and never fetches
    // prompts or results. Older daemons already include the current activity.
    let page = if caps.iter().any(|c| c == "snapshot.task_pages") {
        conn.link.get("task.page", json!({"limit":(here.len()+other.len()).min(1000)})).await.unwrap_or_default()
    } else {
        Value::Null
    };
    let tasks = page["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| active(t))
        .filter_map(|t| Some((t["session"].as_str()?, t)))
        .collect::<HashMap<_, _>>();
    let lang = app.lang;
    let t = |key: &str| lang.t(key);
    let mut screen = List::open()?;
    let mut keys = healix_tui::input::Input::default();
    let (mut elsewhere, mut at) = (false, 0usize);
    let choice = loop {
        let shown = if elsewhere { &other } else { &here };
        let entry = |i: usize, width: usize| {
            let option = |label: String| {
                let label = text::fit(&label, width.saturating_sub(2));
                if at == i { cyan(&format!("› {label}")) } else { format!("  {label}") }
            };
            if i == 0 {
                let mut rows = vec![option(t("startup.new"))];
                rows.extend(shown.is_empty().then(|| dim(&text::fit(&t("startup.none"), width))));
                return rows;
            }
            let Some(s) = shown.get(i - 1) else {
                return vec![option(t(if elsewhere { "startup.here" } else { "startup.other" }))];
            };
            let state = t(&format!("dash.state.{}", s["state"].as_str().unwrap_or("")));
            let name = text::fit(&field(&s["name"]), width / 3);
            let age = view::ago(&s["updated_at"]);
            let task = work(lang, s, &tasks);
            let owner = t("dash.col.controller");
            let client = field(&s["controller"]);
            let dir = if elsewhere { format!("  ·  {}", field(&s["workspace"])) } else { String::new() };
            vec![
                option(format!("{name}  ·  {state}  ·  {age}")),
                text::fit(&format!("    {task}"), width),
                dim(&text::fit(&format!("    {owner}  {client}{dir}"), width)),
            ]
        };
        screen.draw(&Shown {
            about: "",
            title: &t("chat.local_daemon"),
            count: shown.len() + 2,
            at,
            entry: &entry,
            none: "",
            keys: (&t("startup.keys"), dim),
            input: None,
        })?;
        let k = match screen.next(&mut keys).await? {
            Some(Term::Key(k)) if k.kind != KeyEventKind::Release => k,
            _ => continue,
        };
        match k.code {
            KeyCode::Esc => break Choice::Cancel,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break Choice::Cancel,
            KeyCode::Up => at = at.saturating_sub(1),
            KeyCode::Down => at = (at + 1).min(shown.len() + 1),
            KeyCode::Enter if at == 0 => break Choice::New,
            KeyCode::Enter if at <= shown.len() => break join(shown[at - 1]),
            KeyCode::Tab | KeyCode::Enter => {
                elsewhere = !elsewhere;
                at = 0;
            }
            _ => {}
        }
    };
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_summary_without_a_controller_or_task_pages_cannot_claim_control() {
        let row = json!({"id":"legacy","state":"waiting_for_approval","activity":"waiting_for_approval"});
        assert!(active(&row));
        assert!(matches!(join(&row), Choice::Join { id, readonly: true } if id == "legacy"));
        assert_eq!(work(Lang::En, &row, &HashMap::new()), "Waiting for approval");
    }
}
