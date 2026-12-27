//! A read-only view of active sessions before a terminal chooses where to work.
use super::history::is_here;
use super::screen::{Live, RawMode, Screen};
use crate::connect::{App, Conn};
use crate::view::{self, bold, cyan, dim};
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
    let mut screen = Screen::default();
    let _raw = RawMode::enter()?;
    let mut keys = healix_tui::input::Input::default();
    let (mut elsewhere, mut at) = (false, 0usize);
    let choice = loop {
        let shown = if elsewhere { &other } else { &here };
        let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
        let width = usize::from(w.saturating_sub(1));
        let count = (usize::from(h).saturating_sub(6) / 3).clamp(1, 10);
        let mut lines = vec![bold(&text::fit(&t("chat.local_daemon"), width))];
        let option = |i, label: String| {
            let label = text::fit(&label, width.saturating_sub(2));
            if at == i { cyan(&format!("› {label}")) } else { format!("  {label}") }
        };
        lines.push(option(0, t("startup.new")));
        if shown.is_empty() {
            lines.push(dim(&text::fit(&t("startup.none"), width)));
        }
        let start = at.min(shown.len()).saturating_sub(count);
        for (i, s) in shown.iter().enumerate().skip(start).take(count) {
            let state = t(&format!("dash.state.{}", s["state"].as_str().unwrap_or("")));
            let name = text::fit(&field(&s["name"]), width / 3);
            let age = view::ago(&s["updated_at"]);
            lines.push(option(i + 1, format!("{name}  ·  {state}  ·  {age}")));
            let task = work(lang, s, &tasks);
            lines.push(text::fit(&format!("    {task}"), width));
            let owner = t("dash.col.controller");
            let client = field(&s["controller"]);
            let dir = if elsewhere { format!("  ·  {}", field(&s["workspace"])) } else { String::new() };
            lines.push(dim(&text::fit(&format!("    {owner}  {client}{dir}"), width)));
        }
        lines.push(option(shown.len() + 1, t(if elsewhere { "startup.here" } else { "startup.other" })));
        let live = Live {
            partial: &lines.join("\n"),
            label: &dim(&text::fit(&t("startup.keys"), width)),
            ..Default::default()
        };
        screen.draw("", Some(&live))?;
        let k = match keys.next().await.transpose()? {
            Some(Term::Key(k)) if k.kind != KeyEventKind::Release => k,
            Some(_) => continue,
            None => break Choice::Cancel,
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
    screen.draw("", None)?;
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
