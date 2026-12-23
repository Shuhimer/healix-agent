//! Choosing from a list with the keyboard.
use crate::chat::screen::{Live, RawMode, Screen};
use crate::view::{bold, cyan, dim};
use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
use healix_core::text;
use healix_tui::editor::Editor;

pub struct Item {
    pub label: String,
    pub detail: String,
    /// For lists where several can be chosen.
    pub on: bool,
}
impl Item {
    pub fn new(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { label: label.into(), detail: detail.into(), on: true }
    }
}

#[derive(Debug, PartialEq)]
pub enum Picked {
    /// Numbers in the list as it was given.
    These(Vec<usize>),
    /// Tab: the person wants more to choose from.
    More,
    Nothing,
}

/// One of a list, which typing narrows, or with `many` any number.
///
/// Waits for keys without giving way to other tasks.
pub fn pick(title: &str, keys: &str, items: &mut [Item], mut at: usize, many: bool) -> Result<Picked> {
    let mut editor = Editor::default();
    let mut screen = Screen::default();
    let _raw = RawMode::enter()?;
    let r = loop {
        let filter = editor.buf.to_lowercase();
        let shown: Vec<usize> = (0..items.len())
            .filter(|i| {
                let hay = format!("{} {}", items[*i].label, items[*i].detail).to_lowercase();
                filter.split_whitespace().all(|w| hay.contains(w))
            })
            .collect();
        at = at.min(shown.len().saturating_sub(1));
        let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
        let (width, rows) = (usize::from(w.max(20)) - 1, usize::from(h).saturating_sub(6).clamp(3, 15));
        let from = (at + 1).saturating_sub(rows);
        let wide = shown.iter().map(|i| text::width(&items[*i].label)).max().unwrap_or(0).min(width / 2);
        let mut lines = vec![bold(&text::fit(title, width))];
        lines.extend(shown.iter().enumerate().skip(from).take(rows).map(|(n, i)| {
            let it = &items[*i];
            let mark = if n == at { "›" } else { " " };
            let check = match (many, it.on) {
                (false, _) => "",
                (_, true) => "[x] ",
                _ => "[ ] ",
            };
            let label = text::fit(&it.label, width / 2);
            let gap = " ".repeat(wide.saturating_sub(text::width(&label)));
            let l = text::fit(&format!("{mark} {check}{label}{gap}  {}", it.detail), width);
            if n == at { cyan(&l) } else { l }
        }));
        if shown.is_empty() {
            lines.push(dim("-"));
        }
        lines.push(dim(&text::fit(keys, width)));
        let label = if many { String::new() } else { dim("/ ") };
        let live = Live { partial: &lines.join("\n"), status: "", label: &label, input: &editor.buf, pos: editor.pos };
        screen.draw("", Some(&live))?;
        let k = match read()? {
            Event::Key(k) if k.kind != KeyEventKind::Release => k,
            Event::Paste(s) if !many => {
                editor.insert(&s.replace(['\r', '\n'], " "));
                continue;
            }
            _ => continue,
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match (k.code, ctrl) {
            (KeyCode::Esc, _) | (KeyCode::Char('c'), true) => break Picked::Nothing,
            (KeyCode::Up, _) | (KeyCode::Char('p'), true) => at = at.saturating_sub(1),
            (KeyCode::Down, _) | (KeyCode::Char('n'), true) => at += 1,
            (KeyCode::PageUp, _) => at = at.saturating_sub(rows),
            (KeyCode::PageDown, _) => at += rows,
            (KeyCode::Tab, _) if !many => break Picked::More,
            (KeyCode::Char(' '), _) if many => {
                if let Some(i) = shown.get(at) {
                    items[*i].on = !items[*i].on;
                }
            }
            (KeyCode::Enter, _) if many => break Picked::These((0..items.len()).filter(|i| items[*i].on).collect()),
            (KeyCode::Enter, _) => {
                if let Some(i) = shown.get(at) {
                    break Picked::These(vec![*i]);
                }
            }
            _ if many => {}
            _ => {
                editor.key(k);
            }
        }
    };
    screen.draw("", None)?;
    Ok(r)
}
