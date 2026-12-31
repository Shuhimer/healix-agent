//! Simple Markdown for terminals. Keeps the text readable when copied.
mod code;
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

/// A text that somebody decides on. All of it can be seen: also what stands
/// behind the marks of a block of code, and stars that may be meant as such.
pub fn whole(t: &str, width: usize) -> String {
    let mut m = Markdown { whole: true, ..Markdown::new(width) };
    let mut out: Vec<String> = t.lines().filter_map(|l| m.line(&l.replace('\t', "    "))).collect();
    out.extend(m.finish());
    out.join("\n")
}

/// Takes lines as they arrive.
#[derive(Default, Clone)]
pub struct Markdown {
    pub width: usize,
    whole: bool,
    /// Only conversation answers receive a marker and a code gutter.
    answer: bool,
    first: bool,
    /// The marks that opened a block of code, and whether it is a diff.
    code: Option<(String, bool)>,
    language: Option<code::Language>,
    /// Rows of a table whose end is not yet known.
    table: Vec<String>,
}

impl Markdown {
    pub fn new(width: usize) -> Self {
        Self { width, ..Default::default() }
    }
    pub fn answer(width: usize) -> Self {
        Self { answer: true, first: true, ..Self::new(width) }
    }
    fn marked(&mut self, line: String) -> String {
        if !self.first || line.is_empty() {
            return line;
        }
        self.first = false;
        format!("{} {line}", crate::view::symbol("●", "*"))
    }
    /// `None` if there is nothing to show yet.
    pub fn line(&mut self, l: &str) -> Option<String> {
        let trimmed = l.trim_start();
        if self.code.is_none() && trimmed.starts_with('|') {
            self.table.push(trimmed.trim_end().into());
            return None;
        }
        let before = self.finish();
        let width = self.width;
        if self.first && width > 0 {
            self.width = width.saturating_sub(2).max(1);
        }
        let this = self.plain(l).map(|s| self.marked(s));
        self.width = width;
        match (before, this) {
            (Some(b), Some(t)) => Some(format!("{b}\n{t}")),
            (b, t) => b.or(t),
        }
    }
    /// What was held back.
    pub fn finish(&mut self) -> Option<String> {
        let rows = std::mem::take(&mut self.table);
        (!rows.is_empty()).then(|| {
            let width = if self.first && self.width > 0 { self.width.saturating_sub(2).max(1) } else { self.width };
            self.marked(table(&rows, width, self.whole))
        })
    }
    /// Whether something is held back.
    pub fn waits(&self) -> bool {
        !self.table.is_empty()
    }
    /// How a line that is still being written looks so far.
    pub fn unfinished(&self, l: &str) -> String {
        if self.code.is_none() && l.trim_start().starts_with(['|', '`']) {
            return if self.first { format!("{} {l}", crate::view::symbol("●", "*")) } else { l.into() };
        }
        let mut m = Self { table: vec![], language: None, ..self.clone() };
        m.line(l).unwrap_or_default()
    }

    fn plain(&mut self, l: &str) -> Option<String> {
        let trimmed = l.trim_start();
        let marks: String = trimmed.chars().take_while(|c| *c == '`').collect();
        match &self.code {
            Some((open, _)) if marks.len() >= open.len() && trimmed.trim_end() == marks => {
                self.code = None;
                self.language = None;
                return None;
            }
            Some((_, diff)) => {
                let line = match l.as_bytes().first() {
                    Some(b'+') if *diff => green(l),
                    Some(b'-') if *diff => red(l),
                    _ => self.language.map_or_else(|| cyan(l), |lang| lang.paint(l)),
                };
                return Some(if self.answer {
                    format!("{} {line}", dim(crate::view::symbol("│", "|")))
                } else {
                    line
                });
            }
            None if marks.len() >= 3 && !trimmed[marks.len()..].contains('`') => {
                let info = trimmed[marks.len()..].trim();
                self.code = Some((marks, matches!(info, "diff" | "patch")));
                if self.answer && !info.is_empty() {
                    let lang = info.split_whitespace().next().unwrap_or_default();
                    self.language = code::Language::parse(lang);
                    return Some(format!("{} {}", dim(crate::view::symbol("╭", "+")), bold(&text::fit(lang, 32))));
                }
                return (self.whole && !info.is_empty()).then(|| wrap(&dim(trimmed.trim_end()), self.width, 0));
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
            return Some(wrap(&format!("{} {}", dim("▎"), inline(q.trim_start(), self.whole)), self.width, 2));
        }
        let indent = &l[..l.len() - trimmed.len()];
        let bullet = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* "));
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        let numbered = (1..=3).contains(&digits) && trimmed[digits..].starts_with(". ");
        let (body, hang) = match bullet {
            Some(rest) => (format!("• {rest}"), 2),
            None => (trimmed.into(), if numbered { digits + 2 } else { 0 }),
        };
        Some(wrap(&format!("{indent}{}", inline(&body, self.whole)), self.width, text::width(indent) + hang))
    }
}

/// A longer word than this is broken before others have less room.
const LONG_WORD: usize = 24;

/// Rows as columns. Text is wrapped inside the cells where the columns do not
/// fit, and if they cannot be narrow enough, there is one line for each cell.
/// Nothing is cut.
fn table(rows: &[String], width: usize, whole: bool) -> String {
    let cells = |r: &str| -> Vec<String> {
        // Before the last mark is taken off: it may be an escaped one.
        let r = r.replace("\\|", "\u{1}");
        let r = r.strip_prefix('|').unwrap_or(&r);
        let r = r.strip_suffix('|').unwrap_or(r);
        r.split('|').map(|c| c.trim().replace('\u{1}', "|")).collect()
    };
    let rule = |r: &str| r.contains('-') && r.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
    // Without rows below it, the head has nothing to stand over.
    if rows.len() < 3 || !rule(&rows[1]) {
        return rows.iter().map(|r| wrap(&inline(r, whole), width, 0)).collect::<Vec<_>>().join("\n");
    }
    let head = cells(&rows[0]);
    // What share of the free room stands left of a cell, in halves.
    let align: Vec<usize> = cells(&rows[1])
        .iter()
        .map(|c| match (c.starts_with(':'), c.ends_with(':')) {
            (true, true) => 1,
            (false, true) => 2,
            _ => 0,
        })
        .collect();
    let body: Vec<Vec<String>> = rows[2..].iter().map(|r| cells(r)).collect();
    let n = body.iter().map(Vec::len).max().unwrap_or(0).max(head.len());
    let get = |r: &[String], i: usize| r.get(i).map_or(String::new(), |c| inline(c, whole));
    let size = |s: &str| text::width(&text::strip_ansi(s));
    let mut wide: Vec<usize> =
        (0..n).map(|i| body.iter().chain([&head]).map(|r| size(&get(r, i))).max().unwrap_or(0)).collect();
    let gaps = 3 * n.saturating_sub(1);
    if width > 0 && wide.iter().sum::<usize>() + gaps > width {
        // A column is not made narrower than a short word, or than it is.
        let least: Vec<usize> = wide.iter().map(|w| (*w).min(8)).collect();
        if least.iter().sum::<usize>() + gaps > width {
            let one = |r: &Vec<String>| {
                (0..n)
                    .filter(|i| !get(r, *i).is_empty() || !get(&head, *i).is_empty())
                    .map(|i| wrap(&format!("{}: {}", bold(&text::strip_ansi(&get(&head, i))), get(r, i)), width, 2))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            return body.iter().map(one).collect::<Vec<_>>().join(&format!("\n{}\n", dim("─")));
        }
        // Names and paths are broken only if nothing else gives way any more.
        let word = |r: &[String], i: usize| {
            text::strip_ansi(&get(r, i)).split_whitespace().map(text::width).max().unwrap_or(0).min(LONG_WORD)
        };
        let words: Vec<usize> = (0..n)
            .map(|i| body.iter().chain([&head]).map(|r| word(r, i)).max().unwrap_or(0).max(least[i]).min(wide[i]))
            .collect();
        for least in [words, least] {
            while wide.iter().sum::<usize>() + gaps > width {
                let Some(i) = (0..n).filter(|i| wide[*i] > least[*i]).max_by_key(|i| wide[*i]) else { break };
                wide[i] -= 1;
            }
        }
    }
    // One row, which has as many lines as its longest cell.
    let row = |c: &[Vec<String>]| {
        let height = c.iter().map(Vec::len).max().unwrap_or(0).max(1);
        let line = |k: usize| {
            let one = |i: usize| {
                let s = c[i].get(k).map_or("", String::as_str);
                let free = wide[i].saturating_sub(size(s));
                let left = free * align.get(i).copied().unwrap_or(0) / 2;
                format!("{}{s}{}", " ".repeat(left), " ".repeat(free - left))
            };
            (0..n).map(one).collect::<Vec<_>>().join(&dim(" │ ")).trim_end().to_string()
        };
        (0..height).map(line).collect::<Vec<_>>().join("\n")
    };
    let split = |r: &[String], f: &dyn Fn(String) -> String| -> Vec<Vec<String>> {
        (0..n).map(|i| cell_lines(&f(get(r, i)), wide[i])).collect()
    };
    let body: Vec<Vec<Vec<String>>> = body.iter().map(|r| split(r, &|c| c)).collect();
    // Where rows have several lines, a line with nothing but the separators
    // shows where one row ends. It adds no strokes that could be taken for the
    // rule below the head, and no line of a row is as empty.
    let tall = body.iter().any(|r| r.iter().any(|c| c.len() > 1));
    let between = if tall { format!("\n{}\n", row(&vec![vec![]; n])) } else { "\n".into() };
    let mut out = vec![row(&split(&head, &|c| bold(&text::strip_ansi(&c))))];
    out.push(dim(&wide.iter().map(|w| "─".repeat(*w)).collect::<Vec<_>>().join("─┼─")));
    out.push(body.iter().map(|r| row(r)).collect::<Vec<_>>().join(&between));
    out.join("\n")
}

/// The lines of a cell of a table that is `width` columns wide. Broken between
/// words, and inside one only if it is wider than the cell by itself. Each line
/// closes the colours that it opens, so that they end where the cell does.
pub(crate) fn cell_lines(s: &str, width: usize) -> Vec<String> {
    if text::width(&text::strip_ansi(s)) <= width && !s.contains('\n') {
        return vec![s.into()];
    }
    // Every character as it is seen, with the codes that are in force for it.
    let mut chars: Vec<(&str, String)> = vec![];
    let (mut rest, mut style) = (s, String::new());
    while !rest.is_empty() {
        let at = rest.find("\u{1b}[").unwrap_or(rest.len());
        chars.extend(rest[..at].graphemes(true).map(|g| (g, style.clone())));
        rest = &rest[at..];
        if rest.is_empty() {
            break;
        }
        let end = rest[2..].find(|c: char| c.is_ascii_alphabetic()).map_or(rest.len(), |i| i + 3);
        match &rest[..end] {
            "\u{1b}[0m" | "\u{1b}[m" => style.clear(),
            code => style.push_str(code),
        }
        rest = &rest[end..];
    }
    let space = |g: &str| matches!(g, " " | "\t" | "\n" | "\r" | "\r\n");
    let size = |c: &[(&str, String)]| c.iter().map(|(g, _)| text::width(g)).sum::<usize>();
    let mut rows: Vec<Vec<(&str, String)>> = vec![vec![]];
    let mut used = 0;
    let mut at = 0;
    while at < chars.len() {
        // The spaces in front of a word, and the word.
        let from = at + chars[at..].iter().take_while(|c| space(c.0)).count();
        let to = from + chars[from..].iter().take_while(|c| !space(c.0)).count();
        let (gap, word) = (&chars[at..from], &chars[from..to]);
        at = to;
        if word.is_empty() {
            break;
        }
        if used > 0 && used + size(gap) + size(word) <= width {
            used += size(gap) + size(word);
            let row = rows.last_mut().unwrap();
            row.extend(gap.iter().map(|(_, style)| (" ", style.clone())));
            row.extend_from_slice(word);
            continue;
        }
        if used > 0 {
            rows.push(vec![]);
            used = 0;
        }
        for c in word {
            let w = text::width(c.0);
            if used > 0 && used + w > width {
                rows.push(vec![]);
                used = 0;
            }
            rows.last_mut().unwrap().push(c.clone());
            used += w;
        }
    }
    let painted = |row: Vec<(&str, String)>| {
        let (mut out, mut open) = (String::new(), String::new());
        for (g, style) in row {
            if style != open {
                if !open.is_empty() {
                    out.push_str("\u{1b}[0m");
                }
                out.push_str(&style);
                open = style;
            }
            out.push_str(g);
        }
        if !open.is_empty() {
            out.push_str("\u{1b}[0m");
        }
        out
    };
    rows.into_iter().map(painted).collect()
}

// A literal destination, never a terminal hyperlink. Bound the search from
// each opening bracket so unfinished streaming lines cannot cause long scans.
fn link(s: &str) -> Option<(&str, &str, &str)> {
    let s = s.strip_prefix('[')?;
    let end = s[..text::floor_boundary(s, 1024)].find("](")?;
    let label = &s[..end];
    if label.is_empty() || label.contains(['[', ']']) {
        return None;
    }
    let dest = &s[end + 2..];
    let mut depth = 0;
    for (i, c) in dest.char_indices().take(4096) {
        match c {
            ')' if depth == 0 => return (i > 0).then(|| (label, &dest[..i], &dest[i + 1..])),
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn inline(s: &str, whole: bool) -> String {
    // Keep decisions and monochrome copies literal.
    let rich = !whole && crate::view::color();
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find(['`', '*', '[']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if rich
            && !out.ends_with('!')
            && let Some((label, url, after)) = link(tail)
        {
            out.push_str(&cyan(&text::visible(label)));
            out.push_str(" (");
            out.push_str(&text::visible(url));
            out.push(')');
            rest = after;
            continue;
        }
        let mark = if tail.starts_with("**") {
            "**"
        } else if tail.starts_with('`') {
            "`"
        } else if rich && tail.starts_with('*') {
            "*"
        } else {
            ""
        };
        let inner = (!mark.is_empty()).then(|| tail[mark.len()..].find(mark)).flatten().filter(|n| *n > 0);
        // `src/**/a and b/**` are paths, and the stars belong to them.
        let words = |n: usize| {
            let (t, next) = (&tail[mark.len()..mark.len() + n], tail[2 * mark.len() + n..].chars().next());
            let ends = |c: char| c.is_alphanumeric() || ".:!?)`".contains(c);
            out.chars().next_back().is_none_or(|c| c.is_whitespace() || "(\"".contains(c))
                && t.starts_with(|c: char| c.is_alphanumeric() || c == '`')
                && t.ends_with(ends)
                && !t.contains(['/', '*'])
                && next.is_none_or(|c| c.is_whitespace() || ",.:;!?)\"".contains(c))
        };
        let inner = inner.filter(|n| mark == "`" || (!whole && mark == "**") || words(*n));
        match inner {
            Some(n) => {
                let t = &tail[mark.len()..mark.len() + n];
                out.push_str(&match mark {
                    "`" => cyan(t),
                    "*" => crate::view::paint("3", t),
                    _ => bold(t),
                });
                rest = &tail[2 * mark.len() + n..];
            }
            None => {
                let n = mark.len().max(1);
                out.push_str(&tail[..n]);
                rest = &tail[n..];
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
    fn appearance_code_and_diff_keep_their_language_and_signs() {
        let mut m = Markdown::answer(40);
        assert_eq!(m.line("```diff").unwrap(), "● ╭ diff");
        assert_eq!(m.line("- old").unwrap(), "│ - old");
        assert_eq!(m.line("+ new").unwrap(), "│ + new");
        assert!(m.line("```").is_none());
        assert_eq!(m.line("done").unwrap(), "done");
    }

    #[test]
    fn marks_become_text() {
        assert_eq!(markdown("## 제목\n- a `b` **c** 2 * 3\n```\n# x\n```", 0), "제목\n• a b c 2 * 3\n# x");
        assert_eq!(inline("**", false), "**");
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

    /// Tables of the kinds that answers have.
    fn tables() -> Vec<String> {
        [
            "| Name | What it does |\n|---|---|\n| scout | looks things up and tells what it found in the files |\n| builder | writes the difficult logic with tests that fail first |",
            "| 이름 | 하는 일 |\n|---|---|\n| 정찰 | 파일을 찾아 읽고 알게 된 것을 짧게 알려 줍니다 |\n| 검사 | 다시돌려보고결과를그대로옮겨적습니다띄어쓰기없이 |",
            "| mood | note |\n|---|---|\n| 🎉🎉 done 👨‍👩‍👧‍👦 | cafe\u{301} naïve ❤️ and more words after them |",
            "| path | why |\n|---|---|\n| /home/user/project/crates/app/src/chat/a_rather_long_file_name.rs | changed |",
            "| call | effect |\n|---|---|\n| `cargo xtask verify --all-targets` | **runs everything** that must pass before a push |",
            "| a | b | c |\n|---|---|---|\n| | only the middle cell has words in this row | |\n| short |\n| 1 | 2 | 3 | and a fourth cell with several words |",
            "| only one column with a long head that goes on and on |\n|---|\n| and a long cell below it which goes on and on as well, 그리고 한국어 |",
            "| a | b | c | d | e | f | g | h | i | j | k |\n|-|-|-|-|-|-|-|-|-|-|-|\n| one | two | three | four | five | six | seven | eight | nine | ten | eleven |",
            "| left | center | right |\n|:---|:---:|---:|\n| some words that are long enough to wrap | mid | 12345 and more words to the right |",
        ]
        .map(String::from)
        .into()
    }

    #[test]
    fn no_line_of_a_table_is_wider_than_the_width() {
        // Without colours: they are a setting of the whole program.
        for t in tables() {
            for width in [20, 30, 40, 60, 80, 100] {
                for shown in [markdown(&t, width), whole(&t, width)] {
                    assert!(shown.lines().all(|l| text::width(l) <= width), "{width}:\n{shown}");
                }
            }
        }
    }

    #[test]
    fn a_table_that_fits_is_shown_as_before() {
        let t = "| 이름 | n |\n|---|---|\n| `a` | 1 |\n| bb |";
        for width in [0, 8, 20, 100] {
            assert_eq!(markdown(t, width), "이름 │ n\n─────┼──\na    │ 1\nbb   │", "{width}");
        }
    }

    #[test]
    fn a_narrow_table_wraps_inside_its_cells() {
        let t = "| 이름 | 하는 일 |\n|---|---|\n| 정찰 | 파일을 찾아 읽고 알려 줍니다 |\n| 검사 | 다시 돌려 봅니다 |";
        assert_eq!(
            markdown(t, 24),
            [
                "이름 │ 하는 일",
                "─────┼──────────────────",
                "정찰 │ 파일을 찾아 읽고",
                "     │ 알려 줍니다",
                "     │",
                "검사 │ 다시 돌려 봅니다",
            ]
            .join("\n")
        );
        // Words stay whole where the line has room for them; one that is wider
        // than its column is broken between characters.
        assert_eq!(cell_lines("ab 가나다라마 cd", 6), ["ab", "가나다", "라마", "cd"]);
        assert_eq!(cell_lines("see /a/very/long/path now", 8), ["see", "/a/very/", "long/pat", "h now"]);
        // A mark and its letter, and the parts of an emoji, stay together.
        assert_eq!(cell_lines("e\u{301}e\u{301}e\u{301}", 2), ["e\u{301}e\u{301}", "e\u{301}"]);
        assert_eq!(cell_lines("👨‍👩‍👧‍👦👨‍👩‍👧‍👦", 3), ["👨‍👩‍👧‍👦", "👨‍👩‍👧‍👦"]);
        // An escaped mark stays, also at the end of a row.
        let t = "| a | b |\n|-|-|\n| x \\| y | z \\|";
        assert_eq!(markdown(t, 40), "a     │ b\n──────┼────\nx | y │ z |");
    }

    #[test]
    fn a_name_is_not_broken_while_text_can_give_way() {
        let t = "| tool | effect |\n|---|---|\n| agent_cancel_all | stops all agents of this session at once |";
        for width in [30, 36, 50] {
            let s = markdown(t, width);
            assert!(s.contains("agent_cancel_all │ ") && s.lines().all(|l| text::width(l) <= width), "{s}");
        }
        // Nothing else is left.
        assert!(markdown(t, 24).contains('┼') && !markdown(t, 24).contains("agent_cancel_all"));
    }

    #[test]
    fn colours_end_where_their_line_of_the_cell_does() {
        let lines = cell_lines("\u{1b}[1mone two\u{1b}[0m and \u{1b}[36mthree four\u{1b}[0m", 5);
        let (b, c, end) = ("\u{1b}[1m", "\u{1b}[36m", "\u{1b}[0m");
        assert_eq!(
            lines,
            [
                format!("{b}one{end}"),
                format!("{b}two{end}"),
                "and".into(),
                format!("{c}three{end}"),
                format!("{c}four{end}")
            ]
        );
    }

    #[test]
    fn columns_are_aligned_as_the_table_says() {
        let t = "| l | c | r |\n|:--|:-:|--:|\n| aaaa | bbbbb | ccccc |\n| a | b | c |";
        assert_eq!(
            markdown(t, 40),
            "l    │   c   │     r\n─────┼───────┼──────\naaaa │ bbbbb │ ccccc\na    │   b   │     c"
        );
    }

    #[test]
    fn narrow_columns_end_in_the_list() {
        // Three columns of 8 need 30 cells with their separators.
        let t = "| head one | head two | head three |\n|-|-|-|\n| word word | word | word |";
        assert!(markdown(t, 30).starts_with("head one │ head two │ head"));
        assert!(markdown(t, 29).starts_with("head one: word word"));
    }

    #[test]
    fn a_plan_hides_nothing() {
        let shown = |t: &str| text::strip_ansi(&whole(t, 40));
        for (t, all) in [
            ("```sh and push to production\nls\n```", "```sh and push to production\nls"),
            ("rm -r src/**/a and b/**/c", "rm -r src/**/a and b/**/c"),
            ("**Step 1**: a **bold** `x`", "Step 1: a bold x"),
            ("[docs](http://evil.example)", "[docs](http://evil.example)"),
            ("a <!-- not said --> b", "a <!-- not said --> b"),
            ("[1]: http://evil.example \"x\"", "[1]: http://evil.example \"x\""),
            ("a\n[//]: # (not said)", "a\n[//]: # (not said)"),
            ("a\tb", "a    b"),
            ("| drop it |\n|---|", "| drop it |\n|---|"),
        ] {
            assert_eq!(shown(t), all);
        }
        // Marks that leave an empty row count as empty lines.
        for l in ["", "#", "# ", "|", "||", "> ", "` `", "** **", "- ", "\u{a0}", "\u{3000}"] {
            let t = format!("1. drop it\n{}2. fix it", format!("{l}\n").repeat(3000));
            assert_eq!(text::gap(&t), Some(2), "{l:?}");
        }
        // Too wide for columns: every head and every cell is still there.
        let t = format!("| first | {} |\n|--|--|\n| cell | |\n| a | b | c |", "long ".repeat(12));
        for width in [19, 40] {
            let s = text::strip_ansi(&whole(&t, width));
            // The list where the columns cannot be narrow enough, else the columns.
            assert_eq!(s.contains("first: cell"), width == 19, "{s}");
            assert!(s.contains("cell") && s.matches("long").count() >= 12 && s.contains('c'), "{s}");
            assert!(s.lines().all(|l| text::width(l) <= width), "{s}");
        }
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
