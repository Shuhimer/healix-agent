//! Lightweight lexical hints for completed lines. Never parse or execute a
//! language, and never carry untrusted style state into the next line.
use crate::view::{bold, color, cyan, dim, green, red, yellow};

type Paint = fn(&str) -> String;

#[derive(Clone, Copy)]
pub(super) struct Language {
    sql: bool,
    config: bool,
    diff: bool,
    keywords: &'static str,
    comment: &'static str,
}

impl Language {
    pub(super) fn parse(tag: &str) -> Option<Self> {
        let tag = tag.to_ascii_lowercase();
        let tag = tag.as_str();
        let (keywords, comment) = match tag {
            "java" | "kotlin" | "kt" | "scala" => (
                "abstract boolean break case catch class const continue default do else enum extends false final finally for fun if implements import instanceof int interface long new null override package private protected public return static super switch this throw throws true try val var void when while",
                "//",
            ),
            "c" | "cc" | "cpp" | "c++" | "h" | "hpp" | "cs" | "csharp" | "c#" => (
                "abstract async auto await bool break case catch char class const constexpr continue default define do double else enum explicit extern false float for foreach if include int interface long namespace new null nullptr override private protected public return signed sizeof static struct switch template this throw true try typedef typename unsigned using var virtual void while",
                "//",
            ),
            "go" | "golang" => (
                "break case chan const continue default defer else fallthrough false for func go goto if import interface map nil package range return select struct switch true type var",
                "//",
            ),
            "sql" | "postgresql" | "mysql" => (
                "all alter and as asc by case create delete desc distinct drop else end exists false from full group having in index inner insert into is join left like limit not null offset on or order outer primary references returning right select set table then true union update values when where with",
                "--",
            ),
            "toml" | "yaml" | "yml" => ("true false null", "#"),
            "patch" | "diff" => ("", ""),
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
        Some(Self {
            keywords,
            comment,
            sql: comment == "--",
            config: matches!(tag, "toml" | "yaml" | "yml"),
            diff: matches!(tag, "diff" | "patch"),
        })
    }

    fn token(self, s: &str) -> (&str, Option<Paint>) {
        let first = s.as_bytes()[0];
        if self.diff {
            return (
                s,
                match first {
                    b'+' => Some(green),
                    b'-' => Some(red),
                    b'@' => Some(cyan),
                    _ => None,
                },
            );
        }
        if self.config
            && first == b'['
            && let Some(end) = s.find(']')
        {
            return (&s[..=end], Some(bold));
        }
        if (self.sql || self.comment == "//") && s.starts_with("/*") {
            let end = s.find("*/").map_or(s.len(), |i| i + 2);
            return (&s[..end], Some(dim));
        }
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
            if self
                .keywords
                .split_ascii_whitespace()
                .any(|k| if self.sql { k.eq_ignore_ascii_case(word) } else { k == word })
            {
                return (word, Some(cyan));
            }
            let after = &s[n..];
            if after.starts_with('(') || (self.config && after.trim_start().starts_with([':', '='])) {
                return (word, Some(bold));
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
    fn language_hints_detect_types_calls_comments_and_diff_without_changing_source() {
        for (lang, sample, token) in [
            ("java", "public class X", "public"),
            ("cpp", "/* a */ int", "/* a */"),
            ("go", "func main()", "func"),
            ("sql", "SELECT * FROM t", "SELECT"),
            ("yaml", "port: 3000", "port"),
            ("diff", "+added", "+added"),
            ("rust", "check(x)", "check"),
            ("toml", "[section]", "[section]"),
            ("csharp", "interface Foo", "interface"),
        ] {
            let l = Language::parse(lang).unwrap();
            let (actual, style) = l.token(sample);
            assert_eq!(actual, token);
            assert!(style.is_some());
        }
    }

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
