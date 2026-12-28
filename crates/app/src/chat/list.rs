//! A list that a person chooses from, on the alternate screen. That one has
//! no scrollback, and closing it brings back what was there (ADR 75).
use super::screen::{AltScreen, Live, Over, Screen};
use super::settle::Settle;
use crate::markdown::wrap;
use crate::view::{bold, dim};
use anyhow::Result;
use crossterm::event::Event;
use healix_core::text;
use healix_platform::sys::HoldEnd;
use healix_tui::input::{Input, Keys};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

pub type Paint = fn(&str) -> String;

/// What a list shows. Texts have no colors except `about` and the entries.
pub struct Shown<'a> {
    /// What to know before choosing. It scrolls if there is no room for it.
    pub about: &'a str,
    pub title: &'a str,
    pub count: usize,
    pub at: usize,
    /// The rows of an entry, none wider than so many columns.
    pub entry: &'a dyn Fn(usize, usize) -> Vec<String>,
    /// Stands there if there is no entry.
    pub none: &'a str,
    pub keys: (&'a str, Paint),
    /// The line that is typed: what it is for, its text and the cursor.
    pub input: Option<(&'a str, Paint, &'a str, usize)>,
}

pub struct List {
    screen: Screen,
    settle: Settle,
    /// The terminal shows what was drawn last, as it was drawn.
    drawn: bool,
    /// Entries that can be seen.
    pub page: usize,
    /// First row of `about` that is shown, and how many are. None if all are.
    about: usize,
    part: Option<usize>,
    /// The terminal is too low for `about`, so nothing can be chosen.
    pub hidden: bool,
    /// How far `turn` can go.
    last: usize,
    _alt: AltScreen,
    // After the terminal is as before.
    end: HoldEnd,
}

/// Nobody waits longer without a look whether the program is to end.
const LOOK: Duration = Duration::from_millis(250);

fn size() -> (u16, u16) {
    crossterm::terminal::size().unwrap_or((80, 24))
}

impl List {
    pub fn open() -> Result<Self> {
        let end = HoldEnd::new();
        Ok(Self {
            end,
            screen: Screen::default(),
            settle: Settle::new(size()),
            drawn: false,
            page: 1,
            about: 0,
            part: None,
            // Until it is drawn.
            hidden: true,
            last: 0,
            _alt: AltScreen::enter()?,
        })
    }

    /// Nothing is drawn while the size changes; `read` and `next` tell when to
    /// call this again.
    pub fn draw(&mut self, s: &Shown) -> Result<()> {
        let size = size();
        if !self.settle.is_quiet(size, Instant::now()) {
            self.drawn = false;
            return Ok(());
        }
        // As `Screen` lays it out.
        let (rows, label, input, pos) = self.rows(s, usize::from(size.0.max(10)) - 1, usize::from(size.1.max(3)) - 1);
        let live = Live { partial: &rows.join("\n"), label: &label, input: &input, pos, ..Default::default() };
        let over = if self.drawn { Over::Live } else { Over::Screen };
        self.screen.paint(None, Some(&live), size, over)?;
        self.drawn = true;
        Ok(())
    }

    /// All rows but the last, and that one: label, text and cursor.
    fn rows(&mut self, s: &Shown, width: usize, room: usize) -> (Vec<String>, String, String, usize) {
        let most = (room / 4).max(1);
        let painted = |(t, paint): (&str, Paint), width, most| -> Vec<String> {
            fold(t, width, most).iter().map(|r| paint(r)).collect()
        };
        // The cursor stands behind them if nothing is typed, and has a column.
        let mut foot = match s.input {
            None => painted(s.keys, width - 1, most),
            Some(_) if room > 2 => painted(s.keys, width, most),
            Some(_) => vec![],
        };
        let mut last = (String::new(), 0);
        if let Some((label, paint, input, pos)) = s.input {
            let label = fold(label.trim_end(), width - width / 3, most);
            let used = label.last().map_or(0, |l| text::width(l)) + 1;
            last = around(input, pos, width.saturating_sub(used + 1));
            foot.extend(label.iter().map(|l| paint(&format!("{l} "))));
        }
        let label = foot.pop().unwrap_or_default();
        // What to read comes before the rest: a row of it, its place and an entry.
        let tight = !s.about.is_empty() && room < 9;
        if tight {
            foot.clear();
        }
        let title = if room > 3 && !(tight && room < 6) { painted((s.title, bold), width, most) } else { vec![] };
        let mut rest = room.saturating_sub(title.len() + foot.len() + 1).max(1);

        self.hidden = !s.about.is_empty() && rest < 3;
        if self.hidden {
            self.part = None;
            return (vec![text::fit(&crate::view::t("list.low"), width)], label, last.0, last.1);
        }
        let mut rows = self.about(s, width, &mut rest);
        rows.extend(title);
        if s.count == 0 {
            rows.push(dim(&text::fit(s.none, width)));
        } else {
            // The current one, those before it, and after it what has room.
            let (mut from, mut to) = (s.at, s.at + 1);
            let mut entries = (s.entry)(s.at, width);
            entries.truncate(rest);
            while from > 0 {
                let e = (s.entry)(from - 1, width);
                if entries.len() + e.len() > rest {
                    break;
                }
                entries.splice(0..0, e);
                from -= 1;
            }
            while to < s.count {
                let e = (s.entry)(to, width);
                if entries.len() + e.len() > rest {
                    break;
                }
                entries.extend(e);
                to += 1;
            }
            self.page = to - from;
            rows.extend(entries);
        }
        rows.extend(foot);
        (rows, label, last.0, last.1)
    }

    /// The part of `about` that has room beside the entries.
    fn about(&mut self, s: &Shown, width: usize, rest: &mut usize) -> Vec<String> {
        self.part = None;
        if s.about.is_empty() {
            return vec![];
        }
        let half = (*rest / 2).max(1);
        let mut entries = 0;
        for i in 0..s.count {
            entries += (s.entry)(i, width).len();
            if entries >= half {
                break;
            }
        }
        let room = *rest - entries.clamp(1, half);
        let mut all: Vec<String> = s
            .about
            .replace('\t', "    ")
            .trim_end()
            .lines()
            .flat_map(|l| wrap(l, width, 0).lines().map(String::from).collect::<Vec<_>>())
            .collect();
        if all.len() > room {
            let part = room.saturating_sub(1);
            self.part = Some(part);
            self.last = all.len() - part;
            self.about = self.about.min(self.last);
            let (from, n) = (self.about, all.len().to_string());
            all = all.into_iter().skip(from).take(part).collect();
            if room > 0 {
                let (a, b) = ((from + 1).to_string(), (from + part).to_string());
                all.push(dim(&text::fit(&crate::view::tf("list.part", &[("from", &a), ("to", &b), ("n", &n)]), width)));
            }
        }
        for r in all.iter_mut().filter(|r| r.contains('\u{1b}')) {
            r.push_str("\u{1b}[0m");
        }
        *rest -= all.len();
        all
    }

    /// Page through `about`. False if there is no more of it that way.
    pub fn turn(&mut self, down: bool) -> bool {
        let Some(n) = self.part else { return false };
        let before = self.about;
        self.about = if down { (before + n).min(self.last) } else { before.saturating_sub(n) };
        self.about != before
    }

    /// How long to wait for a key, or `None` if it is time to draw.
    fn wait(&self) -> Result<Option<Duration>> {
        if self.end.asked() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
        }
        let left = self.settle.due().map_or(LOOK, |t| t.saturating_duration_since(Instant::now()));
        Ok(Some(left.min(LOOK)).filter(|t| !t.is_zero()))
    }
    fn seen(&mut self, e: Option<Event>) -> Option<Event> {
        if matches!(e, Some(Event::Resize(..))) {
            self.settle.changed(Instant::now());
        }
        e
    }
    /// The next event, or nothing if it is time to draw.
    pub fn read(&mut self, keys: &Keys) -> Result<Option<Event>> {
        while let Some(t) = self.wait()? {
            if let Some(e) = keys.read_for(Some(t))? {
                return Ok(self.seen(Some(e)));
            }
        }
        Ok(None)
    }
    /// The same for those who let other tasks go on.
    pub async fn next(&mut self, keys: &mut Input) -> Result<Option<Event>> {
        while let Some(t) = self.wait()? {
            if let Ok(e) = tokio::time::timeout(t, keys.next()).await {
                return Ok(self.seen(e.transpose()?));
            }
        }
        Ok(None)
    }
}

/// At most `most` rows, broken between words. The last says if there is more.
fn fold(t: &str, width: usize, most: usize) -> Vec<String> {
    let t = t.replace(['\n', '\r', '\t'], " ");
    let all = wrap(&t, width, 0);
    let mut rows: Vec<String> = all.lines().take(most).map(String::from).collect();
    if let Some(l) = rows.last_mut().filter(|_| all.lines().count() > most) {
        *l = text::fit(&format!("{l} …"), width);
    }
    rows
}

/// What of a line fits into `width` columns, with the cursor in it.
fn around(s: &str, pos: usize, width: usize) -> (String, usize) {
    let s = s.replace(['\n', '\r', '\t'], " ");
    let (mut from, mut used) = (pos, 0);
    for (i, g) in s[..pos].grapheme_indices(true).rev() {
        if used + text::width(g) > width {
            break;
        }
        used += text::width(g);
        from = i;
    }
    let mut to = pos;
    for g in s[pos..].graphemes(true) {
        used += text::width(g);
        if used > width {
            break;
        }
        to += g.len();
    }
    (s[from..to].into(), pos - from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> List {
        List {
            screen: Screen::default(),
            settle: Settle::new((80, 24)),
            drawn: false,
            page: 1,
            about: 0,
            part: None,
            hidden: false,
            last: 0,
            _alt: AltScreen::none(),
            end: HoldEnd::default(),
        }
    }
    fn plain(s: &str) -> String {
        s.into()
    }

    #[test]
    fn the_current_entry_is_seen_at_any_size() {
        let entry = |i: usize, w: usize| -> Vec<String> {
            (0..1 + i % 3).map(|n| text::fit(&format!("<{i}> 한글 {n} {}", "길게".repeat(30)), w)).collect()
        };
        let about = "먼저 읽을 글 with words\n".repeat(9);
        let long = "한글 filter ".repeat(20);
        for (about, input) in
            [("", None), ("", Some(long.as_str())), (about.as_str(), None), (about.as_str(), Some(long.as_str()))]
        {
            for (width, room) in [(9, 2), (19, 3), (29, 6), (30, 6), (79, 4), (99, 29), (40, 9)] {
                for at in 0..20 {
                    let s = Shown {
                        about,
                        title: "어느 것을 고를까요? A title of some length",
                        count: 20,
                        at,
                        entry: &entry,
                        none: "-",
                        keys: ("Enter chooses · Esc leaves · type to filter", plain),
                        input: input.map(|i| ("/ ", plain as Paint, i, i.len())),
                    };
                    let mut l = list();
                    let (rows, label, input, pos) = l.rows(&s, width, room);
                    assert_eq!(l.hidden, !about.is_empty() && room < 4);
                    let last = text::width(&format!("{label}{input}"));
                    assert!(rows.len() < room && last < width.max(12) && pos == input.len(), "{width}x{room} {rows:?}");
                    let seen = rows.iter().any(|r| r.contains(&format!("<{at}>")));
                    assert!(l.hidden || seen, "{at} at {width}x{room}: {rows:?}");
                    assert!(rows.iter().all(|r| text::width(&text::strip_ansi(r)) <= width), "{rows:?}");
                }
            }
        }
    }

    #[test]
    fn a_text_without_room_is_paged_to_its_end() {
        let about = (0..30).map(|n| format!("line {n}.\n")).collect::<String>();
        let entry = |i: usize, _: usize| vec![format!("<{i}>")];
        let s = Shown {
            about: &about,
            title: "Sure?",
            count: 2,
            at: 0,
            entry: &entry,
            none: "-",
            keys: ("keys", plain),
            input: None,
        };
        let mut l = list();
        assert!(l.rows(&s, 40, 40).0.contains(&"line 29.".to_string()) && !l.turn(true), "there is room for all");
        let mut seen = vec![];
        loop {
            seen.extend(l.rows(&s, 40, 6).0);
            if !l.turn(true) {
                break;
            }
        }
        assert!((0..30).all(|n| seen.contains(&format!("line {n}."))), "{seen:?}");
        while l.turn(false) {}
        assert_eq!(l.rows(&s, 40, 6).0[0], "line 0.");
    }

    #[test]
    fn a_text_is_read_or_nothing_is_chosen() {
        let about = "one\n\ttwo\nthree\nfour\nfive\nsix";
        let entry = |i: usize, _: usize| vec![format!("<{i}>")];
        for input in [None, Some(("/", plain as Paint, "", 0))] {
            for room in 2..12 {
                let mut l = list();
                let s = Shown {
                    about,
                    title: "Sure?",
                    count: 2,
                    at: 1,
                    entry: &entry,
                    none: "-",
                    keys: ("k", plain),
                    input,
                };
                let mut seen = l.rows(&s, 40, room).0;
                assert_eq!(l.hidden, room < 4, "{room}: {seen:?}");
                assert!(seen.len() < room && (l.hidden || seen.contains(&"<1>".to_string())), "{room}: {seen:?}");
                while l.turn(true) {
                    seen.extend(l.rows(&s, 40, room).0);
                }
                let all = ["one", "    two", "three", "four", "five", "six"];
                assert!(l.hidden || all.iter().all(|t| seen.iter().any(|r| r == t)), "{room}: {seen:?}");
            }
        }
    }

    #[test]
    fn a_long_line_shows_the_part_with_the_cursor() {
        assert_eq!(around("abc", 1, 10), ("abc".into(), 1));
        assert_eq!(around("가나다라", 12, 5), ("다라".into(), 6));
        assert_eq!(around("abcdef", 2, 3), ("abc".into(), 2));
        assert_eq!(around("abcdef", 0, 3), ("abc".into(), 0));
        assert_eq!(around("a\tb\n", 4, 9), ("a b ".into(), 4));
    }
}
