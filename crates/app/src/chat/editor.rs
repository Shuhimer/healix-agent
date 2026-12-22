//! Multi-line input with history and completion. Knows nothing about the
//! terminal, so every behaviour can be tested.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use healix_core::text;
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

#[derive(Default)]
pub struct Editor {
    pub buf: String,
    pub pos: usize,
    history: Vec<String>,
    /// Index in history while browsing, and what was typed before.
    browse: Option<(usize, String)>,
}

impl Editor {
    pub fn with_history(history: Vec<String>) -> Self {
        Self { history, ..Default::default() }
    }
    pub fn set(&mut self, s: &str) {
        self.buf = s.into();
        self.pos = s.len();
        self.browse = None;
    }
    pub fn take(&mut self) -> String {
        self.pos = 0;
        self.browse = None;
        std::mem::take(&mut self.buf)
    }
    pub fn insert(&mut self, s: &str) {
        let s: String = s
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        self.buf.insert_str(self.pos, &s);
        self.pos += s.len();
    }
    pub fn remember(&mut self, s: &str) {
        if self.history.last().is_none_or(|l| l != s) {
            self.history.push(s.into());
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
    fn cut(&mut self, from: usize, to: usize) {
        self.buf.replace_range(from..to, "");
        self.pos = from;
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
        let draft = self.browse.take().map_or_else(|| self.buf.clone(), |b| b.1);
        self.buf = self.history.get(n).cloned().unwrap_or_else(|| draft.clone());
        self.pos = self.buf.len();
        self.browse = (n < self.history.len()).then_some((n, draft));
    }

    pub fn key(&mut self, k: KeyEvent) -> Action {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        // Windows reports AltGr as Ctrl+Alt.
        let typed = !ctrl && !alt || ctrl && alt;
        match k.code {
            KeyCode::Enter if alt || shift => self.insert("\n"),
            KeyCode::Enter => {
                if self.buf[..self.pos].ends_with('\\') {
                    self.pos -= 1;
                    self.buf.remove(self.pos);
                    self.insert("\n");
                } else if !self.buf.trim().is_empty() {
                    let s = self.take();
                    self.remember(&s);
                    return Action::Submit(s);
                }
            }
            KeyCode::Char('j') if ctrl => self.insert("\n"),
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
                self.insert(c.encode_utf8(&mut [0; 4]));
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
    /// Extend the current word as far as the candidates agree. Returns whether
    /// anything was added.
    pub fn complete(&mut self, candidates: &[String]) -> bool {
        let word = self.word().to_string();
        let Some(first) = candidates.first() else { return false };
        let mut common = first.clone();
        for c in candidates {
            while !c.starts_with(&common) {
                common.pop();
            }
        }
        if candidates.len() == 1 && !common.ends_with(['/', '\\']) {
            common.push(' ');
        }
        if common.len() <= word.len() {
            return false;
        }
        let from = self.pos - word.len();
        self.buf.replace_range(from..self.pos, &common);
        self.pos = from + common.len();
        true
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
    fn paste_and_completion() {
        let mut e = Editor::default();
        e.insert("x\r\ny\u{1b}[31m\u{7}");
        assert_eq!(e.buf, "x\ny[31m");
        e.set("/se");
        assert!(e.complete(&["/session".into(), "/sessions".into()]));
        assert_eq!(e.buf, "/session");
        assert!(!e.complete(&["/session".into(), "/sessions".into()]));
        e.set("/attach 백");
        assert!(e.complete(&["백엔드".into()]));
        assert_eq!(e.buf, "/attach 백엔드 ");
    }
}
