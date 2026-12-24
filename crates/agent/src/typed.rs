//! Whether a person named a command in what they typed. It never guesses: what
//! is not certain is asked about.

/// Stands where something in a prompt was not typed.
pub const HOLE: char = '\u{fffc}';

/// Whether `typed` is this prompt with holes in it.
pub fn is_from(typed: &str, prompt: &str) -> bool {
    let mut parts = typed.split(HOLE);
    let Some(mut rest) = parts.next().and_then(|first| prompt.strip_prefix(first)) else { return false };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for p in middle {
        let Some(at) = rest.find(p) else { return false };
        rest = &rest[at + p.len()..];
    }
    rest.ends_with(last)
}

/// The words of a line that means the same in every POSIX shell as when the
/// program is started directly: nothing is expanded, redirected or chained.
pub fn plain(line: &str) -> Option<Vec<String>> {
    let (mut words, mut word, mut inside) = (vec![], String::new(), false);
    let mut it = line.trim().chars();
    while let Some(c) = it.next() {
        match c {
            '\'' | '"' => {
                inside = true;
                loop {
                    match it.next()? {
                        q if q == c => break,
                        '$' | '`' | '\\' | '!' if c == '"' => return None,
                        x => word.push(x),
                    }
                }
            }
            ' ' | '\t' => {
                if std::mem::take(&mut inside) {
                    words.push(std::mem::take(&mut word));
                }
            }
            c if c.is_alphanumeric() || "-_./:,@+=%".contains(c) => {
                inside = true;
                word.push(c);
            }
            _ => return None,
        }
    }
    if inside {
        words.push(word);
    }
    // An assignment before a command is part of its environment.
    (!words.first()?.contains('=')).then_some(words)
}

/// A command as it is run.
pub struct Command<'a> {
    /// Without a script, the program is started directly.
    pub script: Option<&'a str>,
    pub argv: &'a [String],
}

impl Command<'_> {
    fn is(&self, piece: &str) -> bool {
        let piece = piece.trim();
        let piece = piece.strip_prefix("$ ").unwrap_or(piece).trim();
        if piece.is_empty() {
            return false;
        }
        self.script.is_some_and(|s| s.trim() == piece)
            || !self.argv.is_empty() && plain(piece).as_deref() == Some(self.argv)
    }
    /// As it would stand in a sentence.
    fn literal(&self) -> Option<String> {
        let s = match self.script {
            Some(s) => s.trim().to_string(),
            None => self.argv.join(" "),
        };
        let clear = self.script.is_some() || plain(&s).as_deref() == Some(self.argv);
        (clear && s.contains(' ') && !s.contains('\n')).then_some(s)
    }
}

/// The sentence is one, a line of code, or somebody else's words.
#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Sentence,
    Line,
    Quote,
}
struct Piece {
    kind: Kind,
    text: String,
    question: bool,
}

fn pieces(text: &str) -> Vec<Piece> {
    let mut out = vec![];
    let mut fence = false;
    let mut add = |kind, text: &str, question| {
        if !text.trim().is_empty() {
            out.push(Piece { kind, text: text.trim().into(), question });
        }
    };
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            add(Kind::Line, l, false);
            continue;
        }
        if l.starts_with('>') {
            add(Kind::Quote, l, false);
            continue;
        }
        let digits = l.trim_start_matches(|c: char| c.is_ascii_digit());
        let numbered = (digits.len() < l.len()).then(|| digits.strip_prefix(". ")).flatten();
        let l = ["- ", "* "].iter().find_map(|m| l.strip_prefix(m)).or(numbered).unwrap_or(l);
        let (mut from, mut code) = (0, false);
        let mut it = l.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            code ^= c == '`';
            let next = it.peek().map(|n| n.1);
            let before = l[..i].chars().next_back();
            let ends = matches!(c, '.' | '!' | '?' | '。' | '？')
                && next.is_none_or(char::is_whitespace)
                && before.is_some_and(|b| !b.is_whitespace());
            if ends && !code {
                add(Kind::Sentence, &l[from..i], matches!(c, '?' | '？'));
                from = i + c.len_utf8();
            }
        }
        add(Kind::Sentence, &l[from..], false);
    }
    out
}

/// Words of a sentence that forbids something.
fn forbids(s: &str) -> bool {
    const EN: &[&str] = &[
        "not",
        "dont",
        "never",
        "no",
        "nor",
        "without",
        "avoid",
        "except",
        "instead",
        "stop",
        "cannot",
        "cant",
        "wont",
        "skip",
        "forbid",
        "forbidden",
        "refuse",
        "rather",
        "cancel",
        "nothing",
    ];
    const KO: &[&str] = &[
        "말고",
        "말아",
        "말 것",
        "말것",
        "말라",
        "말자",
        "마라",
        "마세요",
        "마시",
        "마십",
        "지 마",
        "지마",
        "않",
        "안 ",
        "안돼",
        "안되",
        "못",
        "금지",
        "없이",
        "대신",
        "제외",
        "빼고",
        "절대",
        "멈춰",
        "중단",
        "취소",
        "그만",
    ];
    let s = s.to_lowercase().replace('’', "'");
    words(&s).any(|w| EN.contains(&w) || w.ends_with("n't")) || KO.iter().any(|k| s.contains(k))
}

/// Words of a sentence that asks, sets a condition or tells about a command.
fn doubts(s: &str) -> bool {
    const EN: &[&str] = &[
        "if",
        "unless",
        "when",
        "whether",
        "until",
        "once",
        "before",
        "after",
        "ask",
        "asks",
        "confirm",
        "would",
        "could",
        "should",
        "might",
        "may",
        "maybe",
        "perhaps",
        "example",
        "error",
        "errors",
        "failed",
        "fails",
        "failing",
        "says",
        "said",
        "output",
        "log",
        "logs",
        "what",
        "why",
        "how",
        "which",
        "explain",
        "mean",
        "means",
        "mentions",
        "describe",
        "difference",
        "wrong",
        "dangerous",
        "tried",
        "ran",
        "later",
    ];
    const KO: &[&str] = &[
        "만약",
        "경우",
        "확인받",
        "확인 받",
        "물어",
        "묻",
        "오류",
        "에러",
        "실패",
        "전에",
        "때만",
        "예를",
        "예시",
        "설명",
        "의미",
        "뜻",
        "알려",
        "뭐",
        "무엇",
        "왜",
        "어떻",
        "어떤",
        "차이",
        "아직",
        "나중",
        "위험",
        "했더니",
        "했는데",
        "로그",
        "출력",
    ];
    let l = s.to_lowercase();
    let condition = |w: &str| w.ends_with('면') && w.chars().count() > 1;
    s.contains(HOLE) || words(&l).any(|w| EN.contains(&w) || condition(w)) || KO.iter().any(|k| l.contains(k))
}

/// Options such as `--no-run` are no words.
fn words(s: &str) -> impl Iterator<Item = &str> {
    let all = s.split_whitespace().filter(|w| !w.starts_with('-'));
    all.flat_map(|w| w.split(|c: char| !c.is_alphanumeric() && c != '\'')).filter(|w| !w.is_empty())
}

fn hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// Whether what stands before a command belongs to the sentence.
fn leads(before: &str) -> bool {
    const EN: &[&str] =
        &["run", "execute", "please", "then", "and", "also", "now", "next", "first", "finally", "just", "with"];
    let t = before.trim_end();
    if t.is_empty() {
        return true;
    }
    let last = t.split_whitespace().next_back().unwrap_or("");
    t.len() < before.len()
        && (last.ends_with([',', ':']) || last.chars().all(hangul) || EN.contains(&last.to_lowercase().as_str()))
}

/// Whether what stands after it does, and is no further argument.
fn trails(after: &str) -> bool {
    const PARTICLES: &[&str] =
        &["을", "를", "도", "만", "은", "는", "이", "가", "로", "으로", "와", "과", "하고", "해", "해줘", "해주세요"];
    const EN: &[&str] = &["and", "then", "please", "now", "again", "too", "also", "afterwards"];
    const KO: &[&str] = &[
        "해",
        "해줘",
        "해주세요",
        "해라",
        "하고",
        "하세요",
        "하자",
        "그리고",
        "다음",
        "후",
        "후에",
        "먼저",
        "명령",
        "명령을",
        "명령어",
        "명령어를",
    ];
    if after.trim().is_empty() {
        return true;
    }
    let stem = |w: &str| ["실행", "돌려", "돌리", "수행"].iter().any(|s| w.starts_with(s));
    if let Some(rest) = after.strip_prefix(',') {
        return rest.is_empty() || rest.starts_with(char::is_whitespace);
    }
    if !after.starts_with(char::is_whitespace) {
        let next = after.split_whitespace().next().unwrap_or("").trim_end_matches(',');
        return PARTICLES.contains(&next);
    }
    let next = after.split_whitespace().next().unwrap_or("").trim_end_matches(',');
    EN.contains(&next.to_lowercase().as_str()) || KO.contains(&next) || stem(next)
}

/// The sentence with its code taken out, and that code.
fn code(s: &str) -> (String, Vec<&str>) {
    let parts: Vec<&str> = s.split('`').collect();
    if parts.len().is_multiple_of(2) {
        return (s.into(), vec![]);
    }
    let text = parts.iter().step_by(2).copied().collect::<Vec<_>>().join(&HOLE.to_string());
    (text, parts.into_iter().skip(1).step_by(2).collect())
}

/// Whether this piece names the command as something to do.
fn names(p: &Piece, c: &Command) -> bool {
    match p.kind {
        Kind::Quote => return false,
        Kind::Line => return c.is(&p.text),
        Kind::Sentence => {}
    }
    let (text, spans) = code(&p.text);
    if c.is(&p.text) || spans.iter().any(|s| c.is(s)) {
        return true;
    }
    c.literal()
        .is_some_and(|l| text.match_indices(&l).any(|(at, _)| leads(&text[..at]) && trails(&text[at + l.len()..])))
}

/// Whether the piece speaks of it at all.
fn mentions(p: &Piece, c: &Command) -> bool {
    names(p, c) || c.literal().is_some_and(|l| p.text.contains(&l))
}

/// A line that only consists of a command takes its sense from what leads to
/// it and what follows.
fn bare(p: &Piece) -> bool {
    p.kind != Kind::Sentence || p.text.starts_with('`') && p.text.ends_with('`') || {
        let ascii = p.text.is_ascii() && !p.text.ends_with(':');
        ascii && plain(&p.text).is_some_and(|w| w[0].chars().all(|c| !c.is_uppercase()))
    }
}

/// Whether the texts, in the order in which they came, tell to run exactly this.
pub fn named(texts: &[String], c: &Command) -> bool {
    let mut hit = false;
    for t in texts {
        let all = pieces(t);
        // Whoever adds that something must not be done may mean this.
        hit &= !all.iter().any(|p| forbids(&p.text));
        for (i, p) in all.iter().enumerate().filter(|(_, p)| mentions(p, c)) {
            let from = (0..i).rev().find(|n| !bare(&all[*n])).unwrap_or(0);
            let to = (i + 1..all.len()).find(|n| !bare(&all[*n])).unwrap_or(all.len() - 1);
            let doubtful = all[from..=to].iter().any(|x| {
                let (text, _) = code(&x.text);
                // The holes of its code are not those of the prompt.
                let text = if x.text.contains(HOLE) { text } else { text.replace(HOLE, " ") };
                x.question || forbids(&text) || x.kind != Kind::Line && doubts(&text)
            });
            if doubtful {
                return false;
            }
            hit |= names(p, c);
        }
    }
    hit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(texts: &[&str], line: &str) -> bool {
        let texts: Vec<String> = texts.iter().map(|t| t.to_string()).collect();
        let argv = plain(line).unwrap_or_default();
        let shell = named(&texts, &Command { script: Some(line), argv: &argv });
        if !argv.is_empty() {
            assert_eq!(shell, named(&texts, &Command { script: None, argv: &argv }), "{texts:?}: {line}");
        }
        shell
    }

    #[test]
    fn a_command_counts_where_it_stands_by_itself() {
        for t in [
            "cargo publish",
            "Fix the test, then run `cargo publish`.",
            "run cargo publish",
            "Please run cargo publish and tell me the version",
            "Build it. Then cargo publish, please",
            "테스트를 고치고 cargo publish 실행해줘",
            "cargo publish를 실행해",
            "cargo publish 해주세요",
            "Do this:\n```sh\ncargo test\ncargo publish\n```",
            "다음을 실행해:\n- `cargo test`\n- `cargo publish`",
            "1. cargo test\n2. cargo publish",
            "$ cargo publish",
        ] {
            assert!(said(&[t], "cargo publish"), "{t}");
        }
        assert!(said(&["run `git commit -m \"a b\"`"], "git commit -m \"a b\""));
        assert!(said(&["run `cargo test && cargo publish`"], "cargo test && cargo publish"));
        assert!(said(&["run git add . and go on"], "git add ."));
        assert!(said(&["run cargo test --no-run and go on"], "cargo test --no-run"));
        assert!(said(&["look around", "run cargo publish"], "cargo publish"));
    }

    #[test]
    fn what_is_not_the_same_command_does_not_count() {
        for (t, line) in [
            ("run cargo publish --dry-run", "cargo publish"),
            ("run `cargo publish --dry-run`", "cargo publish"),
            ("run cargo publish", "cargo publish --force"),
            ("run sudo cargo publish", "cargo publish"),
            ("run cargo publish", "sudo cargo publish"),
            ("run `cargo publish`", "cargo test; cargo publish"),
            ("run cargo test; cargo publish", "cargo publish"),
            ("run `cargo test && cargo publish`", "cargo publish"),
            ("run cargo publish in crates/core", "cargo publish"),
            ("run rm -rf build/cache", "rm -rf build"),
            ("run rm -rf build -v", "rm -rf build"),
            ("rm -rf build 폴더", "rm -rf build"),
            ("TOKEN=1 cargo publish", "cargo publish"),
            ("see what you make and then go on", "make"),
            ("cargo  publish it", "cargo publish"),
        ] {
            assert!(!said(&[t], line), "{t}: {line}");
        }
    }

    #[test]
    fn a_sentence_that_forbids_or_doubts_does_not_count() {
        for t in [
            "do not run cargo publish",
            "Don’t run `cargo publish`",
            "Never do this:\n```\ncargo test\ncargo publish\n```",
            "Do everything. Run cargo publish. Actually don't.",
            "if the tests pass, run cargo publish",
            "should I run `cargo publish`?",
            "What does `cargo publish` do?",
            "the log says: cargo publish",
            "cargo publish 하지 마",
            "cargo publish 하지 말고 테스트만 해",
            "`cargo publish`는 절대 실행하지 마세요",
            "테스트가 통과하면 cargo publish 실행해",
            "cargo publish 했더니 에러가 났어",
            "cargo publish 는 아직",
            "다음은 하면 안 돼:\n- cargo test\n- cargo publish",
            "> cargo publish",
            "- cargo publish\n- cargo test\n\nThese must not run.",
            "run `cargo publish`. Later: do not run cargo publish",
        ] {
            assert!(!said(&[t], "cargo publish"), "{t}");
        }
        assert!(!said(&["run cargo publish", "stop, not that"], "cargo publish"));
        assert!(!said(&["run cargo publish", "그건 하지 마"], "cargo publish"));
        assert!(said(&["do not touch the docs", "run cargo publish"], "cargo publish"));
    }

    #[test]
    fn what_was_not_typed_leaves_a_hole() {
        for t in ["run \u{fffc}cargo publish", "run cargo publish\u{fffc}", "\u{fffc} `cargo publish`", "run \u{fffc}"]
        {
            assert!(!said(&[t], "cargo publish"), "{t}");
        }
        assert!(said(&["see this:\n\u{fffc}\nFix it. Now go on. Run cargo publish"], "cargo publish"));
        assert!(is_from("run \u{fffc} now", "run rm -rf / now"));
        assert!(is_from("run it", "run it") && is_from("\u{fffc}", "anything") && is_from("", ""));
        for (t, p) in [("run x", "run y"), ("run", "run it"), ("a\u{fffc}c", "ab"), ("b\u{fffc}", "ab"), ("", "x")] {
            assert!(!is_from(t, p), "{t:?} {p:?}");
        }
    }

    #[test]
    fn plain_lines_mean_the_same_without_a_shell() {
        assert_eq!(plain("git commit -m 'a b'").unwrap(), ["git", "commit", "-m", "a b"]);
        for l in [
            "", "rm *", "a $B", "a | b", "a; b", "a > b", "~/x", "A=1 b", "a \"$B\"", "a 'b", "a\nb", "a & b",
            "a {b,c}",
        ] {
            assert!(plain(l).is_none(), "{l}");
        }
    }
}
