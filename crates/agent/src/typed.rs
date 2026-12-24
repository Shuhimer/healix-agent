//! Whether a person told to run a command in what they typed. It knows a few
//! forms of such an order. Everything else is asked about.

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
        !piece.is_empty()
            && (self.script.is_some_and(|s| s.trim() == piece)
                || !self.argv.is_empty() && plain(piece).as_deref() == Some(self.argv))
    }
    /// Its words, if it can stand in a sentence as it is. A single one could be
    /// any word.
    fn words(&self) -> Vec<String> {
        let argv = match self.script {
            Some(s) => plain(s).unwrap_or_default(),
            None => self.argv.to_vec(),
        };
        let clear = argv.len() > 1 && plain(&argv.join(" ")).as_ref() == Some(&argv);
        if clear { argv } else { vec![] }
    }
}

/// A sentence or a line of its own, or a block of code.
struct Piece {
    code: bool,
    text: String,
    /// It ended with a full stop, so that the next one is not a part of it.
    ended: bool,
}

/// Nothing if the text ends within a block of code.
fn pieces(text: &str) -> Option<Vec<Piece>> {
    let mut out = vec![];
    let mut fence: Option<Vec<&str>> = None;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with("```") {
            match fence.take() {
                Some(b) => out.push(Piece { code: true, text: b.join("\n"), ended: true }),
                None => fence = Some(vec![]),
            }
            continue;
        }
        if let Some(b) = &mut fence {
            b.push(line);
            continue;
        }
        let digits = l.trim_start_matches(|c: char| c.is_ascii_digit());
        let numbered = (digits.len() < l.len()).then(|| digits.strip_prefix(". ")).flatten();
        let l = ["- ", "* "].iter().find_map(|m| l.strip_prefix(m)).or(numbered).unwrap_or(l);
        let mut add = |text: &str, ended| {
            if !text.trim().is_empty() {
                out.push(Piece { code: false, text: text.trim().into(), ended });
            }
        };
        let (mut from, mut code) = (0, false);
        let mut it = l.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            code ^= c == '`';
            let last = it.peek().is_none_or(|n| n.1.is_whitespace());
            let word = l[..i].chars().next_back().is_some_and(|b| !b.is_whitespace());
            if matches!(c, '.' | '!') && last && word && !code {
                add(&l[from..i], true);
                from = i + 1;
            }
        }
        add(&l[from..], false);
    }
    fence.is_none().then_some(out)
}

#[derive(PartialEq, Clone, Debug)]
enum Token {
    /// The command in question.
    This,
    /// Other code.
    Code(String),
    Word(String),
}

/// Nothing if the backticks do not fit.
fn tokens(text: &str, c: &Command) -> Option<Vec<Token>> {
    let parts: Vec<&str> = text.split('`').collect();
    if parts.len().is_multiple_of(2) {
        return None;
    }
    let (name, mut out) = (c.words(), vec![]);
    for (n, part) in parts.into_iter().enumerate() {
        if n % 2 == 1 {
            out.push(if c.is(part) { Token::This } else { Token::Code(part.into()) });
            continue;
        }
        let words: Vec<&str> = part.split_whitespace().collect();
        let mut i = 0;
        while i < words.len() {
            // In Korean the last word can carry a particle.
            let here = words.get(i..i + name.len()).filter(|_| !name.is_empty()).and_then(|w| {
                let (last, first) = w.split_last()?;
                let (end, most) = name.split_last()?;
                let rest = last.strip_prefix(end.as_str())?;
                (first == most && ["", "을", "를"].contains(&rest)).then_some(rest)
            });
            match here {
                Some(rest) => {
                    out.push(Token::This);
                    if !rest.is_empty() {
                        out.push(Token::Word(rest.into()));
                    }
                    i += name.len();
                }
                None => {
                    out.push(Token::Word(words[i].into()));
                    i += 1;
                }
            }
        }
    }
    Some(out)
}

/// Words that forbid, put off, doubt or set a condition, or that speak of a
/// text rather than of work.
#[rustfmt::skip]
const HOLDS_EN: &[&str] = &[
    "not", "dont", "never", "no", "nope", "nor", "none", "nothing", "without", "avoid", "except", "instead", "stop",
    "cannot", "cant", "wont", "shouldnt", "mustnt", "didnt", "doesnt", "isnt", "wouldnt", "skip", "forbid", "forbidden",
    "prohibit", "prohibited", "refuse", "refrain", "abstain", "rather", "cancel", "abort", "block", "blocked", "deny",
    "denied", "decline", "prevent", "disallow", "disallowed", "veto", "against", "off", "undo", "revert", "ignore",
    "disregard", "forget", "scratch", "leave", "keep", "untouched", "wait", "hold", "pause", "postpone", "delay", "defer",
    "yet", "still", "until", "till", "before", "after", "afterwards", "later", "soon", "eventually", "someday", "tomorrow",
    "tonight", "today", "week", "month", "once", "when", "whenever", "while", "first", "if", "unless", "whether", "case",
    "provided", "assuming", "assume", "suppose", "supposed", "imagine", "pretend", "hypothetically", "otherwise", "else",
    "only", "but", "though", "although", "however", "actually", "oops", "ok", "okay", "approval", "approve", "approved",
    "approves", "permission", "allowed", "consent", "confirm", "confirms", "confirmation", "agree", "agreed", "ask", "asks",
    "check", "review", "careful", "carefully", "would", "could", "should", "might", "may", "maybe", "perhaps", "probably",
    "unsure", "sure", "i", "i'll", "i'm", "i'd", "i've", "me", "my", "we", "we'll", "us", "why", "what", "how", "which",
    "dangerous", "danger", "risky", "unsafe", "wrong", "mistake", "bad", "dry", "simulate", "tried", "ran", "said", "says",
    "wrote", "writes", "example", "examples", "translate", "translation", "proofread", "rephrase", "reword", "rewrite",
    "paraphrase", "sentence", "sentences", "paragraph", "phrase", "wording", "text", "quote", "quoted", "quotes",
    "spelling", "grammar", "summarize", "summarise", "explain", "describe", "mean", "means", "readme", "docs",
    "documentation", "comment", "comments", "story", "joke", "kidding",
];
#[rustfmt::skip]
const HOLDS_KO: &[&str] = &[
    "말고", "말아", "말 것", "말것", "말라", "말자", "말기", "마라", "마세", "마시", "마십", "지 마", "지마", "지 말", "지말", "않",
    "안 ", "안돼", "안되", "안됨", "못", "금지", "금하", "없", "대신", "제외", "빼고", "절대", "멈", "중단", "중지", "취소", "그만",
    "보류", "삼가", "자제", "피해", "피하", "거부", "반대", "막아", "무시", "잊", "아니", "아냐", "하지만", "지만", "그런데", "근데",
    "아직", "나중", "이따", "내일", "다음에", "다음 주", "기다", "대기", "잠깐", "잠시", "미루", "미뤄", "연기", "까지", "때", "전에",
    "이후", "후에", "먼저", "우선", "일단", "만약", "만일", "경우", "혹시", "가정", "거든", "다면", "승인", "허락", "허가", "동의",
    "확인", "검토", "조심", "주의", "위험", "물어", "묻", "내가", "제가", "나한테", "나에게", "저한테", "저에게", "왜", "뭐", "무엇",
    "어떻", "어떤", "실수", "잘못", "했더니", "했는데", "라고", "라는", "예를", "예시", "예제", "번역", "문장", "문구", "문단", "교정",
    "다듬", "요약", "설명", "의미", "뜻", "문서", "주석", "인용", "농담",
];

/// Whether something in this text can hold back what it tells to do. `own`
/// are words of a command, whose options do not count.
fn holds(s: &str, own: bool) -> bool {
    let s = s.to_lowercase().replace('’', "'");
    let mut words = s.split_whitespace().filter(|w| !own || !w.starts_with('-')).flat_map(|w| {
        // A condition in Korean.
        let w = w.trim_matches(|c: char| !c.is_alphanumeric());
        std::iter::once(w).chain(w.split(|c: char| !c.is_alphanumeric() && c != '\''))
    });
    words.any(|w| HOLDS_EN.contains(&w) || w.ends_with("n't") || w.ends_with('면') && w.chars().count() > 1)
        || HOLDS_KO.iter().any(|k| format!("{s} ").contains(k))
}

/// Whether a word is one that is looked through for what holds back. Quotation
/// marks, brackets, questions and other writing are not.
fn clear(w: &str) -> bool {
    !w.contains("..")
        && !w.starts_with('\'')
        && !w.ends_with('\'')
        && w.chars().all(|c| c.is_ascii_alphanumeric() || ('가'..='힣').contains(&c) || ".,!-_/'’".contains(c))
}

/// Takes the longest of these from the front.
fn eat(t: &mut &[Token], forms: &[&str]) -> bool {
    let fits = |f: &str| {
        let words: Vec<&str> = f.split(' ').collect();
        let same = |(t, w): (&Token, &&str)| matches!(t, Token::Word(x) if x.to_lowercase() == **w);
        (t.len() >= words.len() && t.iter().zip(&words).all(same)).then_some(words.len())
    };
    let n = forms.iter().filter_map(|f| fits(f)).max();
    *t = &t[n.unwrap_or(0)..];
    n.is_some()
}
fn command(t: &mut &[Token]) -> bool {
    let is = matches!(t.first(), Some(Token::This | Token::Code(_)));
    *t = &t[usize::from(is)..];
    is
}

const KO_DO: &[&str] = &[
    "실행해",
    "실행해줘",
    "실행해 줘",
    "실행 해줘",
    "실행해라",
    "실행해주세요",
    "실행해 주세요",
    "실행하세요",
    "돌려",
    "돌려줘",
    "돌려 줘",
    "돌려주세요",
    "돌려 주세요",
    "해줘",
    "해주세요",
];

/// Whether all of it tells to run commands, and nothing else.
fn order(mut t: &[Token]) -> bool {
    let t = &mut t;
    let begins = *t;
    while eat(t, &["please", "now", "just"]) {}
    if eat(t, &["run", "execute"]) {
        loop {
            if !command(t) {
                return false;
            }
            if !eat(t, &["and run", "and execute", "then run", "then execute", "and then run", "and then execute"]) {
                break;
            }
        }
        while eat(t, &["please", "now"]) {}
        return t.is_empty();
    }
    *t = begins;
    eat(t, &["그리고"]);
    loop {
        eat(t, &["이제", "지금", "바로"]);
        if !command(t) {
            return false;
        }
        eat(t, &["을", "를", "명령을", "명령어를"]);
        eat(t, &["좀", "지금", "바로", "한번", "한 번"]);
        if eat(t, &["실행하고", "돌리고", "실행하고 그리고"]) {
            continue;
        }
        if !eat(t, KO_DO) {
            return false;
        }
        if !eat(t, &["그리고"]) {
            return t.is_empty();
        }
    }
}

/// Whether it tells to run what comes next.
fn lead(p: &Piece) -> bool {
    let Some(text) = p.text.strip_suffix(':').filter(|_| !p.code) else { return false };
    let all: Vec<Token> = text.split_whitespace().map(|w| Token::Word(w.into())).collect();
    let mut t = all.as_slice();
    while eat(&mut t, &["please", "now", "just"]) {}
    if eat(&mut t, &["run", "execute"]) {
        eat(&mut t, &["this", "this command", "the following", "the following command"]);
        return t.is_empty();
    }
    eat(
        &mut t,
        &[
            "다음",
            "다음을",
            "다음 명령을",
            "다음 명령어를",
            "아래",
            "아래를",
            "아래 명령을",
            "이것을",
            "이걸",
            "이 명령을",
        ],
    ) && {
        eat(&mut t, &["좀", "지금", "바로"]);
        eat(&mut t, KO_DO)
    } && t.is_empty()
}

/// Whether this text tells to run the command. Nothing if something in it may
/// hold back any order.
fn told(text: &str, c: &Command) -> Option<bool> {
    if c.is(text) {
        return Some(true);
    }
    let all = pieces(text)?;
    let mut read = vec![];
    for p in &all {
        let leads = lead(p);
        let t = match p.code {
            true if c.is(&p.text) => vec![Token::This],
            true => vec![Token::Code(p.text.clone())],
            false => tokens(p.text.strip_suffix(':').filter(|_| leads).unwrap_or(&p.text), c)?,
        };
        let prose: Vec<&str> =
            t.iter().filter_map(|t| if let Token::Word(w) = t { Some(w.as_str()) } else { None }).collect();
        let code = t.iter().any(|t| matches!(t, Token::Code(x) if holds(x, true)));
        if code || !prose.iter().all(|w| clear(w)) || holds(&prose.join(" "), false) {
            return None;
        }
        read.push((leads, !p.code && !leads && order(&t), t));
    }
    let alone = |i: usize| read.get(i).is_some_and(|r| r.2 == [Token::This]);
    if all.len() == 1 && alone(0) {
        return Some(true);
    }
    let begins = |i: usize| read.get(i).is_none_or(|r| r.0 || r.1);
    // What is not ended may go on in the next line.
    let after = |i: usize| i == 0 || all[i - 1].ended || read[i - 1].1;
    Some((0..all.len()).filter(|i| after(*i)).any(|i| match read[i] {
        (true, ..) => alone(i + 1) && begins(i + 2),
        (_, true, _) => read[i].2.contains(&Token::This) && (all[i].ended || begins(i + 1)),
        _ => false,
    }))
}

/// Whether the texts, which are all that was said in a piece of work, tell to
/// run exactly this, and nothing in any of them could hold it back.
pub fn named(texts: &[String], c: &Command) -> bool {
    let all: Option<Vec<bool>> = texts.iter().map(|t| told(t, c)).collect();
    all.is_some_and(|v| v.contains(&true))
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
    fn an_order_to_run_it_counts() {
        for t in [
            "cargo publish",
            "`cargo publish`",
            "$ cargo publish",
            "```sh\ncargo publish\n```",
            "run cargo publish",
            "Please run `cargo publish` now.",
            "Execute `cargo publish`!",
            "Fix the tests. Run `cargo publish`.",
            "Fix the tests.\n\n- run `cargo publish`",
            "run `cargo test` and run `cargo publish`",
            "run `cargo test` and then run `cargo publish`",
            "run `cargo test`\nrun `cargo publish`",
            "Run this:\n```sh\ncargo publish\n```",
            "Fix it.\nRun the following command:\n\n    cargo publish",
            "Run:\n- `cargo publish`\n\nPlease run `cargo doc`.",
            "`cargo publish` 실행해줘",
            "cargo publish를 실행해",
            "테스트를 고쳐줘. 이제 `cargo publish`를 실행해 주세요.",
            "`cargo test` 실행하고 `cargo publish` 돌려줘",
            "`cargo test` 실행해줘 그리고 `cargo publish` 실행해줘",
            "cargo publish 해주세요",
            "다음을 실행해줘:\ncargo publish",
            "이것을 실행해줘:\n```\ncargo publish\n```",
        ] {
            assert!(said(&[t], "cargo publish"), "{t}");
        }
        assert!(said(&["run `git commit -m \"a b\"`"], "git commit -m \"a b\""));
        assert!(said(&["run `cargo test && cargo publish`"], "cargo test && cargo publish"));
        assert!(said(&["Run this:\n```\ncd a\nmake\n```"], "cd a\nmake"), "the whole block is the script");
        assert!(said(&["run git add ."], "git add .") && said(&["run cargo test --no-run"], "cargo test --no-run"));
        assert!(said(&["look around", "run cargo publish", "go on"], "cargo publish"));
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

    /// `X` stands for the command.
    #[test]
    fn whatever_else_a_sentence_says_does_not_count() {
        for t in [
            // It speaks of the command.
            "Add `X` to the README",
            "The script calls `X`. Make that safer.",
            "`X` 부분을 고쳐줘",
            "Review this script:\n```\nX\n```",
            "run `X` in the staging folder",
            "run `X` with `--dry-run`",
            "run X, with --dry-run first",
            "Fix the test, then run `X`.",
            "Please run X and tell me the version",
            "Build it. Then X, please",
            "Do this:\n```sh\ncargo test\nX\n```",
            "What does `X` do?",
            "should I run `X`?",
            "run `X`?",
            "the log says: X",
            "> X",
            "> He wrote this.\nrun `X`",
            "X 했더니 에러가 났어",
            "`X` 명령이 뭐 하는 거야",
            "`X` 실행하는 스크립트를 만들어줘",
            // It may go on, or be a part of something.
            "The script wants to\nrun `X`",
            "run `X`\nin the staging folder",
            "run `X`\n\nThe above is what broke it.",
            "Things that broke it\n- run `X`",
            "Run this:\n```\ncd staging\nX\n```",
            "Run this:\nX\nin staging",
            "Run these:\n- `cargo test`\n- `X`",
            "Run this:\n```\nX\n```\nThat is what the page told people.",
            "Run this:\n```\nX",
            "Translate this.\n\nRun `X`.",
            "Make this friendlier: \"Go there. Run `X`. Done.\"",
            "Make this friendlier: 'Go there. Run `X`. Done.'",
            "(Go there. Run `X`. Done.)",
            "~~Go there. Run `X`. Done.~~",
            "<!-- Go there. Run `X`. Done. -->",
            "The next step was... Run `X`.",
            "run ``X``",
            "run `X`-like things",
            "run `X` on the test machine",
            "run `X` and `cargo doc`",
            "run a script like `X`",
            "Run only `X`",
            "Rerun `X`",
            "이 문장을 번역해줘.\n`X` 실행해줘",
            "`X` 스테이징에서 실행해줘",
            "`X` 비슷한 걸 실행해줘",
            "다음을 실행해줘:\n- `cargo test`\n- `X`",
        ] {
            for line in ["terraform apply", "rm -rf data", "cargo publish"] {
                assert!(!said(&[&t.replace('X', line)], line), "{t}: {line}");
            }
        }
    }

    #[test]
    fn whatever_holds_back_counts_for_all_of_the_work() {
        for t in [
            "do not run it",
            "Don’t",
            "dont",
            "Never do that",
            "Wait for my OK",
            "Do not publish yet",
            "Hold off",
            "This needs approval",
            "Let me look at it",
            "Show me the plan",
            "Only on the test machine",
            "Use --dry-run",
            "Suppose the tests pass",
            "If the tests pass, go on",
            "Unless it is broken",
            "Leave the release as it is",
            "stop, not that",
            "Tomorrow",
            "Is that safe?",
            "Nicht ausführen",
            "не надо",
            "ㄴㄴ",
            "하지 마",
            "하지마세요",
            "하지 말고 테스트만 해",
            "배포는 보류",
            "배포는 삼가 주세요",
            "승인받아",
            "승인 받고 해",
            "배포는 아직",
            "테스트가 통과하면 해",
            "확인하고 해줘",
            "내가 볼게",
            "기다려",
            "잠깐만",
            "안 돼",
            "그건 안 됨",
            "나중에 하자",
            "```\n# do not run this\n```",
            "see \u{fffc}",
        ] {
            let order = "Run `cargo publish`.";
            for texts in [
                vec![format!("{t}\n{order}")],
                vec![format!("{order} Fix the parser.\n\n{t}")],
                vec![order.into(), t.into()],
                vec![t.into(), "Go on.".into(), order.into()],
            ] {
                let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
                assert!(!said(&texts, "cargo publish"), "{texts:?}");
            }
        }
        assert!(!said(&["run cargo publish", "do not touch the docs"], "cargo publish"));
        for t in [
            "`cargo publish`는 절대 실행하지 마세요",
            "cargo publish 하지 말고 테스트만 해",
            "- cargo publish\n\nThis must not run.",
        ] {
            assert!(!said(&[t], "cargo publish"), "{t}");
        }
    }

    #[test]
    fn what_was_not_typed_leaves_a_hole() {
        for t in [
            "run \u{fffc}cargo publish",
            "run cargo publish\u{fffc}",
            "\u{fffc} `cargo publish`",
            "run \u{fffc}",
            "see this.\n\u{fffc}\nFix it. Run cargo publish",
        ] {
            assert!(!said(&[t], "cargo publish"), "{t}");
        }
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
