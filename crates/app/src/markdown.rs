//! Simple Markdown for terminals. Keeps the text readable when copied.
use crate::view::{bold, cyan, dim, green, red};
use healix_core::text;
use unicode_segmentation::UnicodeSegmentation;

/// A whole text. With `width` 0 lines are left as long as they are.
pub fn markdown(t: &str, width: usize) -> String {
    let mut m = Markdown::new(width);
    let mut out: Vec<String> = t.lines().filter_map(|l| m.line(l)).collect();
    out.extend(m.finish());
    out.join("\n")
}

/// Takes lines as they arrive.
#[derive(Default, Clone)]
pub struct Markdown {
    pub width: usize,
    /// The marks that opened a block of code, and whether it is a diff.
    code: Option<(String, bool)>,
    /// Rows of a table whose end is not yet known.
    table: Vec<String>,
}

impl Markdown {
    pub fn new(width: usize) -> Self {
        Self { width, ..Default::default() }
    }
    /// `None` if there is nothing to show yet.
    pub fn line(&mut self, l: &str) -> Option<String> {
        let trimmed = l.trim_start();
        if self.code.is_none() && trimmed.starts_with('|') {
            self.table.push(trimmed.trim_end().into());
            return None;
        }
        let before = self.finish();
        let this = self.plain(l);
        match (before, this) {
            (Some(b), Some(t)) => Some(format!("{b}\n{t}")),
            (b, t) => b.or(t),
        }
    }
    /// What was held back.
    pub fn finish(&mut self) -> Option<String> {
        let rows = std::mem::take(&mut self.table);
        (!rows.is_empty()).then(|| table(&rows, self.width))
    }
    /// How a line that is still being written looks so far.
    pub fn unfinished(&self, l: &str) -> String {
        if self.code.is_none() && l.trim_start().starts_with(['|', '`']) {
            return l.into();
        }
        let mut m = Self { table: vec![], ..self.clone() };
        m.line(l).unwrap_or_default()
    }

    fn plain(&mut self, l: &str) -> Option<String> {
        let trimmed = l.trim_start();
        let marks: String = trimmed.chars().take_while(|c| *c == '`').collect();
        match &self.code {
            Some((open, _)) if marks.len() >= open.len() && trimmed.trim_end() == marks => {
                self.code = None;
                return None;
            }
            Some((_, diff)) => {
                return Some(match l.as_bytes().first() {
                    Some(b'+') if *diff => green(l),
                    Some(b'-') if *diff => red(l),
                    _ => cyan(l),
                });
            }
            None if marks.len() >= 3 && !trimmed[marks.len()..].contains('`') => {
                let diff = matches!(trimmed[marks.len()..].trim(), "diff" | "patch");
                self.code = Some((marks, diff));
                return None;
            }
            None => {}
        }
        let level = trimmed.len() - trimmed.trim_start_matches('#').len();
        if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
            return Some(wrap(&bold(trimmed[level..].trim_start()), self.width, 0));
        }
        if trimmed.len() >= 3 && ["---", "***", "___"].contains(&trimmed.trim_end()) {
            return Some(dim(&"─".repeat(if self.width == 0 { 40 } else { self.width.min(40) })));
        }
        if let Some(q) = trimmed.strip_prefix('>') {
            return Some(wrap(&format!("{} {}", dim("▎"), inline(q.trim_start())), self.width, 2));
        }
        let indent = &l[..l.len() - trimmed.len()];
        let bullet = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* "));
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        let numbered = (1..=3).contains(&digits) && trimmed[digits..].starts_with(". ");
        let (body, hang) = match bullet {
            Some(rest) => (format!("• {rest}"), 2),
            None => (trimmed.into(), if numbered { digits + 2 } else { 0 }),
        };
        Some(wrap(&format!("{indent}{}", inline(&body)), self.width, text::width(indent) + hang))
    }
}

/// Rows as columns if they fit, else one line for each cell. Nothing is cut.
fn table(rows: &[String], width: usize) -> String {
    let cells = |r: &str| -> Vec<String> {
        let r = r.strip_prefix('|').unwrap_or(r);
        let r = r.strip_suffix('|').unwrap_or(r).replace("\\|", "\u{1}");
        r.split('|').map(|c| c.trim().replace('\u{1}', "|")).collect()
    };
    let rule = |r: &str| r.contains('-') && r.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
    if rows.len() < 2 || !rule(&rows[1]) {
        return rows.iter().map(|r| wrap(&inline(r), width, 0)).collect::<Vec<_>>().join("\n");
    }
    let head = cells(&rows[0]);
    let body: Vec<Vec<String>> = rows[2..].iter().map(|r| cells(r)).collect();
    let n = body.iter().map(Vec::len).max().unwrap_or(0).max(head.len());
    let get = |r: &[String], i: usize| r.get(i).map_or(String::new(), |c| inline(c));
    let size = |s: &str| text::width(&text::strip_ansi(s));
    let wide: Vec<usize> =
        (0..n).map(|i| body.iter().chain([&head]).map(|r| size(&get(r, i))).max().unwrap_or(0)).collect();
    if width > 0 && wide.iter().sum::<usize>() + 3 * n.saturating_sub(1) > width {
        let one = |r: &Vec<String>| {
            (0..n)
                .filter(|i| !get(r, *i).is_empty())
                .map(|i| wrap(&format!("{}: {}", bold(&text::strip_ansi(&get(&head, i))), get(r, i)), width, 2))
                .collect::<Vec<_>>()
                .join("\n")
        };
        return body.iter().map(one).collect::<Vec<_>>().join(&format!("\n{}\n", dim("─")));
    }
    let line = |r: &[String], f: &dyn Fn(String) -> String| {
        let c: Vec<String> =
            (0..n).map(|i| format!("{}{}", f(get(r, i)), " ".repeat(wide[i] - size(&get(r, i))))).collect();
        c.join(&dim(" │ ")).trim_end().to_string()
    };
    let mut out = vec![line(&head, &|c| bold(&text::strip_ansi(&c)))];
    out.push(dim(&wide.iter().map(|w| "─".repeat(*w)).collect::<Vec<_>>().join("─┼─")));
    out.extend(body.iter().map(|r| line(r, &|c| c)));
    out.join("\n")
}

fn inline(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find(['`', '*']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let mark = if tail.starts_with("**") {
            "**"
        } else if tail.starts_with('`') {
            "`"
        } else {
            ""
        };
        let inner = (!mark.is_empty()).then(|| tail[mark.len()..].find(mark)).flatten().filter(|n| *n > 0);
        match inner {
            Some(n) => {
                let t = &tail[mark.len()..mark.len() + n];
                out.push_str(&if mark == "`" { cyan(t) } else { bold(t) });
                rest = &tail[2 * mark.len() + n..];
            }
            None => {
                out.push_str(&tail[..1]);
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Break a line between words. Further rows start `hang` columns to the right.
pub fn wrap(s: &str, width: usize, hang: usize) -> String {
    if width == 0 || text::width(&text::strip_ansi(s)) <= width {
        return s.into();
    }
    let hang = if hang * 2 > width { 0 } else { hang };
    let pad = " ".repeat(hang);
    let (mut out, mut row) = (String::new(), String::new());
    let mut w = 0;
    // Where the row could end: byte and column behind the last space.
    let mut gap: Option<(usize, usize)> = None;
    let mut esc = false;
    for g in s.graphemes(true) {
        if g == "\u{1b}" || esc {
            esc = !(esc && g.ends_with(|c: char| c.is_ascii_alphabetic()));
            row.push_str(g);
            continue;
        }
        let gw = text::width(g);
        if w + gw > width && g != " " {
            let tail = match gap.take() {
                // A long run of letters without spaces is broken where it is.
                Some((at, col)) if gw < 2 || col * 3 > width * 2 => {
                    w -= col;
                    row.split_off(at)
                }
                _ => {
                    w = 0;
                    String::new()
                }
            };
            out.push_str(row.trim_end_matches(' '));
            out.push('\n');
            row = format!("{pad}{tail}");
            w += hang;
        }
        row.push_str(g);
        w += gw;
        if g == " " && w > hang {
            gap = Some((row.len(), w));
        }
    }
    out.push_str(row.trim_end_matches(' '));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_become_text() {
        assert_eq!(markdown("## 제목\n- a `b` **c** 2 * 3\n```\n# x\n```", 0), "제목\n• a b c 2 * 3\n# x");
        assert_eq!(inline("**"), "**");
        assert_eq!(markdown("#hash\n> q\n````md\n```\n````\nend", 0), "#hash\n▎ q\n```\nend");
    }

    #[test]
    fn tables_line_up_or_become_lists() {
        let t = "| 이름 | n |\n|---|:-:|\n| `a` | 1 |\n| b \\| c | 20 |\nafter";
        assert_eq!(markdown(t, 40), "이름  │ n\n──────┼───\na     │ 1\nb | c │ 20\nafter");
        assert_eq!(markdown(t, 9), "이름: a\nn: 1\n─\n이름: b |\n  c\nn: 20\nafter");
        assert_eq!(markdown("| not a table", 40), "| not a table");
        assert_eq!(markdown("|a|b|\n|-|-|\n|1|2|3|\n|4|", 40), "a │ b │\n──┼───┼──\n1 │ 2 │ 3\n4 │   │");
    }

    #[test]
    fn lines_break_between_words() {
        assert_eq!(wrap("one two three", 8, 0), "one two\nthree");
        assert_eq!(markdown("- one two three", 9), "• one two\n  three");
        assert_eq!(wrap("abcdefghij", 4, 0), "abcd\nefgh\nij");
        assert_eq!(wrap("가나다라마바사", 6, 0), "가나다\n라마바\n사");
        let all = "a bb 한국어 문장은 ccc dddddddddddddddd e";
        for w in 3..30 {
            let r = wrap(all, w, 0);
            assert!(r.lines().all(|l| text::width(l) <= w), "{w}: {r}");
            let same = |s: &str| s.replace(['\n', ' '], "");
            assert_eq!(same(&r), same(all));
        }
    }
}
