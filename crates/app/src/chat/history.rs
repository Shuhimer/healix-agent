//! Choosing an earlier session, and keeping the list of them in order.
use super::list::{List, Paint, Shown};
use crate::connect::{App, Conn, Kind};
use crate::view::{self, cyan, dim, red, yellow};
use anyhow::Result;
use crossterm::event::{Event as Term, KeyCode, KeyEventKind, KeyModifiers};
use healix_core::text;
use healix_tui::editor::{Action, Editor};
use serde_json::{Value, json};
use std::path::Path;

/// What the next line of input is for.
enum Asking {
    Filter,
    Rename,
    /// Deleting is final, so it needs a yes.
    Delete,
}

fn title(s: &Value) -> String {
    let t = view::cell(&s["title"]);
    match (s["named"] == true, t.as_str()) {
        (true, t) if t != "-" && s["title"] != s["name"] => format!("{} — {t}", view::cell(&s["name"])),
        (true, _) => view::cell(&s["name"]),
        (false, "" | "-") => format!("({})", view::short(&s["id"])),
        (false, t) => t.into(),
    }
}

/// Whether this is the current directory, also by a name that goes over a link.
pub fn is_here(dir: &str) -> bool {
    let Ok(here) = std::env::current_dir() else { return false };
    // Another computer is not asked.
    let real = |p: &Path| (!healix_platform::sys::names_host(dir)).then(|| p.canonicalize().ok()).flatten();
    Path::new(dir) == here || real(Path::new(dir)).is_some_and(|d| real(&here) == Some(d))
}

/// Whether a session works in the current directory.
fn ours(conn: &Conn, s: &Value) -> bool {
    !matches!(conn.kind, Kind::Remote(_)) && s["workspace"].as_str().is_some_and(is_here)
}

/// Sessions of this directory first, the latest on top.
async fn load(conn: &Conn, all: bool) -> Result<(Vec<Value>, usize)> {
    let v = crate::sessions::Query { all, ..Default::default() }.list(&conn.link).await?;
    // Pages are newest first. Check the filesystem once per session
    // on load, rather than on every keystroke while filtering.
    let (mut here, other): (Vec<_>, Vec<_>) =
        v.into_iter().filter(|s| s["kind"] != "subagent").partition(|s| ours(conn, s));
    let count = here.len();
    here.extend(other);
    Ok((here, count))
}

/// Make an old session usable again.
pub async fn revive(conn: &Conn, s: &Value) -> Result<()> {
    let id = json!({"session": s["id"]});
    match s["state"].as_str() {
        Some("archived") => {
            conn.link.act("session.restore", id).await?;
        }
        Some("stopped") => {
            conn.link.act("session.restart", id).await?;
        }
        _ => {}
    }
    Ok(())
}

/// Let the person choose. `None` if they leave without.
pub async fn choose(app: &App, conn: &Conn) -> Result<Option<String>> {
    let t = |k: &str| app.lang.t(k);
    let mut all = false;
    let (mut list, mut count) = load(conn, all).await?;
    // Tab switches between this directory and everywhere.
    let mut only_here = count > 0;
    let mut asking = Asking::Filter;
    let mut editor = Editor::default();
    let mut at = 0usize;
    let mut note: (String, Paint) = (String::new(), dim);
    let mut screen = List::open()?;
    let mut keys = healix_tui::input::Input::default();
    let mut filter = String::new();
    loop {
        if matches!(asking, Asking::Filter) {
            filter = editor.buf.to_lowercase();
        }
        let shown: Vec<&Value> = list
            .iter()
            .take(if only_here { count } else { list.len() })
            .filter(|s| {
                let hay = format!("{} {} {}", title(s), s["workspace"].as_str().unwrap_or(""), s["id"]).to_lowercase();
                filter.split_whitespace().all(|w| hay.contains(w))
            })
            .collect();
        at = at.min(shown.len().saturating_sub(1));
        let entry = |i: usize, width: usize| {
            let s = shown[i];
            let state = s["state"]
                .as_str()
                .filter(|s| *s != "idle")
                .map(|s| format!(" [{}]", app.lang.word("dash.state", s)))
                .unwrap_or_default();
            let tail = format!("{state}  {}  {}", view::ago(&s["updated_at"]), view::cell(&s["workspace"]));
            let head = text::fit(&title(s), (width / 2).max(16));
            let l = text::fit(&format!("{} {head}{tail}", if i == at { "›" } else { " " }), width);
            vec![if i == at { cyan(&l) } else { l }]
        };
        let mine = count.to_string();
        let (key, total) = (if only_here { "history.here" } else { "history.everywhere" }, list.len().to_string());
        let (label, paint): (_, Paint) = match asking {
            Asking::Filter => ("/".into(), dim),
            Asking::Rename => (t("history.rename"), yellow),
            Asking::Delete => (t("history.delete"), red),
        };
        let keys_text = t("history.keys");
        screen.draw(&Shown {
            about: "",
            title: &app.lang.tf(key, &[("here", &mine), ("all", &total)]),
            count: shown.len(),
            at,
            entry: &entry,
            none: &t("history.none"),
            keys: if note.0.is_empty() { (&keys_text, dim) } else { (&note.0, note.1) },
            input: Some((&label, paint, &editor.buf, editor.pos)),
        })?;
        let here = shown.get(at).map(|s| (*s).clone());
        let k = match screen.next(&mut keys).await? {
            Some(Term::Key(k)) if k.kind != KeyEventKind::Release => k,
            Some(Term::Paste(s)) => {
                editor.insert(&s.replace(['\r', '\n'], " "));
                continue;
            }
            _ => continue,
        };
        note.0.clear();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if k.code == KeyCode::Esc || ctrl && matches!(k.code, KeyCode::Char('c')) {
            if matches!(asking, Asking::Filter) {
                return Ok(None);
            }
            asking = Asking::Filter;
            editor.set(&filter);
            continue;
        }
        if matches!(asking, Asking::Filter) {
            let act = match (k.code, ctrl) {
                (KeyCode::Up, _) | (KeyCode::Char('p'), true) => {
                    at = at.saturating_sub(1);
                    continue;
                }
                (KeyCode::Down, _) | (KeyCode::Char('n'), true) => {
                    at += 1;
                    continue;
                }
                (KeyCode::PageUp, _) => {
                    at = at.saturating_sub(screen.page);
                    continue;
                }
                (KeyCode::PageDown, _) => {
                    at += screen.page;
                    continue;
                }
                (KeyCode::Tab, _) => {
                    // Without sessions here there is nothing to switch to.
                    only_here = !only_here && count > 0;
                    at = 0;
                    continue;
                }
                (KeyCode::Char('a'), true) => {
                    all = !all;
                    (list, count) = load(conn, all).await?;
                    continue;
                }
                (KeyCode::Char(c @ ('r' | 'd' | 'b' | 'x')), true) => Some(c),
                (KeyCode::Enter, _) => Some('o'),
                _ => None,
            };
            let Some(act) = act else {
                editor.key(k);
                continue;
            };
            let Some(s) = here else { continue };
            let one = json!({"session": s["id"]});
            let r = match act {
                'o' => match revive(conn, &s).await {
                    Ok(()) => return Ok(s["id"].as_str().map(String::from)),
                    Err(e) => Err(e),
                },
                'r' => {
                    asking = Asking::Rename;
                    editor.set(s["title"].as_str().unwrap_or(""));
                    continue;
                }
                'd' => {
                    asking = Asking::Delete;
                    editor.set("");
                    continue;
                }
                'b' => conn.link.act("session.fork", one).await.map(|_| t("history.branched")).map_err(Into::into),
                _ => {
                    let m = if s["state"] == "archived" { "session.restore" } else { "session.archive" };
                    conn.link.act(m, one).await.map(|_| t("history.archived")).map_err(Into::into)
                }
            };
            note = outcome(r);
            (list, count) = load(conn, all).await?;
            continue;
        }
        let Action::Submit(input) = editor.key(k) else { continue };
        let input = input.trim().to_string();
        if let Some(s) = here {
            let r = match asking {
                Asking::Rename => {
                    let p = json!({"session": s["id"], "title": input});
                    conn.link.act("session.update", p).await.map(|_| String::new())
                }
                Asking::Delete if matches!(input.to_lowercase().as_str(), "y" | "yes" | "예" | "네") => {
                    let p = json!({"session": s["id"], "confirm": s["id"]});
                    conn.link.act("session.delete", p).await.map(|_| t("history.deleted"))
                }
                _ => Ok(String::new()),
            };
            note = outcome(r.map_err(Into::into));
            (list, count) = load(conn, all).await?;
        }
        asking = Asking::Filter;
        editor.set(&filter);
    }
}

fn outcome(r: Result<String>) -> (String, Paint) {
    match r {
        Ok(m) => (m, dim),
        Err(e) => (view::clean(&view::error(&e)), red),
    }
}
