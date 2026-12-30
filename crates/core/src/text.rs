//! Terminal width, truncation and subprocess output decoding.
pub use encoding_rs::Encoding;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Display columns, counting CJK characters as two.
pub fn width(s: &str) -> usize {
    s.width()
}

/// Shorten to at most `max` columns, ending in an ellipsis when cut.
pub fn fit(s: &str, max: usize) -> String {
    let s = s.replace(['\n', '\r', '\t'], " ");
    if width(&s) <= max {
        return s;
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > max {
            break;
        }
        used += w;
        out.push(c);
    }
    if max > 0 {
        // Some characters are wider together than one by one.
        while width(&out) + 1 > max {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Fit and right-pad to exactly `cols` columns.
pub fn pad(s: &str, cols: usize) -> String {
    let s = fit(s, cols);
    let w = width(&s);
    s + &" ".repeat(cols.saturating_sub(w))
}

/// Apply carriage returns only to the unfinished line of one pipe. A
/// trailing return is undecided until the next chunk (it may be CRLF).
#[derive(Default)]
pub struct Progress {
    pub text: String,
    returned: bool,
}

impl Progress {
    pub fn push(&mut self, chunk: &str) {
        for c in chunk.chars() {
            if self.returned && !matches!(c, '\r' | '\n') {
                self.text.truncate(self.text.rfind('\n').map_or(0, |i| i + 1));
            }
            self.returned = c == '\r';
            if !self.returned {
                self.text.push(c);
            }
        }
    }
}

pub fn progress(s: &str) -> String {
    let mut pipe = Progress::default();
    pipe.push(s);
    pipe.text
}

/// Keep the head and tail of long text, on character boundaries.
pub fn truncate_middle(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let head = floor_boundary(s, max_bytes * 6 / 10);
    let tail = ceil_boundary(s, s.len() - max_bytes * 4 / 10);
    let omitted = tail - head;
    (format!("{}\n[... {omitted} bytes omitted ...]\n{}", &s[..head], &s[tail..]), true)
}

pub fn floor_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_boundary(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i.min(s.len())
}

/// Encoding with this label, e.g. `euc-kr`.
pub fn encoding(label: &str) -> Option<&'static Encoding> {
    Encoding::for_label(label.as_bytes())
}

/// Decode subprocess bytes. `label` is `auto` or an encoding label such as
/// `euc-kr`; `fallback` is the OS code page encoding used by `auto` when the
/// bytes are neither UTF-8 nor UTF-16.
pub fn decode(bytes: &[u8], label: &str, fallback: Option<&'static Encoding>) -> String {
    if label != "auto"
        && let Some(enc) = Encoding::for_label(label.as_bytes())
    {
        return enc.decode(bytes).0.into_owned();
    }
    if let Some((enc, skip)) = Encoding::for_bom(bytes) {
        return enc.decode_without_bom_handling(&bytes[skip..]).0.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        // UTF-16LE ASCII is valid UTF-8 full of NULs; Windows tools emit it without a BOM.
        let nuls = bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
        if bytes.len() >= 4 && bytes.len().is_multiple_of(2) && nuls * 10 > bytes.len() / 2 * 7 {
            return encoding_rs::UTF_16LE.decode_without_bom_handling(bytes).0.into_owned();
        }
        return s.to_string();
    }
    if let Some(enc) = fallback {
        let (s, _, bad) = enc.decode(bytes);
        if !bad {
            return s.into_owned();
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Rough token estimate that does not undercount Korean: about four ASCII
/// characters, or one CJK character, per token.
pub fn estimate_tokens(s: &str) -> usize {
    let ascii = s.bytes().filter(u8::is_ascii).count();
    let other = s.chars().filter(|c| !c.is_ascii()).count();
    ascii.div_ceil(4) + other
}

/// Remove terminal control sequences so untrusted output cannot drive the
/// operator's terminal.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\u{1b}' => match it.next() {
                Some('[') => {
                    for c in it.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = it.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            it.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' | '\t' | '\r' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// The line of a text where so much emptiness begins that what stands before it
/// leaves the screen. A line with nothing but marks of Markdown is empty too.
pub fn gap(s: &str) -> Option<usize> {
    const LINES: usize = 5;
    const COLUMNS: usize = 100;
    let mark = |c: char| c.is_whitespace() || "#|`*>_~-:=+".contains(c);
    let mut empty = 0;
    for (i, l) in s.lines().enumerate() {
        empty = if l.chars().all(mark) { empty + 1 } else { 0 };
        if empty > LINES {
            return Some(i + 1 - LINES);
        }
        let mut run = 0;
        for c in l.chars() {
            run = match c {
                '\t' => run + 4,
                c if c.is_whitespace() => run + c.width().unwrap_or(0).max(1),
                _ => 0,
            };
            if run > COLUMNS {
                return Some(i + 1);
            }
        }
    }
    None
}

/// The first character of a text that a person would not see, or that changes
/// how what is around it looks, with the number of its line. Newlines and tabs
/// are fine. So are the joiners and selectors that emoji and some scripts need,
/// where they belong; elsewhere they could hide something.
pub fn unseen(s: &str) -> Option<(usize, char)> {
    let symbol = |c: char| matches!(c, '\u{a9}' | '\u{ae}' | '\u{203c}'..='\u{3299}' | '\u{1f000}'..='\u{1faff}');
    // Arabic to Myanmar, and Khmer: here a joiner changes the shape of letters.
    let joining = |c: char| matches!(c, '\u{600}'..='\u{109f}' | '\u{1780}'..='\u{17ff}');
    let (mut line, mut before) = (1, ' ');
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        let next = it.peek().copied().unwrap_or(' ');
        let fine = match c {
            '\n' | '\t' => true,
            '\u{200d}' if symbol(before) && symbol(next) => true,
            '\u{200c}' | '\u{200d}' => joining(before) && joining(next),
            '\u{fe0e}' | '\u{fe0f}' => symbol(before) || matches!(before, '0'..='9' | '#' | '*'),
            c if c.is_control() => false,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{3164}'
            | '\u{ffa0}' => false,
            '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' => {
                false
            }
            '\u{2800}' | '\u{fe00}'..='\u{fe0d}' | '\u{feff}' | '\u{fff0}'..='\u{fffb}' => false,
            '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}' => false,
            _ => true,
        };
        if !fine {
            return Some((line, c));
        }
        line += usize::from(c == '\n');
        // What follows a selector or a color of skin belongs to the symbol before.
        if !matches!(c, '\u{fe0e}' | '\u{fe0f}') {
            before = c;
        }
    }
    None
}

/// The same text with what a person would not see made visible, for deciding
/// about it. Line breaks stay and are marked.
pub fn visible(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    let mut buf = [0; 4];
    while let Some(c) = it.next() {
        let mut n = 1;
        while matches!(c, ' ' | '\n') && it.next_if_eq(&c).is_some() {
            n += 1;
        }
        match c {
            ' ' if n > 8 => out.push_str(&format!(" [{n} spaces] ")),
            ' ' => out.extend(std::iter::repeat_n(' ', n)),
            '\n' if n > 2 => out.push_str(&format!("⏎ [{n} line breaks]\n")),
            '\n' => out.extend(std::iter::repeat_n("⏎\n", n)),
            '\t' => out.push_str("\\t"),
            c if (c.is_whitespace() && c != ' ') || unseen(c.encode_utf8(&mut buf)).is_some() => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_cut_is_never_wider() {
        for t in ["⚠️⚠️⚠️⚠️⚠️⚠️", "a❤️b❤️c❤️d❤️e", "한글과 words 👍🏽👍🏽👍🏽"]
        {
            for max in 0..12 {
                assert!(width(&fit(t, max)) <= max, "{t} at {max}: {:?}", fit(t, max));
            }
        }
    }

    #[test]
    fn what_nobody_sees_is_made_visible() {
        assert_eq!(visible("a\u{1b}[2K\rb\u{202e}c\td"), r"a\u{1b}[2K\u{d}b\u{202e}c\td");
        assert_eq!(
            visible(&format!("a{}b\nc\n\n\n\nd 한글", " ".repeat(300))),
            "a [300 spaces] b⏎\nc⏎ [4 line breaks]\nd 한글"
        );
    }

    #[test]
    fn what_nobody_sees_is_found() {
        for ok in [
            "# 계획\n\t1. `rm -rf a` → b — done…",
            "👩‍💻 👍🏽 ❤️‍🔥 1️⃣ ✅",
            "می‌خواهم", // Persian with a non-joiner
            "क्‍ष",
            "日本語 العربية עברית",
        ] {
            assert_eq!(unseen(ok), None, "{ok}");
        }
        for (bad, line, c) in [
            ("a\n\u{1b}]\nb", 2, '\u{1b}'),
            ("a\u{202e}b", 1, '\u{202e}'),
            ("a\n\nrm\u{200b} x", 3, '\u{200b}'),
            ("ab\u{200d}c", 1, '\u{200d}'),
            ("a\rb", 1, '\r'),
            ("a\u{e0041}", 1, '\u{e0041}'),
            ("a\u{fe0f}", 1, '\u{fe0f}'),
            ("가\u{3164}나", 1, '\u{3164}'),
            ("\u{9b}31m", 1, '\u{9b}'),
        ] {
            assert_eq!(unseen(bad), Some((line, c)));
        }
    }

    #[test]
    fn emptiness_that_hides_what_stands_before_it_is_found() {
        let code = "fn a() {\n    if b {\n        c(\n            d\n        )\n    }\n}\n";
        for ok in ["", "a\n\n\n\n\n\nb", &format!("a{}b", " ".repeat(100)), code, "| a | b |\n|---|---|\n| 1 | 2 |"] {
            assert_eq!(gap(ok), None, "{ok:?}");
        }
        for (bad, line) in [
            (format!("a\n{}b", "\n".repeat(6)), 2),
            (format!("a\n{}b", " \t\n".repeat(3000)), 2),
            (format!("a\n{}b", " ".repeat(5000)), 2),
            (format!("a{}b", "\t".repeat(26)), 1),
            (format!("a{}b", "\u{3000}".repeat(51)), 1),
        ] {
            assert_eq!(gap(&bad), Some(line));
        }
    }

    #[test]
    fn korean_counts_double_width() {
        assert_eq!(width("서버 ok"), 7);
        assert_eq!(width(&pad("서버", 10)), 10);
        let f = fit("서버가 응답하지 않습니다", 9);
        assert!(width(&f) <= 9 && f.ends_with('…'));
    }

    #[test]
    fn truncation_respects_boundaries() {
        let s = "가나다라마바사".repeat(100);
        let (t, cut) = truncate_middle(&s, 200);
        assert!(cut && t.contains("omitted") && t.len() < 300);
        assert_eq!(truncate_middle("short", 100), ("short".into(), false));
    }

    #[test]
    fn decodes_utf8_utf16_and_korean_code_page() {
        let (euc, _, _) = encoding_rs::EUC_KR.encode("한글 출력");
        assert_eq!(decode(&euc, "euc-kr", None), "한글 출력");
        assert_eq!(decode(&euc, "auto", Some(encoding_rs::EUC_KR)), "한글 출력");
        assert_eq!(decode("한글".as_bytes(), "auto", Some(encoding_rs::EUC_KR)), "한글");
        let utf16: Vec<u8> = "Status OK".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&utf16, "auto", None), "Status OK");
        let mut bom = vec![0xff, 0xfe];
        bom.extend("한글".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode(&bom, "auto", None), "한글");
    }

    #[test]
    fn strips_escape_sequences() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[0m \x1b]0;title\x07ok\x08"), "red ok");
    }
}
