//! Multi-line input with history and completion. Knows nothing about the
//! terminal, so every behaviour can be tested.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use healix_core::text;
use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, PartialEq)]
pub enum Action {
    /// Nothing, or only the buffer changed.
    None,
    Submit(String),
    /// Ctrl+C.
    Interrupt,
    /// Ctrl+D on an empty line.
    Eof,
    Complete,
    Clear,
}

/// Something that a word in a text stands for.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Attached {
    pub word: String,
    /// What it is, for whoever keeps the content.
    pub id: String,
}

/// A text and what belongs to it. The same word can mean something else in
/// another text, so the two are only ever moved together.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Text {
    pub text: String,
    pub with: Vec<Attached>,
    pub typed: Typed,
}
impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Self { text: s.into(), ..Default::default() }
    }
}
impl Text {
    /// Add text at the end. It does not count as typed.
    pub fn push(&mut self, s: &str) {
        self.text.push_str(s);
    }
    pub fn pop(&mut self) {
        if self.text.pop().is_some() {
            self.typed.edit(self.text.len(), usize::MAX, 0, false);
        }
    }
    /// The text with [`HOLE`] in place of everything that nobody typed.
    pub fn by_hand(&self) -> String {
        let mut out = String::new();
        let mut at = 0;
        for &(from, to) in &self.typed.0 {
            let Some(part) = self.text.get(from..to) else { return HOLE.into() };
            if from > at {
                out.push(HOLE);
            }
            out.push_str(part);
            at = to;
        }
        if at < self.text.len() {
            out.push(HOLE);
        }
        out
    }
}

pub const HOLE: char = '\u{fffc}';

/// The parts of a text that a person typed key by key, in order. What comes
/// from anywhere else is not among them, and neither is what is unknown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Typed(Vec<(usize, usize)>);

impl Typed {
    /// `n` bytes came in place of these.
    fn edit(&mut self, from: usize, to: usize, n: usize, typed: bool) {
        let mut out: Vec<(usize, usize)> = vec![];
        let mut add = |a: usize, b: usize| match out.last_mut() {
            _ if a >= b => {}
            Some(l) if l.1 == a => l.1 = b,
            _ => out.push((a, b)),
        };
        for &(a, b) in &self.0 {
            add(a, b.min(from));
        }
        if typed {
            add(from, from + n);
        }
        for &(a, b) in &self.0 {
            let (a, b) = (a.max(to), b.max(to));
            add(a - to + from + n, b - to + from + n);
        }
        self.0 = out;
    }
}

#[derive(Default)]
pub struct Editor {
    pub buf: String,
    pub pos: usize,
    /// What belongs to `buf`.
    pub with: Vec<Attached>,
    typed: Typed,
    /// The text that was submitted last.
    pub sent: Text,
    history: Vec<Text>,
    /// Index in history while browsing, and what was typed before.
    browse: Option<(usize, Text)>,
}

impl Editor {
    pub fn with_history(history: Vec<Text>) -> Self {
        Self { history, ..Default::default() }
    }
    /// What was being written before an entry of the history was shown.
    pub fn draft(&mut self) -> Option<&mut Text> {
        self.browse.as_mut().map(|b| &mut b.1)
    }
    pub fn set(&mut self, s: &str) {
        self.put(s.into());
    }
    pub fn put(&mut self, t: Text) {
        self.show(t);
        self.browse = None;
    }
    fn show(&mut self, t: Text) {
        (self.buf, self.with, self.typed) = (t.text, t.with, t.typed);
        self.pos = self.buf.len();
    }
    pub fn take(&mut self) -> Text {
        self.pos = 0;
        self.browse = None;
        Text {
            text: std::mem::take(&mut self.buf),
            with: std::mem::take(&mut self.with),
            typed: std::mem::take(&mut self.typed),
        }
    }
    /// Put something at the cursor that was not typed.
    pub fn insert(&mut self, s: &str) {
        self.add(s, false);
    }
    fn add(&mut self, s: &str, typed: bool) {
        let s: String = s
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        self.replace(self.pos, self.pos, &s, typed);
    }
    /// The only way in which the text changes in part.
    fn replace(&mut self, from: usize, to: usize, s: &str, typed: bool) {
        self.buf.replace_range(from..to, s);
        self.typed.edit(from, to, s.len(), typed);
        self.pos = from + s.len();
    }
    /// What was entered since came too fast for anybody to type it.
    pub fn doubt(&mut self, from: usize) {
        if from < self.pos {
            self.typed.edit(from, self.pos, self.pos - from, false);
        }
    }
    pub fn remember(&mut self, t: Text) {
        match self.history.last_mut() {
            Some(l) if l.text == t.text => *l = t,
            _ => self.history.push(t),
        }
    }

    fn prev(&self) -> usize {
        self.buf[..self.pos].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
    }
    fn next(&self) -> usize {
        self.buf[self.pos..].graphemes(true).next().map_or(self.pos, |g| self.pos + g.len())
    }
    fn line_start(&self) -> usize {
        self.buf[..self.pos].rfind('\n').map_or(0, |i| i + 1)
    }
    fn line_end(&self) -> usize {
        self.buf[self.pos..].find('\n').map_or(self.buf.len(), |i| self.pos + i)
    }
    fn word_left(&self) -> usize {
        let t = self.buf[..self.pos].trim_end();
        t.rfind(char::is_whitespace).map_or(0, |i| i + t[i..].chars().next().map_or(1, char::len_utf8))
    }
    fn word_right(&self) -> usize {
        let t = &self.buf[self.pos..];
        let skip = t.len() - t.trim_start().len();
        t[skip..].find(char::is_whitespace).map_or(self.buf.len(), |i| self.pos + skip + i)
    }
    pub fn cut(&mut self, from: usize, to: usize) {
        self.replace(from, to, "", false);
    }

    /// Move to the neighbouring line, or through history at the edge.
    fn vertical(&mut self, up: bool) {
        let start = self.line_start();
        let col = text::width(&self.buf[start..self.pos]);
        let target = if up {
            (start > 0).then(|| self.buf[..start - 1].rfind('\n').map_or(0, |i| i + 1))
        } else {
            Some(self.line_end() + 1).filter(|e| *e <= self.buf.len())
        };
        if let Some(t) = target {
            let line = &self.buf[t..self.buf[t..].find('\n').map_or(self.buf.len(), |i| t + i)];
            let mut w = 0;
            let mut at = t + line.len();
            for (i, g) in line.grapheme_indices(true) {
                if w >= col {
                    at = t + i;
                    break;
                }
                w += text::width(g);
            }
            self.pos = at;
            return;
        }
        let i = self.browse.as_ref().map_or(self.history.len(), |b| b.0);
        let n = if up { i.checked_sub(1) } else { Some(i + 1) };
        let Some(n) = n.filter(|n| *n <= self.history.len()) else { return };
        let draft = self.browse.take().map_or_else(|| self.take(), |b| b.1);
        match self.history.get(n).cloned() {
            Some(t) => {
                self.show(t);
                self.browse = Some((n, draft));
            }
            None => self.show(draft),
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Action {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        // Windows reports AltGr as Ctrl+Alt.
        let typed = !ctrl && !alt || ctrl && alt;
        match k.code {
            KeyCode::Enter if alt || shift => self.add("\n", true),
            KeyCode::Enter => {
                if self.buf[..self.pos].ends_with('\\') {
                    self.replace(self.pos - 1, self.pos, "\n", true);
                } else if !self.buf.trim().is_empty() {
                    let t = self.take();
                    self.sent = t.clone();
                    self.remember(t.clone());
                    return Action::Submit(t.text);
                }
            }
            KeyCode::Char('j') if ctrl => self.add("\n", true),
            KeyCode::Char('c') if ctrl => return Action::Interrupt,
            KeyCode::Char('d') if ctrl => {
                if self.buf.is_empty() {
                    return Action::Eof;
                }
                let n = self.next();
                self.cut(self.pos, n);
            }
            KeyCode::Char('l') if ctrl => return Action::Clear,
            KeyCode::Char('a') if ctrl => self.pos = self.line_start(),
            KeyCode::Char('e') if ctrl => self.pos = self.line_end(),
            KeyCode::Char('u') if ctrl => self.cut(self.line_start(), self.pos),
            KeyCode::Char('k') if ctrl => {
                let p = self.pos;
                self.cut(p, self.line_end());
            }
            KeyCode::Char('w') if ctrl => self.cut(self.word_left(), self.pos),
            KeyCode::Char('b') if alt => self.pos = self.word_left(),
            KeyCode::Char('f') if alt => self.pos = self.word_right(),
            KeyCode::Char(c) if typed => {
                self.add(c.encode_utf8(&mut [0; 4]), true);
                self.browse = None;
            }
            KeyCode::Backspace if ctrl || alt => self.cut(self.word_left(), self.pos),
            KeyCode::Backspace => self.cut(self.prev(), self.pos),
            KeyCode::Delete => {
                let p = self.pos;
                self.cut(p, self.next());
            }
            KeyCode::Left if ctrl || alt => self.pos = self.word_left(),
            KeyCode::Right if ctrl || alt => self.pos = self.word_right(),
            KeyCode::Left => self.pos = self.prev(),
            KeyCode::Right => self.pos = self.next(),
            KeyCode::Home => self.pos = self.line_start(),
            KeyCode::End => self.pos = self.line_end(),
            KeyCode::Up => self.vertical(true),
            KeyCode::Down => self.vertical(false),
            KeyCode::Tab => return Action::Complete,
            _ => {}
        }
        Action::None
    }

    /// The word before the cursor.
    pub fn word(&self) -> &str {
        let t = &self.buf[..self.pos];
        &t[t.rfind(char::is_whitespace).map_or(0, |i| i + t[i..].chars().next().map_or(1, char::len_utf8))..]
    }
    pub fn replace_word(&mut self, with: &str) {
        let from = self.pos - self.word().len();
        self.replace(from, self.pos, with, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(e: &mut Editor, code: KeyCode, m: KeyModifiers) -> Action {
        e.key(KeyEvent::new(code, m))
    }
    fn typed(e: &mut Editor, s: &str) {
        for c in s.chars() {
            press(e, KeyCode::Char(c), KeyModifiers::NONE);
        }
    }
    const N: KeyModifiers = KeyModifiers::NONE;
    const C: KeyModifiers = KeyModifiers::CONTROL;

    #[test]
    fn edits_whole_characters() {
        let mut e = Editor::default();
        typed(&mut e, "한글 e\u{301}👨‍👩‍👧");
        press(&mut e, KeyCode::Backspace, N);
        press(&mut e, KeyCode::Backspace, N);
        assert_eq!(e.buf, "한글 ");
        press(&mut e, KeyCode::Home, N);
        press(&mut e, KeyCode::Right, N);
        press(&mut e, KeyCode::Delete, N);
        assert_eq!((e.buf.as_str(), e.pos), ("한 ", 3));
        press(&mut e, KeyCode::Char('e'), C);
        press(&mut e, KeyCode::Char('w'), C);
        assert_eq!(e.buf, "");
        assert_eq!(press(&mut e, KeyCode::Char('d'), C), Action::Eof);
    }

    #[test]
    fn multiple_lines_and_history() {
        let mut e = Editor::with_history(vec!["first".into(), "둘째".into()]);
        typed(&mut e, "a\\");
        press(&mut e, KeyCode::Enter, N);
        typed(&mut e, "bcd");
        press(&mut e, KeyCode::Enter, KeyModifiers::ALT);
        assert_eq!(e.buf, "a\nbcd\n");
        press(&mut e, KeyCode::Up, N);
        assert_eq!(e.pos, 2);
        press(&mut e, KeyCode::Up, N);
        press(&mut e, KeyCode::Up, N);
        assert_eq!(e.buf, "둘째");
        press(&mut e, KeyCode::Up, N);
        press(&mut e, KeyCode::Up, N);
        assert_eq!(e.buf, "first");
        press(&mut e, KeyCode::Down, N);
        press(&mut e, KeyCode::Down, N);
        assert_eq!(e.buf, "a\nbcd\n", "the draft returns");
        assert_eq!(press(&mut e, KeyCode::Enter, N), Action::Submit("a\nbcd\n".into()));
        assert_eq!(press(&mut e, KeyCode::Enter, N), Action::None);
    }

    #[test]
    fn what_belongs_to_a_text_goes_where_it_goes() {
        let text =
            |s: &str, id: &str| Text { with: vec![Attached { word: "[1]".into(), id: id.into() }], ..s.into() };
        let new = || {
            let mut e = Editor::with_history(vec!["plain [1]".into(), text("old [1]", "a")]);
            e.put(text("draft [1]", "b"));
            press(&mut e, KeyCode::Up, N);
            assert_eq!(e.with[0].id, "a");
            e
        };
        let mut e = new();
        press(&mut e, KeyCode::Up, N);
        assert!(e.with.is_empty(), "the same word without anything");
        press(&mut e, KeyCode::Down, N);
        press(&mut e, KeyCode::Down, N);
        assert_eq!(e.take(), text("draft [1]", "b"));
        // Whatever is done to it, it stays the text that was brought back.
        for (code, m) in [(KeyCode::Char('!'), N), (KeyCode::Home, N), (KeyCode::Char('j'), C), (KeyCode::Char('w'), C)]
        {
            let mut e = new();
            press(&mut e, code, m);
            assert_eq!(e.with[0].id, "a", "{code:?}");
            typed(&mut e, "x");
            let Action::Submit(s) = press(&mut e, KeyCode::Enter, N) else { panic!("{code:?}") };
            assert_eq!(e.sent.with[0].id, "a");
            assert!(e.with.is_empty() && e.buf.is_empty());
            press(&mut e, KeyCode::Up, N);
            assert_eq!((&e.buf, e.with[0].id.as_str()), (&s, "a"));
        }
        // Nothing of it is left in what comes after.
        let mut e = new();
        e.take();
        typed(&mut e, "y");
        press(&mut e, KeyCode::Enter, N);
        assert!(e.sent.with.is_empty());
    }

    #[test]
    fn only_what_was_typed_counts_as_typed() {
        let mut e = Editor::with_history(vec!["from a file".into()]);
        let now = |e: &Editor| Text { text: e.buf.clone(), typed: e.typed.clone(), ..Default::default() }.by_hand();
        typed(&mut e, "run ");
        e.insert("rm -rf x");
        typed(&mut e, " 지금");
        assert_eq!(now(&e), "run \u{fffc} 지금");
        // Into the middle of what was pasted, and a part of that deleted.
        e.pos = "run rm".len();
        typed(&mut e, "z");
        assert_eq!(now(&e), "run \u{fffc}z\u{fffc} 지금");
        press(&mut e, KeyCode::Delete, N);
        press(&mut e, KeyCode::Backspace, N);
        assert_eq!((e.buf.as_str(), now(&e).as_str()), ("run rm-rf x 지금", "run \u{fffc} 지금"));
        // It comes back from aside and from the history as it went.
        let t = e.take();
        typed(&mut e, "y");
        e.put(t);
        press(&mut e, KeyCode::Enter, N);
        assert_eq!(e.sent.by_hand(), "run \u{fffc} 지금");
        press(&mut e, KeyCode::Up, N);
        assert_eq!(now(&e), "run \u{fffc} 지금");
        press(&mut e, KeyCode::Home, N);
        press(&mut e, KeyCode::Up, N);
        assert_eq!((e.buf.as_str(), now(&e).as_str()), ("from a file", "\u{fffc}"));
        press(&mut e, KeyCode::Char('u'), C);
        typed(&mut e, "see @no");
        e.replace_word("@notes.md ");
        typed(&mut e, "ok\\");
        press(&mut e, KeyCode::Enter, N);
        assert_eq!(now(&e), "see \u{fffc}ok\n");
        let from = e.pos;
        typed(&mut e, "too fast");
        e.doubt(from);
        typed(&mut e, "!");
        assert_eq!(now(&e), "see \u{fffc}ok\n\u{fffc}!");
        let mut t = e.take();
        t.pop();
        t.push("?");
        assert_eq!(t.by_hand(), "see \u{fffc}ok\n\u{fffc}");
        // Changed past the editor, it is unknown.
        t.text = "x".into();
        assert_eq!(t.by_hand(), "\u{fffc}");
        assert_eq!(Text::default().by_hand(), "");
    }

    #[test]
    fn paste_and_completion() {
        let mut e = Editor::default();
        e.insert("x\r\ny\u{1b}[31m\u{7}");
        assert_eq!(e.buf, "x\ny[31m");
        e.set("/attach 백 뒤");
        e.pos = "/attach 백".len();
        e.replace_word("백엔드");
        assert_eq!((e.buf.as_str(), e.pos), ("/attach 백엔드 뒤", "/attach 백엔드".len()));
    }
}
