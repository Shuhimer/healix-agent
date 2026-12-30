//! Lightweight lexical hints for completed lines. Never parse or execute a
//! language, and never carry untrusted style state into the next line.
use crate::view::{color, cyan, dim, green, yellow};

type Paint = fn(&str) -> String;

#[derive(Clone, Copy)]
pub(super) struct Language {
    keywords: &'static str,
    comment: &'static str,
}

impl Language {
    pub(super) fn parse(tag: &str) -> Option<Self> {
        let (keywords, comment) = match tag {
            "rust" | "rs" => (
                "as async await break const continue crate dyn else enum false fn for if impl in let loop match mod move mut pub ref return self static struct trait true type unsafe use where while",
                "//",
            ),
            "js" | "ts" | "jsx" | "tsx" | "javascript" | "typescript" => (
                "as async await break case catch class const continue default else export extends false for from function if import in interface let new null of return static switch throw true try type undefined var while",
                "//",
            ),
            "py" | "python" => (
                "False None True and as async await break class continue def elif else except finally for from if import in is lambda not or pass raise return try while with yield",
                "#",
            ),
            "sh" | "bash" | "zsh" | "shell" => (
                "case cd do done echo elif else esac exit export fi for function if in local printf return set then unset while",
                "#",
            ),
            "json" => ("false null true", ""),
            _ => return None,
        };
        Some(Self { keywords, comment })
    }

    fn token(self, s: &str) -> (&str, Option<Paint>) {
        let first = s.as_bytes()[0];
        if !self.comment.is_empty() && s.starts_with(self.comment) {
            return (s, Some(dim));
        }
        if matches!(first, b'"' | b'\'' | 96) {
            let mut escaped = false;
            for (i, &b) in s.as_bytes().iter().enumerate().skip(1) {
                if b == first && !escaped {
                    return (&s[..=i], Some(green));
                }
                escaped = !escaped && b == b'\\';
            }
            return (s, Some(green));
        }
        if first.is_ascii_alphanumeric() || first == b'_' {
            let n = s.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
            let word = &s[..n];
            if first.is_ascii_digit() {
                return (word, Some(yellow));
            }
            if self.keywords.split_ascii_whitespace().any(|k| k == word) {
                return (word, Some(cyan));
            }
            return (word, None);
        }
        (&s[..s.chars().next().unwrap().len_utf8()], None)
    }

    pub(super) fn paint(self, mut s: &str) -> String {
        if !color() || s.len() > 4096 {
            return s.into();
        }
        let mut out = String::with_capacity(s.len());
        while !s.is_empty() {
            let (token, style) = self.token(s);
            if let Some(style) = style {
                out.push_str(&style(token));
            } else {
                out.push_str(token);
            }
            s = &s[token.len()..];
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_preserve_quotes_comments_and_unicode() {
        for lang in ["rust", "python", "typescript", "js", "shell", "json"] {
            let l = Language::parse(lang).unwrap();
            for sample in ["한글 🚀", r##""a\"#//b" + 3"##, "# test", "// test", "42", "  \t", "let answer"] {
                let mut rest = sample;
                let mut joined = String::new();
                while !rest.is_empty() {
                    let token = l.token(rest).0;
                    assert!(!token.is_empty());
                    joined.push_str(token);
                    rest = &rest[token.len()..];
                }
                assert_eq!(joined, sample);
            }
            assert_eq!(l.paint(&"x".repeat(1 << 20)).len(), 1 << 20);
        }
        assert!(Language::parse("untrusted").is_none());
    }
}
