//! Scrollback output above a live area with status and input. The rest of
//! the terminal is left alone, so its own scrolling and copying keep working.
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{cursor, queue, terminal};
use healix_core::text;
use healix_tui::editor::columns;
use std::io::{Result, Write, stdout};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use unicode_segmentation::UnicodeSegmentation;

/// Raw mode while there is such a value, restored even after a panic.
pub struct RawMode;
static HELD: AtomicUsize = AtomicUsize::new(0);
impl RawMode {
    pub fn enter() -> Result<Self> {
        static HOOK: std::sync::Once = std::sync::Once::new();
        HOOK.call_once(|| {
            let old = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |i| {
                restore();
                old(i);
            }));
        });
        terminal::enable_raw_mode()?;
        queue!(stdout(), EnableBracketedPaste)?;
        stdout().flush()?;
        HELD.fetch_add(1, SeqCst);
        Ok(Self)
    }
}
fn restore() {
    leave_alternate();
    let _ = terminal::disable_raw_mode();
    let _ = queue!(stdout(), DisableBracketedPaste, cursor::Show);
    let _ = stdout().flush();
}
impl Drop for RawMode {
    fn drop(&mut self) {
        if HELD.fetch_sub(1, SeqCst) == 1 {
            restore();
        }
    }
}

/// The alternate screen in raw mode while there is such a value, left even
/// after a panic.
pub struct AltScreen {
    _raw: Option<RawMode>,
}
static ALTERNATE: AtomicBool = AtomicBool::new(false);
impl AltScreen {
    pub fn enter() -> Result<Self> {
        let me = Self { _raw: Some(RawMode::enter()?) };
        ALTERNATE.store(true, SeqCst);
        queue!(stdout(), EnterAlternateScreen)?;
        stdout().flush()?;
        Ok(me)
    }
    #[cfg(test)]
    pub fn none() -> Self {
        Self { _raw: None }
    }
}
impl Drop for AltScreen {
    fn drop(&mut self) {
        leave_alternate();
    }
}
/// Only if it is there: leaving it moves the cursor.
fn leave_alternate() {
    if ALTERNATE.swap(false, SeqCst) {
        let _ = queue!(stdout(), LeaveAlternateScreen);
        let _ = stdout().flush();
    }
}

/// What becomes of the rows that the terminal shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Over {
    /// Only the live area is replaced.
    Live,
    /// Everything that can be seen goes, the scrollback stays.
    Screen,
    /// The scrollback goes as well.
    All,
}

#[derive(Default)]
pub struct Screen {
    /// Columns of the rows from the top of the live area to the cursor, whose
    /// own row is the last one.
    above: Vec<usize>,
    /// Width of the terminal when they were drawn.
    width: usize,
    height: u16,
    last: Vec<String>,
}

/// Reserve the last cell to prevent the terminal wrapping the cursor.
pub(super) fn columns_for(cols: u16) -> usize {
    usize::from(cols.saturating_sub(1).max(1))
}

#[derive(Default)]
pub struct Live<'a> {
    /// Incomplete last line of streaming text.
    pub partial: &'a str,
    /// Rows about the steps of the work, at most as many as it is told. They
    /// get only the room that everything else leaves.
    pub steps: Option<&'a (dyn Fn(usize) -> Vec<String> + Sync)>,
    pub status: &'a str,
    pub label: &'a str,
    pub input: &'a str,
    pub pos: usize,
    /// Shown while nothing was entered.
    pub placeholder: &'a str,
    /// Lines around the input set it apart.
    pub framed: bool,
    /// Lines under the input, such as a list to choose from.
    pub below: &'a str,
    /// The last of them stays when there is no room for all.
    pub keep_last: bool,
}

/// Split into rows of at most `width` columns. Color sequences take no space.
pub fn wrap(s: &str, width: usize) -> Vec<String> {
    let mut rows = vec![];
    let (mut row, mut style) = (String::new(), String::new());
    let mut w = 0;
    let end = |row: &mut String, style: &str| {
        if !style.is_empty() {
            row.push_str("\x1b[0m");
        }
        std::mem::take(row)
    };
    for (n, part) in s.split('\x1b').enumerate() {
        // External text is cleaned before painting. Only replay the limited
        // set of attributes used by view::paint on continuation rows.
        let cleaned;
        let content = if n == 0 {
            part
        } else if let Some((code, rest)) = part.strip_prefix('[').and_then(|s| s.split_once('m'))
            && ["", "0", "1", "2", "3", "31", "32", "33", "34", "35", "36", "37", "91", "92", "93", "95", "96"]
                .contains(&code)
        {
            let attr = &part[..part.len() - rest.len()];
            if matches!(code, "" | "0") {
                style.clear();
            } else if !style.contains(attr) {
                style.push('\x1b');
                style.push_str(attr);
            }
            row.push('\x1b');
            row.push_str(attr);
            rest
        } else {
            cleaned = text::strip_ansi(&format!("\x1b{part}"));
            &cleaned
        };
        for g in content.graphemes(true) {
            let g = if g == "\t" { "    " } else { g };
            let gw = columns(g);
            let newline = matches!(g, "\n" | "\r\n");
            if newline || w > 0 && w + gw > width {
                rows.push(end(&mut row, &style));
                row.push_str(&style);
                w = 0;
            }
            if !newline && !g.starts_with(char::is_control) {
                row.push_str(g);
                w += gw;
            }
        }
    }
    rows.push(end(&mut row, &style));
    rows
}

/// Rows of the live area and the cursor position in them.
fn layout(l: &Live, width: usize, height: usize) -> (Vec<String>, u16, u16) {
    let mut rows = vec![];
    if !l.partial.is_empty() {
        rows.extend(wrap(l.partial, width));
    }
    let framed = l.framed && height >= 12;
    if framed {
        rows.push(String::new());
    }
    let steps_at = rows.len();
    if !l.status.is_empty() {
        rows.push(text_row(l.status, width));
    }
    let rule = crate::view::dim(&crate::view::symbol("─", "-").repeat(width));
    if framed {
        rows.push(rule.clone());
    }
    let indent = " ".repeat(text::width(&text::strip_ansi(l.label)));
    let shown = |s: &str| format!("{}{}", l.label, s.replace('\n', &format!("\n{indent}")));
    let before = wrap(&shown(&l.input[..l.pos]), width);
    let mut cur = rows.len() + before.len() - 1;
    let mut col = text::width(&text::strip_ansi(before.last().map_or("", |s| s)));
    // A wide character that does not fit any more is in the next row, and so is
    // the cursor before it.
    let next = l.input[l.pos..].graphemes(true).next().filter(|g| *g != "\n").map_or(0, columns);
    if col >= width || col + next > width && col > 0 {
        cur += 1;
        col = 0;
    }
    if l.input.is_empty() && !l.placeholder.is_empty() {
        rows.push(text_row(&format!("{}{}", l.label, crate::view::dim(l.placeholder)), width));
    } else {
        rows.extend(wrap(&shown(l.input), width));
    }
    if cur >= rows.len() {
        rows.push(String::new());
    }
    if framed {
        rows.push(rule);
    }
    if !l.below.is_empty() {
        rows.extend(l.below.lines().map(|s| text_row(s, width)));
    }
    // A long input scrolls within the live area, keeping the cursor visible.
    let mut max = height.saturating_sub(1).max(1);
    if let Some(steps) = l.steps
        && height >= 8
    {
        let room = max.saturating_sub(rows.len()).min(height / 3);
        let steps: Vec<String> = steps(room).iter().take(room).map(|s| text_row(s, width)).collect();
        cur += steps.len();
        rows.splice(steps_at..steps_at, steps);
    }
    if rows.len() > max {
        let last = if l.keep_last && !l.below.is_empty() && max > 2 { rows.pop() } else { None };
        max -= usize::from(last.is_some());
        let from = cur.saturating_sub(max - 1).max((rows.len() - max).min(cur));
        rows = rows.into_iter().skip(from).take(max).collect();
        rows.extend(last);
        cur -= from;
    }
    (rows, cur as u16, col as u16)
}
fn text_row(s: &str, width: usize) -> String {
    if text::width(&text::strip_ansi(s)) <= width {
        return s.into();
    }
    let first = wrap(s, width.saturating_sub(1)).swap_remove(0);
    format!("{first}…{}", if first.contains('\u{1b}') { "\u{1b}[0m" } else { "" })
}

fn move_row(out: &mut impl Write, from: u16, to: u16) -> Result<()> {
    if to > from {
        queue!(out, cursor::MoveDown(to - from))?;
    } else if to < from {
        queue!(out, cursor::MoveUp(from - to))?;
    }
    Ok(())
}

impl Screen {
    fn erase(&mut self, out: &mut impl Write, cols: u16) -> Result<()> {
        // A terminal that became narrower has broken long rows into several.
        // How is a guess. Only a line that is asked for beside the
        // conversation, and one that `healix.ui.on_resize` keeps, still have to
        // rely on it.
        let now = usize::from(cols).max(1);
        let narrow = now < self.width;
        let last = self.above.len().saturating_sub(1);
        let rows = |(n, w): (usize, &usize)| {
            let more = if narrow { w.saturating_sub(1) / now } else { 0 };
            more + usize::from(n < last)
        };
        let up: usize = self.above.iter().enumerate().map(rows).sum();
        if up > 0 {
            queue!(out, cursor::MoveUp(up.min(usize::from(u16::MAX)) as u16))?;
        }
        queue!(out, cursor::MoveToColumn(0), Clear(ClearType::FromCursorDown))?;
        self.above.clear();
        Ok(())
    }

    /// Put finished text into the scrollback and draw the live area below it.
    pub fn draw(&mut self, finished: &str, live: Option<&Live>) -> Result<()> {
        let size = terminal::size().unwrap_or((80, 24));
        self.paint((!finished.is_empty()).then_some(finished), live, size, Over::Live)
    }
    /// The same for a terminal of that size, over what it shows. Even an empty
    /// text is a row.
    pub fn paint(&mut self, finished: Option<&str>, live: Option<&Live>, (w, h): (u16, u16), over: Over) -> Result<()> {
        let next = live.map(|l| layout(l, columns_for(w), usize::from(h.max(3))));
        // An unchanged footprint has a known position relative to the
        // cursor. Scrollback, resizes and Ctrl+L always take the full path.
        let incremental = over == Over::Live
            && finished.is_none()
            && self.width == usize::from(w)
            && self.height == h
            && next.as_ref().is_some_and(|(rows, _, _)| rows.len() == self.last.len());
        let mut out = std::io::BufWriter::new(stdout().lock());
        if incremental
            && let Some((rows, row, col)) = &next
            && *rows == self.last
            && self.above.len() == usize::from(*row) + 1
            && self.above.last() == Some(&usize::from(*col))
        {
            return Ok(());
        }
        queue!(out, BeginSynchronizedUpdate, cursor::Hide)?;
        if !incremental {
            if over == Over::Live {
                self.erase(&mut out, w)?;
            } else {
                queue!(out, Clear(ClearType::All))?;
                if over == Over::All {
                    queue!(out, Clear(ClearType::Purge))?;
                }
                queue!(out, cursor::MoveTo(0, 0))?;
                self.above.clear();
            }
            if let Some(t) = finished {
                write!(out, "{}\r\n", t.replace('\n', "\r\n"))?;
            }
        }
        if let Some((rows, cur, col)) = next {
            let mut at = self.above.len().saturating_sub(1) as u16;
            if incremental {
                for (n, (old, new)) in self.last.iter().zip(&rows).enumerate() {
                    if old != new {
                        move_row(&mut out, at, n as u16)?;
                        at = n as u16;
                        queue!(out, cursor::MoveToColumn(0), Clear(ClearType::CurrentLine))?;
                        write!(out, "{new}")?;
                    }
                }
            } else {
                write!(out, "{}", rows.join("\r\n"))?;
                at = rows.len() as u16 - 1;
            }
            move_row(&mut out, at, cur)?;
            queue!(out, cursor::MoveToColumn(col))?;
            self.above = rows[..usize::from(cur)].iter().map(|r| text::width(&text::strip_ansi(r))).collect();
            self.above.push(usize::from(col));
            self.width = usize::from(w);
            self.height = h;
            self.last = rows;
        } else {
            self.last.clear();
        }
        queue!(out, cursor::Show, EndSynchronizedUpdate)?;
        out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_styles_are_independent_rows() {
        assert_eq!(wrap("a\x1b[2Jb\x1b]0;title\x07c", 40), ["abc"]);
        for width in [40, 80, 40] {
            for (code, tag) in [("3", "italic "), ("31", "error "), ("32", "+ ")] {
                let raw = format!("{tag}{}", "한e\u{301}👩‍💻".repeat(60));
                let start = format!("\x1b[{code}m");
                let lines = wrap(&format!("{start}{raw}\x1b[0m\nplain"), width);
                let (plain, styled) = lines.split_last().unwrap();
                assert_eq!(plain, "plain");
                assert_eq!(text::strip_ansi(&styled.concat()), raw);
                assert!(styled.iter().all(|l| l.starts_with(&start)
                    && l.ends_with("\x1b[0m")
                    && text::width(&text::strip_ansi(l)) <= width));
                assert_eq!(wrap(&raw, width).concat(), raw);
            }
        }
    }

    #[test]
    fn layout_places_the_cursor_in_wide_text() {
        let l =
            Live { status: "st", label: "› ", input: "한글\n둘", pos: "한글\n둘".len(), ..Default::default() };
        assert_eq!(layout(&l, 20, 10), (vec!["st".into(), "› 한글".into(), "  둘".into()], 2, 4));
        let l = Live { input: "가나다라", pos: 12, ..l };
        // Two columns per character: 3 fit beside the label in 9 columns.
        let (rows, cur, col) = layout(&l, 9, 10);
        assert_eq!((rows.len(), cur, col), (3, 2, 2));
        // The third does not fit, so the cursor before it is where it stands.
        assert_eq!(layout(&Live { pos: 9, ..l }, 9, 10).1, 2);
        let long = "x\n".repeat(50);
        let (rows, cur, _) = layout(&Live { input: &long, pos: 0, ..l }, 20, 5);
        assert!(rows.len() == 4 && cur < 4);
        assert_eq!(wrap("\u{1b}[31mab\u{1b}[0mc", 3).len(), 1);
        let _ = layout(&Live::default(), 1, 1);
        let (rows, cur, _) = layout(&Live { input: "/", pos: 1, below: "a\nb", ..l }, 20, 10);
        assert_eq!((rows.len(), cur), (4, 1), "the cursor stays in the input");
        let l = Live { input: "", pos: 0, placeholder: "ask", framed: true, below: "keys", ..l };
        let (rows, cur, col) = layout(&l, 6, 20);
        assert_eq!((&rows[1..], cur, col), (&["st", "──────", "› ask", "──────", "keys"].map(String::from)[..], 3, 2));
        assert_eq!(layout(&l, 6, 8).0.len(), 3, "a small terminal has no room for lines");
    }

    #[test]
    fn steps_take_only_the_room_that_is_left() {
        let steps = |room: usize| (0..room.min(7)).map(|i| format!("한글 단계 {i} of the work")).collect();
        let l = Live {
            partial: "text",
            steps: Some(&steps),
            status: "st",
            label: "› ",
            input: "ab",
            pos: 2,
            framed: true,
            below: "own\nmode",
            keep_last: true,
            ..Default::default()
        };
        let (rows, cur, col) = layout(&l, 20, 40);
        assert_eq!(rows.len(), 15);
        assert_eq!(
            (&rows[..2], rows[9].as_str(), rows[11].as_str()),
            (&["text".into(), String::new()][..], "st", "› ab")
        );
        assert_eq!((cur, col), (11, 4), "the cursor stays in the input");
        assert!(rows.iter().all(|r| text::width(&text::strip_ansi(r)) <= 20), "{rows:?}");
        for (height, input) in
            [(24, "ab"), (14, "ab"), (12, "ab"), (9, "ab"), (6, "ab"), (4, "ab"), (14, "a\nb\nc\nd\ne\nf\ng\nh")]
        {
            let l = Live { input, pos: input.len(), ..l };
            let (with, cur, _) = layout(&l, 20, height);
            let (without, at, _) = layout(&Live { steps: None, ..l }, 20, height);
            assert!(with.len() < height, "{height}: {with:?}");
            assert_eq!(with.last().unwrap(), "mode");
            assert_eq!(with[usize::from(cur)], without[usize::from(at)], "{height}");
            // Nothing else gives way to them.
            assert!(without.iter().all(|r| with.contains(r)), "{height}: {with:?}");
        }
    }

    #[test]
    fn colors_do_not_hide_how_long_a_row_is() {
        for s in ["\u{1b}[31m", "\u{1b}[31m\u{301}"] {
            let r = text_row(&format!("{s}{}", "x".repeat(300)), 40);
            assert!(text::width(&text::strip_ansi(&r)) <= 41, "{r:?}");
            assert!(r.ends_with("…\u{1b}[0m"), "{r:?}");
        }
    }
}
