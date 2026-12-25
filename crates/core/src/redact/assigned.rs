//! `name = value` where the name says that a secret follows.
//!
//! Source code uses the same words for types, calls and references, which say
//! where a secret comes from and not what it is. Those stay, so that the model
//! can work on such a file. Everything that is not clearly one of them is
//! hidden, and so are texts in quotes further on in the same expression.
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

const SENSITIVE: &str =
    r"password|passwd|secret|api[_\-]?key|access[_\-]?key|auth[_\-]?token|access[_\-]?token|private[_\-]?key";
/// Shorter values are left alone, as they are more often something else.
const SHORTEST: usize = 4;
/// How far an expression is followed.
const FAR: usize = 2000;

fn re(s: &str) -> Regex {
    Regex::new(s).expect("static pattern")
}
static NAME: LazyLock<Regex> =
    LazyLock::new(|| re(&format!(r#"(?i)\b([a-z0-9_\-]*(?:{SENSITIVE}))((?:\\*["'])?\s*)(:=|=>|={{1,3}}|:)(\s*)"#)));
static SAYS_SO: LazyLock<Regex> = LazyLock::new(|| re(&format!("(?i){SENSITIVE}")));
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"(?x) ^(?: \$\{{\{{ [^}}\n]* \}}\}} | \{{\{{ [^}}\n]* \}}\}} | \$\{{ [A-Za-z_]\w* (?: :?\? [^}}\n]* )? \}}
          | \$env:\w+ | \$[A-Z]+ (?: _[A-Z0-9_]* )? | \$[a-z_]* (?i:{SENSITIVE}) | \{{ [A-Za-z_.]* (?i:{SENSITIVE}) \}}
          | %[A-Z][A-Z0-9_]*% | %s | env:[A-Z_][A-Z0-9_]* )"
    ))
});
static WITH_DEFAULT: LazyLock<Regex> = LazyLock::new(|| re(r"^\$\{[A-Za-z_]\w*:?[-=+]([^}\n]*)\}"));
static NOTHING: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:null|NULL|None|nil|undefined|true|false|True|False)\b"));
static BEFORE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:[&*!]+(?:'[a-z_]+\s+)?)?(?:mut\s+)?((?:await|new|impl|dyn)\s+)?"));
static PATH: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z_]\w*(?:(?:::|\?\.|->|\.)[A-Za-z_]\w*)*"));
static WORDS: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z_]+(?:(?:::|\?\.|->|\.)[A-Za-z_]+)*$"));
static TYPE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:String|string|str|bool|boolean|Boolean|int|integer|bytes|Bytes|any|Any|unknown|object)$")
});
/// Such as `SecretString` or `ApiKey`.
static TYPE_OF_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:[A-Z][a-z]+)*(?:Secret|Key|Password|Token|Credential|String|Bytes|Hash)(?:[A-Z][a-z]+)*$")
});
static ROOT: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^(?:self|this|process|os|env|ENV|config|cfg|settings|args|opts|options|ctx|req|request|props|params|secrets|state)(?:\W)",
    )
});
/// Their first argument names something.
static LOOKS_UP: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|_)(?:get|getenv|var|var_os|env|environ|read|load|fetch|find|prompt|ask|input|require|option|arg|expect|context|lookup|param|header|field)\w*!?$",
    )
});

/// The parts of a text that hold such values, in order and apart.
pub fn values(text: &str) -> Vec<Range<usize>> {
    let mut all = vec![];
    let mut from = 0;
    while let Some(c) = NAME.captures_at(text, from) {
        from = c.get(0).map_or(text.len(), |m| m.end());
        let part = |i: usize| c.get(i).map_or("", |m| m.as_str());
        let quote = c.get(0).and_then(|m| text[..m.start()].chars().next_back()).filter(|q| "\"'`".contains(*q));
        let at = Assignment { name: part(1), before: part(2), op: part(3), after: part(4), quote };
        at.hidden(text, from, &mut all);
        // The name in it has been dealt with.
        from += WITH_DEFAULT.find(&text[from..]).map_or(0, |m| m.end());
    }
    all.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = vec![];
    for r in all {
        match out.last_mut() {
            Some(o) if r.start <= o.end => o.end = o.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// Whether a text names a place and holds no value.
pub fn is_reference(s: &str) -> bool {
    REFERENCE.find(s).is_some_and(|m| m.end() == s.len())
}

struct Assignment<'a> {
    name: &'a str,
    before: &'a str,
    op: &'a str,
    after: &'a str,
    /// What stands before the name, if it is a quote.
    quote: Option<char>,
}

impl Assignment<'_> {
    fn hidden(&self, text: &str, at: usize, out: &mut Vec<Range<usize>>) {
        let rest = &text[at..];
        // As in `.env` files and shells, where nothing is code.
        let env = self.op == "=" && self.before.is_empty() && !self.name.contains(|c: char| c.is_lowercase());
        if env && self.after.contains('\n') {
            return;
        }
        let env = env && self.after.is_empty();
        // On the next line there may be another name.
        if self.after.contains('\n') && rest.split_whitespace().next().is_some_and(|w| w.ends_with(':')) {
            return;
        }
        if let Some(l) = Literal::at(rest) {
            let end = l.end;
            hide_text(rest, at, &l, out);
            let next = rest[end..].trim_start_matches([' ', '\t']);
            if next.starts_with(['+', '.', '|', '?']) {
                expression(text, at + end, out);
            }
            return;
        }
        if let Some(q) = rest.chars().next().filter(|c| "\"'".contains(*c)) {
            // It was cut off, or is no text: to the end of the line.
            let line = rest.split('\n').next().unwrap_or("");
            push(at + q.len_utf8()..at + line.trim_end().len(), out);
            return;
        }
        if let Some(c) = WITH_DEFAULT.captures(rest) {
            if let Some(d) = c.get(1).filter(|d| !is_reference(d.as_str())) {
                push(at + d.start()..at + d.end(), out);
            }
            return;
        }
        if let Some(inner) = rest.strip_prefix("$(") {
            let said = ["echo", "printf"].iter().any(|w| inner.trim_start().starts_with(w));
            match closing(rest, 1) {
                Some(end) if !said => expression_until(text, at + 1, at + end + 1, out),
                Some(end) => push(at..at + end + 1, out),
                None => push(at..at + rest.find('\n').unwrap_or(rest.len()), out),
            }
            return;
        }
        let ends = |s: &str| s.chars().next().is_none_or(|c| c.is_whitespace() || "\"'`,;&)}]@/:\\|<".contains(c));
        if REFERENCE.find(rest).is_some_and(|m| ends(&rest[m.end()..])) {
            return;
        }
        if NOTHING.find(rest).is_some_and(|m| ends(&rest[m.end()..])) {
            return;
        }
        if env {
            let word = rest.split(|c: char| c.is_whitespace() || Some(c) == self.quote).next().unwrap_or("");
            push(at..at + word.trim_end_matches(['"', '\'', '`']).len(), out);
            return;
        }
        if self.is_code(rest) {
            expression(text, at, out);
        } else if matches!(self.op, "=" | ":") {
            // Compared with something, or in a language where this is code.
            let word = rest.split(|c: char| c.is_whitespace() || "\"',;&".contains(c)).next().unwrap_or("");
            push(at..at + word.len(), out);
        }
    }

    /// Whether what follows is clearly a type, a call or the name of a variable.
    fn is_code(&self, rest: &str) -> bool {
        let Some(b) = BEFORE.captures(rest) else { return false };
        let word = b.get(1).map_or("", |m| m.as_str()).trim_end();
        let rest = &rest[b.get(0).map_or(0, |m| m.end())..];
        let Some(path) = PATH.find(rest).map(|m| m.as_str()) else { return false };
        let tail = &rest[path.len()..];
        let next = tail.trim_start_matches([' ', '\t']).chars().next().unwrap_or('\n');
        let apart = !(self.op == "=" && self.before.is_empty() && self.after.is_empty());
        let digits = path.contains(|c: char| c.is_ascii_digit());
        let says_so = SAYS_SO.is_match(path);
        let compound = path.contains(['_', '.', ':', '>']) || says_so;

        let open = tail.strip_prefix('!').unwrap_or(tail);
        if open.starts_with("::<") || open.starts_with('<') && path.starts_with(char::is_uppercase) {
            return !digits;
        }
        if open.starts_with(['(', '[']) {
            if digits && !path.contains("::") {
                return false;
            }
            let Some(end) = closing(open, 0) else {
                // The call goes on where this text ends.
                return compound && open[1..].trim().is_empty();
            };
            let args = open[1..end].trim();
            let follows = open[end + 1..].chars().next().unwrap_or('\n');
            if !(follows.is_whitespace() || ",;)?.]}\"'`:".contains(follows)) {
                return false;
            }
            return compound
                || args.is_empty()
                || args.starts_with(['"', '\''])
                || word == "new"
                || WORDS.is_match(args) && (SAYS_SO.is_match(args) || ",;)?.".contains(follows))
                || TYPE.is_match(args);
        }
        // A word with something else behind it is no name.
        if !(tail.is_empty() || tail.starts_with(|c: char| c.is_whitespace() || ",;)?}]|".contains(c))) {
            return false;
        }
        if matches!(word, "await" | "impl" | "dyn") || TYPE.is_match(path) && self.op == ":" {
            return true;
        }
        if digits {
            return false;
        }
        if path.contains(['.', ':', '>']) {
            let known = ROOT.is_match(path) || says_so;
            return match (apart, next) {
                (true, ';') if self.op == "=" => true,
                (true, '}' | '?') => true,
                (true, _) => known,
                (false, ',' | ')' | '\n') => known,
                (false, _) => false,
            };
        }
        if self.op == ":" && TYPE_OF_SECRET.is_match(path) && (path.matches(char::is_uppercase).count() > 1) {
            return true;
        }
        says_so
            && match apart {
                true => ",;)}?{|".contains(next) || self.op == "=" && next == '\n',
                false => ",)".contains(next),
            }
    }
}

fn push(r: Range<usize>, out: &mut Vec<Range<usize>>) {
    if r.end >= r.start + SHORTEST {
        out.push(r);
    }
}

fn hide_text(rest: &str, at: usize, l: &Literal, out: &mut Vec<Range<usize>>) {
    if !is_reference(&rest[l.inner.clone()]) {
        push(at + l.inner.start..at + l.inner.end, out);
    }
}

/// A text in quotes, with its place in the string that begins with it.
struct Literal {
    inner: Range<usize>,
    end: usize,
}
impl Literal {
    /// `"…"`, also as `b"…"`, `r#"…"#`, `"""…"""` or `\"…\"` inside of another one.
    fn at(s: &str) -> Option<Self> {
        let letters = s.bytes().take(3).take_while(u8::is_ascii_alphabetic).count();
        let marks = s[letters..].bytes().take_while(|b| *b == b'#').count();
        let escapes = s[letters + marks..].bytes().take_while(|b| *b == b'\\').count();
        let start = letters + marks + escapes;
        let quote = s[start..].chars().next().filter(|c| "\"'`".contains(*c))?;
        if letters > 2 || letters + escapes > 0 && quote == '`' {
            return None;
        }
        let body = start + 1;
        let three = quote.to_string().repeat(3);
        if escapes == 0 && s[start..].starts_with(&three) {
            let inner = start + 3..start + 3 + s[start + 3..].find(&three)?;
            return Some(Self { end: inner.end + 3, inner });
        }
        let mut before = 0;
        for (i, b) in s[body..].bytes().enumerate() {
            match b {
                b'\\' => {
                    before += 1;
                    continue;
                }
                b'\n' if quote != '`' && marks == 0 => return None,
                b if b == quote as u8 && (if escapes == 0 { before % 2 == 0 } else { before == escapes }) => {
                    return Some(Self { inner: body..body + i - escapes, end: body + i + 1 });
                }
                _ => {}
            }
            before = 0;
        }
        None
    }
}

/// Where the bracket at `open` is closed again.
fn closing(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = open;
    while i < s.len().min(open + FAR) {
        let b = s.as_bytes()[i];
        match b {
            b'"' | b'\'' => {
                if let Some(l) = Literal::at(&s[i..]) {
                    i += l.end;
                    continue;
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Hide texts in quotes up to the end of an expression, but not names of what
/// is looked up.
fn expression(text: &str, at: usize, out: &mut Vec<Range<usize>>) {
    expression_until(text, at, text.len(), out);
}
fn expression_until(text: &str, at: usize, end: usize, out: &mut Vec<Range<usize>>) {
    let b = text.as_bytes();
    // For each open bracket, whether its first argument is a name.
    let mut open: Vec<bool> = vec![];
    let mut i = at;
    while i < end.min(at + FAR) {
        match b[i] {
            b'"' | b'\'' | b'`' => {
                if let Some(l) = Literal::at(&text[i..]) {
                    if open.last() != Some(&true) {
                        hide_text(&text[i..], i, &l, out);
                    }
                    i += l.end;
                    continue;
                }
            }
            b'(' | b'[' => {
                let word =
                    text[at..i].rsplit(|c: char| !(c.is_alphanumeric() || "_!".contains(c))).next().unwrap_or("");
                open.push(if b[i] == b'[' { !word.is_empty() } else { LOOKS_UP.is_match(word) });
            }
            b'{' if open.is_empty() => return,
            b'{' => open.push(false),
            b')' | b']' | b'}' => {
                if open.pop().is_none() {
                    return;
                }
            }
            b',' | b';' if open.is_empty() => return,
            b',' => {
                if let Some(first) = open.last_mut() {
                    *first = false;
                }
            }
            b'\n' if open.is_empty() => {
                let goes_on = text[i..].trim_start().starts_with(['.', '|', '?', '+']);
                if !goes_on && !text[at..i].trim_end().ends_with(['=', '|', '?', '+']) {
                    return;
                }
            }
            _ => {}
        }
        i += 1;
    }
}
