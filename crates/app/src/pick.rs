//! Choosing from a list with the keyboard.
use crate::chat::list::{List, Shown};
use crate::chat::screen::{Live, RawMode, Screen};
use crate::chat::transcript::{note, say};
use crate::view::{bold, cyan, dim};
use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use healix_core::text;
use healix_tui::editor::Editor;
use healix_tui::input::Keys;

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

/// One of a list, which typing narrows, or with `many` any number. `about` is
/// what to know before: what was printed cannot be seen meanwhile.
///
/// Waits for keys without giving way to other tasks.
pub fn pick(about: &str, title: &str, keys: &str, items: &mut [Item], at: usize, many: bool) -> Result<Picked> {
    said(title, items, |items| ask(about, title, keys, items, at, many, false))
}

/// Any number of a list whose order matters. Left and right move the current
/// one within `items`.
pub fn arrange(about: &str, title: &str, keys: &str, items: &mut [Item]) -> Result<Picked> {
    said(title, items, |items| ask(about, title, keys, items, 0, true, true))
}

fn said(title: &str, items: &mut [Item], f: impl FnOnce(&mut [Item]) -> Result<Picked>) -> Result<Picked> {
    let r = f(items)?;
    if let Picked::These(i) = &r
        && !i.is_empty()
    {
        let l: Vec<&str> = i.iter().map(|i| items[*i].label.as_str()).collect();
        say(format!("{} {}", dim(title), l.join(", ")));
    }
    Ok(r)
}

fn ask(
    about: &str,
    title: &str,
    keys: &str,
    items: &mut [Item],
    mut at: usize,
    many: bool,
    moves: bool,
) -> Result<Picked> {
    let mut editor = Editor::default();
    let mut list = List::open()?;
    let typed = Keys::default();
    let r = loop {
        let filter = editor.buf.to_lowercase();
        let shown: Vec<usize> = (0..items.len())
            .filter(|i| {
                let hay = format!("{} {}", items[*i].label, items[*i].detail).to_lowercase();
                filter.split_whitespace().all(|w| hay.contains(w))
            })
            .collect();
        at = at.min(shown.len().saturating_sub(1));
        let widest = shown.iter().map(|i| text::width(&items[*i].label)).max().unwrap_or(0);
        let details = shown.iter().any(|i| !items[*i].detail.is_empty());
        let entry = |n: usize, width: usize| {
            let it = &items[shown[n]];
            let mark = if n == at { "›" } else { " " };
            let check = match (many, it.on) {
                (false, _) => "",
                (_, true) => "[x] ",
                _ => "[ ] ",
            };
            let most = if details { width / 2 } else { width };
            let label = text::fit(&it.label, most);
            let gap = " ".repeat(widest.min(most).saturating_sub(text::width(&label)));
            let l = format!("{mark} {check}{label}{gap}  {}", it.detail);
            let l = text::fit(l.trim_end(), width);
            vec![if n == at { cyan(&l) } else { l }]
        };
        list.draw(&Shown {
            about,
            title,
            count: shown.len(),
            at,
            entry: &entry,
            none: "-",
            keys: (keys, dim),
            input: (!many).then_some(("/", dim, &editor.buf, editor.pos)),
        })?;
        let k = match list.read(&typed)? {
            Some(Event::Key(k)) if k.kind != KeyEventKind::Release => k,
            Some(Event::Paste(s)) if !many => {
                editor.insert(&s.replace(['\r', '\n'], " "));
                continue;
            }
            _ => continue,
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match (k.code, ctrl) {
            (KeyCode::Esc, _) | (KeyCode::Char('c'), true) => break Picked::Nothing,
            (KeyCode::Left, _) if moves && at > 0 => {
                items.swap(at, at - 1);
                at -= 1;
            }
            (KeyCode::Right, _) if moves && at + 1 < items.len() => {
                items.swap(at, at + 1);
                at += 1;
            }
            (KeyCode::Up, _) | (KeyCode::Char('p'), true) => at = at.saturating_sub(1),
            (KeyCode::Down, _) | (KeyCode::Char('n'), true) => at += 1,
            (k @ (KeyCode::PageUp | KeyCode::PageDown), _) if list.turn(k == KeyCode::PageDown) => {}
            (KeyCode::PageUp, _) => at = at.saturating_sub(list.page),
            (KeyCode::PageDown, _) => at += list.page,
            (KeyCode::Tab, _) if !many => break Picked::More,
            (KeyCode::Char(' '), _) if many => {
                if let Some(i) = shown.get(at) {
                    items[*i].on = !items[*i].on;
                }
            }
            // Nobody agrees to what could not be read.
            (KeyCode::Enter, _) if list.hidden => {}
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
    Ok(r)
}

/// One of a list, where nothing more can be asked for. Leaves no trace.
pub fn choose(about: &str, title: &str, keys: &str, items: &mut [Item]) -> Result<Picked> {
    loop {
        let r = ask(about, title, keys, items, 0, false, false)?;
        if r != Picked::More {
            return Ok(r);
        }
    }
}

/// One line from the person, or nothing after Escape. With `hidden` only its
/// length is shown.
pub fn input(title: &str, keys: &str, initial: &str, hidden: bool) -> Result<Option<String>> {
    checked_input(title, keys, initial, |_| hidden, |_| None)
}

/// Validate before echoing the accepted value or adding it to the transcript.
pub fn checked_input(
    title: &str,
    keys: &str,
    initial: &str,
    hidden: impl Fn(&str) -> bool,
    problem: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>> {
    let mut editor = Editor::default();
    editor.set(initial);
    let mut error = None;
    let mut screen = Screen::default();
    let _end = healix_platform::sys::HoldEnd::new();
    let _raw = RawMode::enter()?;
    let typed = Keys::default();
    let r = loop {
        let width = usize::from(crossterm::terminal::size().map_or(80, |s| s.0).max(20)) - 1;
        let head =
            format!("{}\n{}", bold(&text::fit(title, width)), dim(&text::fit(error.as_deref().unwrap_or(keys), width)));
        let dots = |s: &str| "•".repeat(s.chars().count());
        let (shown, pos) = if hidden(&editor.buf) {
            (dots(&editor.buf), dots(&editor.buf[..editor.pos]).len())
        } else {
            (editor.buf.clone(), editor.pos)
        };
        screen.draw("", Some(&Live { partial: &head, label: "› ", input: &shown, pos, ..Default::default() }))?;
        // A key release can follow Enter immediately on Windows. Keep the
        // validation message through releases, focus changes and redraws.
        match typed.read()? {
            Event::Paste(s) => {
                error = None;
                editor.insert(s.trim());
            }
            Event::Key(k) if k.kind != KeyEventKind::Release => match (k.code, k.modifiers) {
                (KeyCode::Esc, _) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => break None,
                (KeyCode::Enter, _) if !editor.buf.trim().is_empty() => {
                    let value = editor.buf.trim();
                    error = problem(value);
                    if error.is_none() {
                        break Some(value.to_owned());
                    }
                }
                (KeyCode::Enter | KeyCode::Tab | KeyCode::Up | KeyCode::Down, _)
                | (KeyCode::Char('j'), KeyModifiers::CONTROL) => {}
                _ => {
                    error = None;
                    editor.key(k);
                }
            },
            _ => {}
        }
    };
    let done = match &r {
        Some(v) => format!("{} {}", dim(title), if hidden(v) { "••••".into() } else { crate::view::clean(v) }),
        None => String::new(),
    };
    screen.draw(&done, None)?;
    if !done.is_empty() {
        note(done);
    }
    Ok(r)
}

/// Let go of the runtime's thread while the person thinks.
pub fn wait<T>(f: impl FnOnce() -> T) -> T {
    tokio::task::block_in_place(f)
}
