//! Scrollback output above a live area with status and input. The rest of
//! the terminal is left alone, so its own scrolling and copying keep working.
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};
use crossterm::{cursor, queue, terminal};
use healix_core::text;
use std::io::{Result, Write, stdout};
use unicode_segmentation::UnicodeSegmentation;

/// Raw mode for the life of the value, restored even after a panic.
pub struct RawMode;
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
        Ok(Self)
    }
}
fn restore() {
    let _ = terminal::disable_raw_mode();
    let _ = queue!(stdout(), DisableBracketedPaste, cursor::Show);
    let _ = stdout().flush();
}
impl Drop for RawMode {
    fn drop(&mut self) {
        restore();
    }
}

#[derive(Default)]
pub struct Screen {
    /// Rows from the top of the live area to the cursor.
    above: u16,
}

pub struct Live<'a> {
    /// Incomplete last line of streaming text.
    pub partial: &'a str,
    pub status: &'a str,
    pub label: &'a str,
    pub input: &'a str,
    pub pos: usize,
    /// Lines under the input, such as a list to choose from.
    pub below: &'a str,
}

/// Split into rows of at most `width` columns. Color sequences take no space.
fn wrap(s: &str, width: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    let mut w = 0;
    let mut esc = false;
    for g in s.graphemes(true) {
        if g == "\n" {
            rows.push(String::new());
            w = 0;
            continue;
        }
        let gw = if g == "\u{1b}" || esc {
            esc = !(esc && g.ends_with(|c: char| c.is_ascii_alphabetic()));
            0
        } else if g == "\t" {
            4
        } else {
            text::width(g)
        };
        if w + gw > width {
            rows.push(String::new());
            w = 0;
        }
        if let Some(r) = rows.last_mut() {
            r.push_str(if g == "\t" { "    " } else { g });
        }
        w += gw;
    }
    rows
}

/// Rows of the live area and the cursor position in them.
fn layout(l: &Live, width: usize, height: usize) -> (Vec<String>, u16, u16) {
    let mut rows = vec![];
    if !l.partial.is_empty() {
        rows.extend(wrap(l.partial, width));
    }
    if !l.status.is_empty() {
        rows.push(text_row(l.status, width));
    }
    let indent = " ".repeat(text::width(&text::strip_ansi(l.label)));
    let shown = |s: &str| format!("{}{}", l.label, s.replace('\n', &format!("\n{indent}")));
    let before = wrap(&shown(&l.input[..l.pos]), width);
    let mut cur = rows.len() + before.len() - 1;
    let mut col = text::width(&text::strip_ansi(before.last().map_or("", |s| s)));
    if col >= width {
        cur += 1;
        col = 0;
    }
    rows.extend(wrap(&shown(l.input), width));
    if cur >= rows.len() {
        rows.push(String::new());
    }
    if !l.below.is_empty() {
        rows.extend(l.below.lines().map(|s| text_row(s, width)));
    }
    // A long input scrolls within the live area, keeping the cursor visible.
    let max = height.saturating_sub(1).max(1);
    if rows.len() > max {
        let from = cur.saturating_sub(max - 1).max((rows.len() - max).min(cur));
        rows = rows.into_iter().skip(from).take(max).collect();
        cur -= from;
    }
    (rows, cur as u16, col as u16)
}
fn text_row(s: &str, width: usize) -> String {
    let plain = text::strip_ansi(s);
    if text::width(&plain) > width { text::fit(&plain, width) } else { s.into() }
}

impl Screen {
    fn erase(&mut self, out: &mut impl Write) -> Result<()> {
        if self.above > 0 {
            queue!(out, cursor::MoveUp(self.above))?;
        }
        queue!(out, cursor::MoveToColumn(0), Clear(ClearType::FromCursorDown))?;
        self.above = 0;
        Ok(())
    }

    /// Put finished text into the scrollback and draw the live area below it.
    pub fn draw(&mut self, finished: &str, live: Option<&Live>) -> Result<()> {
        let mut out = std::io::BufWriter::new(stdout().lock());
        queue!(out, BeginSynchronizedUpdate, cursor::Hide)?;
        self.erase(&mut out)?;
        if !finished.is_empty() {
            write!(out, "{}\r\n", finished.replace('\n', "\r\n"))?;
        }
        if let Some(l) = live {
            let (w, h) = terminal::size().unwrap_or((80, 24));
            let (rows, cur, col) = layout(l, usize::from(w.max(10)) - 1, usize::from(h.max(3)));
            write!(out, "{}", rows.join("\r\n"))?;
            let below = rows.len() as u16 - 1 - cur;
            if below > 0 {
                queue!(out, cursor::MoveUp(below))?;
            }
            queue!(out, cursor::MoveToColumn(col))?;
            self.above = cur;
        }
        queue!(out, cursor::Show, EndSynchronizedUpdate)?;
        out.flush()
    }
    pub fn clear(&mut self) -> Result<()> {
        self.above = 0;
        queue!(stdout(), Clear(ClearType::All), cursor::MoveTo(0, 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_places_the_cursor_in_wide_text() {
        let l = Live {
            partial: "", status: "st", label: "› ", input: "한글\n둘", pos: "한글\n둘".len(), below: ""
        };
        assert_eq!(layout(&l, 20, 10), (vec!["st".into(), "› 한글".into(), "  둘".into()], 2, 4));
        let l = Live { input: "가나다라", pos: 12, ..l };
        // Two columns per character: 3 fit beside the label in 9 columns.
        let (rows, cur, col) = layout(&l, 9, 10);
        assert_eq!((rows.len(), cur, col), (3, 2, 2));
        let long = "x\n".repeat(50);
        let (rows, cur, _) = layout(&Live { input: &long, pos: 0, ..l }, 20, 5);
        assert!(rows.len() == 4 && cur < 4);
        assert_eq!(wrap("\u{1b}[31mab\u{1b}[0mc", 3).len(), 1);
        let _ = layout(&Live { partial: "", status: "", label: "", input: "", pos: 0, below: "" }, 1, 1);
        let (rows, cur, _) = layout(&Live { input: "/", pos: 1, below: "a\nb", ..l }, 20, 10);
        assert_eq!((rows.len(), cur), (4, 1), "the cursor stays in the input");
    }
}
