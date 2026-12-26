//! Choosing an earlier session, and keeping the list of them in order.
use super::screen::{Live, RawMode, Screen};
use crate::connect::{App, Conn, Kind};
use crate::view::{self, bold, cyan, dim, red, yellow};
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
async fn load(conn: &Conn, all: bool) -> Result<Vec<Value>> {
    let v = conn.link.get("session.list", json!({"all": all})).await?;
    let mut v: Vec<Value> = v.as_array().cloned().unwrap_or_default();
    v.retain(|s| s["kind"] != "subagent");
    v.sort_by_cached_key(|s| std::cmp::Reverse((ours(conn, s), s["updated_at"].as_str().unwrap_or("").to_string())));
    Ok(v)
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
    let mut list = load(conn, all).await?;
    // Tab switches between this directory and everywhere.
    let mut only_here = list.iter().any(|s| ours(conn, s));
    let mut asking = Asking::Filter;
    let mut editor = Editor::default();
    let (mut at, mut note) = (0usize, String::new());
    let mut screen = Screen::default();
    let _raw = RawMode::enter()?;
    let mut keys = healix_tui::input::Input::default();
    let mut filter = String::new();
    loop {
        if matches!(asking, Asking::Filter) {
            filter = editor.buf.to_lowercase();
        }
        let shown: Vec<&Value> = list
            .iter()
            .filter(|s| !only_here || ours(conn, s))
            .filter(|s| {
                let hay = format!("{} {} {}", title(s), s["workspace"].as_str().unwrap_or(""), s["id"]).to_lowercase();
                filter.split_whitespace().all(|w| hay.contains(w))
            })
            .collect();
        at = at.min(shown.len().saturating_sub(1));
        let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
        let (width, rows) = (usize::from(w.max(20)) - 1, usize::from(h).saturating_sub(6).clamp(3, 15));
        let from = (at + 1).saturating_sub(rows);
        let mut lines: Vec<String> = shown
            .iter()
            .enumerate()
            .skip(from)
            .take(rows)
            .map(|(i, s)| {
                let state = s["state"]
                    .as_str()
                    .filter(|s| *s != "idle")
                    .map(|s| format!(" [{}]", app.lang.word("dash.state", s)))
                    .unwrap_or_default();
                let tail = format!("{state}  {}  {}", view::ago(&s["updated_at"]), view::cell(&s["workspace"]));
                let head = text::fit(&title(s), (width / 2).max(16));
                let l = text::fit(&format!("{} {head}{tail}", if i == at { "›" } else { " " }), width);
                if i == at { cyan(&l) } else { l }
            })
            .collect();
        if shown.is_empty() {
            lines.push(dim(&t("history.none")));
        }
        let mine = list.iter().filter(|s| ours(conn, s)).count().to_string();
        let (key, total) = (if only_here { "history.here" } else { "history.everywhere" }, list.len().to_string());
        lines.insert(0, bold(&text::fit(&app.lang.tf(key, &[("here", &mine), ("all", &total)]), width)));
        lines.push(if note.is_empty() { dim(&t("history.keys")) } else { note.clone() });
        let label = match asking {
            Asking::Filter => dim("/ "),
            Asking::Rename => yellow(&t("history.rename")),
            Asking::Delete => red(&t("history.delete")),
        };
        let here = shown.get(at).map(|s| (*s).clone());
        let live = Live {
            partial: &lines.join("\n"),
            label: &label,
            input: &editor.buf,
            pos: editor.pos,
            ..Default::default()
        };
        screen.draw("", Some(&live))?;
        let k = match keys.next().await {
            Some(Ok(Term::Key(k))) if k.kind != KeyEventKind::Release => k,
            Some(Ok(Term::Paste(s))) => {
                editor.insert(&s.replace(['\r', '\n'], " "));
                continue;
            }
            Some(Ok(_)) => continue,
            Some(Err(e)) => return Err(e.into()),
            None => return Ok(None),
        };
        note.clear();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if k.code == KeyCode::Esc || ctrl && matches!(k.code, KeyCode::Char('c')) {
            if matches!(asking, Asking::Filter) {
                screen.draw("", None)?;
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
                    at = at.saturating_sub(rows);
                    continue;
                }
                (KeyCode::PageDown, _) => {
                    at += rows;
                    continue;
                }
                (KeyCode::Tab, _) => {
                    // Without sessions here there is nothing to switch to.
                    only_here = !only_here && list.iter().any(|s| ours(conn, s));
                    at = 0;
                    continue;
                }
                (KeyCode::Char('a'), true) => {
                    all = !all;
                    list = load(conn, all).await?;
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
                    Ok(()) => {
                        screen.draw("", None)?;
                        return Ok(s["id"].as_str().map(String::from));
                    }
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
            list = load(conn, all).await?;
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
            list = load(conn, all).await?;
        }
        asking = Asking::Filter;
        editor.set(&filter);
    }
}

fn outcome(r: Result<String>) -> String {
    match r {
        Ok(m) if m.is_empty() => m,
        Ok(m) => dim(&m),
        Err(e) => red(&view::clean(&view::error(&e)).replace('\n', " ")),
    }
}
