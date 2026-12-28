//! What the terminal shows of conversations, kept so that all of it can be
//! laid out again when the width changes (ADR 75). In memory only.
use crate::markdown::Markdown;
use crate::view::{self, dim};
use healix_core::{Lang, text};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Rows that are drawn again at most, and lines that are kept.
pub const ROWS: usize = 5000;
/// Pieces of so many lines are left out as a whole.
const PART: usize = 200;
/// Bytes that are kept.
const BYTES: usize = 2 * 1024 * 1024;

/// A piece of output that knows how it looks at any width.
#[derive(Clone)]
pub enum Source {
    /// The terminal breaks its lines.
    Text(String),
    /// Made for a width from what it holds, about `size` bytes.
    Laid { size: usize, at: Arc<dyn Fn(usize) -> String + Send + Sync> },
}
impl Source {
    /// `f` gets the columns for text, one less than the terminal has.
    pub fn laid(size: usize, f: impl Fn(usize) -> String + Send + Sync + 'static) -> Self {
        // `view::width` is for tables that ask for it themselves.
        Self::Laid { size, at: Arc::new(move |w| view::at_width(w + 1, || f(w))) }
    }
    pub fn at(&self, width: usize) -> String {
        match self {
            Self::Text(t) => t.clone(),
            Self::Laid { at, .. } => at(width),
        }
    }
}
impl From<String> for Source {
    fn from(t: String) -> Self {
        Self::Text(t)
    }
}

enum Piece {
    Shown(Source),
    /// Part of an answer, from one other output to the next. The marks of a
    /// block of code or rows of a table may have begun before it.
    Answer {
        from: Markdown,
        text: String,
        /// What was held back is shown, as nothing follows.
        ends: bool,
    },
}
struct Item {
    piece: Piece,
    lines: usize,
}
impl Item {
    fn bytes(&self) -> usize {
        // Many small pieces cost more than their text.
        64 + match &self.piece {
            Piece::Shown(Source::Text(t)) | Piece::Answer { text: t, .. } => t.len(),
            Piece::Shown(Source::Laid { size, .. }) => *size,
        }
    }
    /// `None` if there is nothing to see of it.
    fn at(&self, width: usize) -> Option<String> {
        match &self.piece {
            Piece::Shown(s) => Some(s.at(width)),
            Piece::Answer { from, text, ends } => {
                let mut m = from.clone();
                m.width = width;
                let mut out: Vec<String> = text.split_terminator('\n').filter_map(|l| m.line(l)).collect();
                out.extend(ends.then(|| m.finish()).flatten());
                (!out.is_empty()).then(|| out.join("\n"))
            }
        }
    }
    /// Leave out the first part of a text that is too long alone.
    fn shorten(&mut self) {
        let behind = |t: &str, at: usize| {
            let at = t.ceil_char_boundary(at);
            t[at..].find('\n').map_or(at, |i| at + i + 1)
        };
        match &mut self.piece {
            Piece::Shown(Source::Laid { .. }) => {}
            Piece::Shown(Source::Text(t)) => drop(t.drain(..behind(t, t.len() / 4))),
            Piece::Answer { from, text, .. } => {
                let first: String = text.drain(..behind(text, text.len() / 4)).collect();
                first.split_terminator('\n').for_each(|l| drop(from.line(l)));
            }
        }
        self.lines = match &self.piece {
            Piece::Shown(Source::Laid { .. }) => self.lines,
            Piece::Shown(Source::Text(t)) => t.matches('\n').count() + 1,
            Piece::Answer { text, .. } => text.matches('\n').count(),
        };
    }
}

/// It belongs to the terminal and not to one conversation: what was shown
/// before a look at something else is still there after it.
#[derive(Default)]
pub struct Transcript {
    items: VecDeque<Item>,
    bytes: usize,
    lines: usize,
    /// The answer at the end may go on.
    open: bool,
    /// Something was left out.
    cut: bool,
    /// The width that the terminal shows it at.
    pub cols: Option<u16>,
    /// Nothing is drawn again, so nothing is kept.
    pub off: bool,
}

impl Transcript {
    /// `shown`: how it looks now.
    pub fn push(&mut self, s: Source, shown: &str) {
        self.open = false;
        self.add(Item { piece: Piece::Shown(s), lines: shown.matches('\n').count() + 1 });
    }
    /// A line of an answer. `before` is what came before it.
    pub fn line(&mut self, before: &Markdown, l: &str) {
        if !self.open {
            self.begin(before);
        }
        if let Some(Item { piece: Piece::Answer { text, .. }, lines }) = self.items.back_mut().filter(|_| self.open) {
            text.push_str(l);
            text.push('\n');
            *lines += 1;
            self.bytes += l.len() + 1;
            self.lines += 1;
            self.limit();
        }
    }
    /// The answer has ended.
    pub fn end(&mut self, before: &Markdown) {
        if !self.open && before.waits() {
            self.begin(before);
        }
        if let Some(Item { piece: Piece::Answer { ends, .. }, .. }) = self.items.back_mut().filter(|_| self.open) {
            *ends = true;
        }
        self.open = false;
    }
    fn begin(&mut self, before: &Markdown) {
        self.add(Item { piece: Piece::Answer { from: before.clone(), text: String::new(), ends: false }, lines: 0 });
        self.open = !self.off;
    }
    /// What follows does not belong to the answer at the end.
    pub fn close(&mut self) {
        self.open = false;
    }
    /// The terminal shows nothing any more.
    pub fn clear(&mut self) {
        *self = Self { cols: self.cols, off: self.off, ..Default::default() };
    }

    fn add(&mut self, i: Item) {
        if self.off {
            return;
        }
        self.bytes += i.bytes();
        self.lines += i.lines;
        self.items.push_back(i);
        self.limit();
    }
    fn limit(&mut self) {
        while self.bytes > BYTES || self.lines > ROWS {
            self.cut = true;
            let Some(mut i) = self.items.pop_front() else { return };
            self.bytes -= i.bytes();
            self.lines -= i.lines;
            // Of a long one the end stays, as far as there is room. The last one
            // stays in any case.
            if !self.items.is_empty() && i.lines <= PART && i.bytes() <= PART * 100 {
                continue;
            }
            let before = i.bytes();
            i.shorten();
            let same = i.bytes() == before;
            self.bytes += i.bytes();
            self.lines += i.lines;
            self.items.push_front(i);
            if same && self.items.len() > 1 {
                // It cannot be shortened.
                let i = self.items.pop_front();
                i.into_iter().for_each(|i| (self.bytes, self.lines) = (self.bytes - i.bytes(), self.lines - i.lines));
            } else if same {
                return;
            }
        }
    }

    /// All of it for a terminal of `cols` columns and text of `width`, or
    /// `None` if nothing was shown.
    pub fn at(&self, width: usize, cols: usize, lang: Lang) -> Option<String> {
        let (mut parts, mut rows, mut cut) = (vec![], 0, self.cut);
        for t in self.items.iter().rev().filter_map(|i| i.at(width)) {
            let mut from = t.len() + 1;
            for l in t.rsplit('\n') {
                let n = text::width(&text::strip_ansi(l)).div_ceil(cols.max(1)).max(1);
                if rows + n > ROWS {
                    cut = true;
                    break;
                }
                rows += n;
                from -= l.len() + 1;
            }
            if from > 0 {
                parts.extend((from <= t.len()).then(|| t[from..].to_string()));
                break;
            }
            parts.push(t);
        }
        if cut {
            parts.push(dim(&lang.t("chat.start_left_out")));
        }
        parts.reverse();
        (!parts.is_empty()).then(|| parts.join("\n"))
    }
}

/// What was printed while no conversation had the terminal.
static SAID: Mutex<Vec<String>> = Mutex::new(vec![]);
/// Take note of what was printed already.
pub fn note(s: String) {
    SAID.lock().unwrap_or_else(|e| e.into_inner()).push(s);
}
/// Print between two visits of a conversation, where it stays.
pub fn say(s: impl Into<String>) {
    let s = s.into();
    println!("{s}");
    note(s);
}
/// The same for an error or a hint.
pub fn warn(s: impl Into<String>) {
    let s = s.into();
    eprintln!("{s}");
    note(s);
}
impl Transcript {
    /// Take over what was printed meanwhile.
    pub fn hear(&mut self) {
        let said = std::mem::take(&mut *SAID.lock().unwrap_or_else(|e| e.into_inner()));
        for s in said {
            self.push(s.clone().into(), &s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &Transcript, width: usize) -> String {
        t.at(width, width + 1, Lang::En).unwrap_or_default()
    }
    fn say(t: &mut Transcript, s: &str) {
        t.push(s.to_string().into(), s);
    }
    /// As the conversation does it.
    fn answer(t: &mut Transcript, m: &mut Markdown, lines: &str) {
        for l in lines.lines() {
            t.line(m, l);
            m.line(l);
        }
    }

    #[test]
    fn an_answer_is_laid_out_as_a_whole_around_other_output() {
        let table = "| a | b |\n|---|---|\n| one | two |";
        let (mut t, mut m) = (Transcript::default(), Markdown::new(80));
        answer(&mut t, &mut m, "```\n# code");
        say(&mut t, "notice");
        answer(&mut t, &mut m, &format!("# still code\n```\n{table}"));
        assert_eq!(text(&t, 80), "# code\nnotice\n# still code", "a table that is not complete is not shown");
        // Something comes between the rows of the table and its end.
        say(&mut t, "");
        t.end(&m);
        m.finish();
        assert_eq!(text(&t, 80), "# code\nnotice\n# still code\n\na   │ b\n────┼────\none │ two");
        assert_eq!(text(&t, 6), "# code\nnotice\n# still code\n\na: one\nb: two", "the same at another width");
        // The next answer has nothing to do with it.
        answer(&mut t, &mut Markdown::new(80), "# head");
        assert!(text(&t, 80).ends_with("two\nhead"));
    }

    #[test]
    fn an_answer_that_was_given_up_does_not_go_on() {
        let (mut t, mut m) = (Transcript::default(), Markdown::new(80));
        answer(&mut t, &mut m, "```\nold");
        t.close();
        answer(&mut t, &mut Markdown::new(80), "# new");
        assert_eq!(text(&t, 80), "old\nnew");
    }

    #[test]
    fn empty_rows_stay_and_nothing_adds_none() {
        let mut t = Transcript::default();
        assert!(t.at(80, 81, Lang::En).is_none());
        say(&mut t, "");
        assert_eq!(t.at(80, 81, Lang::En).as_deref(), Some(""));
        say(&mut t, "a\n");
        answer(&mut t, &mut Markdown::new(80), "```");
        say(&mut t, "b");
        assert_eq!(text(&t, 80), "\na\n\nb");
    }

    #[test]
    fn the_oldest_goes_first_and_it_is_said() {
        let left_out = Lang::En.t("chat.start_left_out");
        let mut t = Transcript::default();
        (0..ROWS + 10).for_each(|n| say(&mut t, &n.to_string()));
        let s = text(&t, 80);
        assert!(s.starts_with(&format!("{left_out}\n10\n11\n")) && s.ends_with(&format!("\n{}", ROWS + 9)));
        // At a smaller width there is room for less, and at the old one it is back.
        let mut t = Transcript::default();
        (0..10).for_each(|n| say(&mut t, &format!("{n}{}", "x".repeat(ROWS))));
        // Each takes 1667 rows of 3 columns, and three of them are too many.
        let s = text(&t, 2);
        assert!(s.starts_with(&left_out) && !s.contains("7x") && s.contains("8x") && s.contains("9x"), "{}", s.len());
        assert!(text(&t, ROWS).starts_with("0x"));
        // By bytes.
        let mut t = Transcript::default();
        (0..5).for_each(|_| say(&mut t, &"x".repeat(BYTES / 2 - 100)));
        assert_eq!((t.items.len(), t.cut), (2, true));
        t.clear();
        assert!(t.at(80, 81, Lang::En).is_none() && t.bytes == 0 && t.lines == 0);
    }

    #[test]
    fn of_a_long_answer_the_end_stays_when_others_follow() {
        let (mut t, mut m) = (Transcript::default(), Markdown::new(80));
        answer(&mut t, &mut m, &(0..ROWS - 100).map(|n| format!("- {n}\n")).collect::<String>());
        t.end(&m);
        (0..150).for_each(|n| say(&mut t, &format!("later {n}")));
        let s = text(&t, 80);
        assert!(s.contains(&format!("{}\nlater 0\n", ROWS - 101)) && s.ends_with("later 149"));
        assert!(s.lines().count() > ROWS / 2 && t.lines <= ROWS && t.bytes <= BYTES);
    }

    #[test]
    fn one_answer_without_end_keeps_its_last_part_and_its_marks() {
        let (mut t, mut m) = (Transcript::default(), Markdown::new(80));
        answer(&mut t, &mut m, "```");
        for n in 0..3 * ROWS {
            answer(&mut t, &mut m, &format!("# {n} 한글"));
            assert!(t.bytes <= BYTES && t.lines <= ROWS);
        }
        let s = text(&t, 80);
        assert!(s.ends_with(&format!("\n# {} 한글", 3 * ROWS - 1)), "it is still code");
        assert!(s.lines().count() > ROWS / 2);
        // A single line that has no end either.
        let mut t = Transcript::default();
        say(&mut t, &"한".repeat(BYTES));
        assert!(t.bytes <= BYTES && t.cut);
        // Of something that cannot be shortened the last rows are drawn.
        let mut t = Transcript::default();
        let rows = |_| (0..2 * ROWS).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        t.push(Source::laid(9, rows), &rows(0));
        assert!(text(&t, 80).lines().count() == ROWS + 1 && text(&t, 80).ends_with(&(2 * ROWS - 1).to_string()));
    }

    #[test]
    fn nothing_is_kept_where_nothing_is_drawn_again() {
        let mut t = Transcript { off: true, ..Default::default() };
        say(&mut t, "a");
        answer(&mut t, &mut Markdown::new(80), "b\n| c");
        t.end(&Markdown::new(80));
        assert!(t.items.is_empty() && t.bytes == 0);
    }

    /// Prints the time, which is for people to judge: machines differ.
    #[test]
    fn the_greatest_transcript_is_laid_out() {
        let (mut t, mut m) = (Transcript::default(), Markdown::new(80));
        let part = "Ein **langer** Absatz mit `code` und 한글 단어, der umbrochen wird, weil er so lang ist. ";
        for n in 0..ROWS / 5 {
            answer(&mut t, &mut m, &format!("{}\n\n| a | b |\n|---|---|\n| {n} | {part} |", part.repeat(4)));
        }
        t.end(&m);
        for w in [40, 100, 200] {
            let at = std::time::Instant::now();
            let n = text(&t, w).lines().count();
            println!("{n} rows of {} bytes at {w}: {:?}", t.bytes, at.elapsed());
            assert!(n <= ROWS + 1);
        }
    }
}
