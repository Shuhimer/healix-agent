//! `name = value` where the name says that a secret follows.
//!
//! Source code uses the same words for types, calls and references, which say
//! where a secret comes from and not what it is. Those stay, so that the model
//! can work on such a file. Everything that is not clearly one of them is
//! hidden, and so are texts in quotes further on in the same expression.
use regex::Regex;
use std::cell::Cell;
use std::ops::Range;
use std::sync::LazyLock;

// Match the complete name before deciding whether its value needs inspection.
// The preview must stop before seeing the value, including for ambiguous keys.
pub(super) const SENSITIVE: &str = r"password|passwd|secret|secret[_\-]?key|api[_\-]?key|access[_\-]?key|auth[_\-]?token|access[_\-]?token|private[_\-]?key|service[_\-]?key|authorization|(?:\b|[_-])(?:token|credentials?)|(?-i:T)oken|(?-i:C)redentials?";
pub(super) const EXTRA: &str =
    r"passphrase|[_-]pass|stripe_key|encryption_key|(?-i:\bTOKEN_[A-Z0-9_]+|\b[A-Z][A-Z0-9_]*_KEY)";
static SENSITIVE_NAME: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"(?i)(?:{SENSITIVE})\z")));
static EXTRA_NAME: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"(?i)(?:{EXTRA})\z")));

enum Rule {
    Keep,
    Hide,
    Inspect,
}

fn rule(name: &str) -> Rule {
    if SENSITIVE_NAME.is_match(name) {
        return Rule::Hide;
    }
    if !EXTRA_NAME.is_match(name)
        || matches!(name, "TOKEN_COUNT" | "TOKEN_LIMIT" | "TOKEN_BUDGET" | "TOKEN_USAGE" | "TOKEN_TYPE")
        || ["PRIMARY_KEY", "FOREIGN_KEY", "SORT_KEY", "PUBLIC_KEY"]
            .iter()
            .any(|key| name.strip_suffix(key).is_some_and(|p| p.is_empty() || p.ends_with('_')))
    {
        return Rule::Keep;
    }
    if name.ends_with("_KEY") && !name.ends_with("STRIPE_KEY") && !name.ends_with("ENCRYPTION_KEY") {
        Rule::Inspect
    } else {
        Rule::Hide
    }
}

// An arbitrary NAME_KEY can be a normal field identifier. Require at least
// twelve characters including letters and digits, or a long mixed-case key.
fn opaque(value: &str) -> bool {
    if value.len() < 12 || value.contains(char::is_whitespace) {
        return false;
    }
    let bytes = value.as_bytes();
    (bytes.iter().any(u8::is_ascii_digit) && bytes.iter().any(u8::is_ascii_alphabetic))
        || (bytes.len() >= 24 && bytes.iter().any(u8::is_ascii_lowercase) && bytes.iter().any(u8::is_ascii_uppercase))
}

// JSON historically also protects longer field names such as password_hash.
// Preserve that additional coverage without treating source identifiers as assignments.
pub(super) fn sensitive_field(name: &str, value: &str) -> bool {
    static EMBEDDED: LazyLock<Regex> =
        LazyLock::new(|| re("(?i)password|secret|api_key|apikey|authorization|access_token"));
    if EMBEDDED.is_match(name) || SENSITIVE_NAME.is_match(name) {
        return true;
    }
    match rule(name) {
        Rule::Keep => false,
        Rule::Hide => !is_reference(value),
        Rule::Inspect => !is_reference(value) && opaque(value),
    }
}

/// Shorter values are left alone, as they are more often something else.
const SHORTEST: usize = 4;
/// How far an expression is followed.
const FAR: usize = 2000;

/// How far the line before a name is looked at.
const LEAD: usize = 200;

/// What may still be looked at. Text comes from anybody, and some of it would
/// have the rest of a line read again for each of its names.
struct Work(Cell<usize>);
impl Work {
    fn spend(&self, n: usize) {
        self.0.set(self.0.get().saturating_sub(n));
    }
    fn over(&self) -> bool {
        self.0.get() == 0
    }
}

/// The beginning of a text, at most this long.
fn near(s: &str, most: usize) -> &str {
    &s[..s.floor_char_boundary(most)]
}

fn re(s: &str) -> Regex {
    Regex::new(s).expect("static pattern")
}
static NAME: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(r#"(?i)\b([a-z0-9_\-]*(?:{SENSITIVE}|{EXTRA}))((?:\\*["'])?\s*)(:=|=>|={{1,3}}|:)(\s*)"#))
});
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
static KNOWN_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^(?:Secret(?:String|Str|Vec|Box|Bytes|Key|Value)|ApiKey|(?:Api|Access|Auth)Token|Password(?:Hash|Field|Input))$",
    )
});
static TYPE_OF_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:[A-Z][a-z]+)*(?:Secret|Key|Password|Token|Credential|String|Bytes|Hash)(?:[A-Z][a-z]+)*$")
});
static ROOT: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^(?:self|this|process|os|env|ENV|config|cfg|settings|args|opts|options|ctx|req|request|props|params|secrets|state)(?:\W)",
    )
});
/// A name that is looked up or a question, and not a value.
static NAMES: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:[A-Z][A-Z0-9_]*|[a-z]+(?:[_./:\-][a-z]+)+|[^\n]*[:?>]\s*)$"));
/// Their first argument names something.
static LOOKS_UP: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|_)(?:get|getenv|var|var_os|env|environ|read|load|fetch|find|prompt|ask|input|require|option|arg|expect|context|lookup|param|header|field)\w*!?$",
    )
});

/// The parts of a text that hold such values, in order and apart.
pub fn values(text: &str) -> Vec<Range<usize>> {
    let mut all = vec![];
    let mut inspect = vec![];
    let mut from = 0;
    let work = Work(Cell::new((1 << 20) + 16 * text.len()));
    while let Some(c) = NAME.captures_at(text, from) {
        from = c.get(0).map_or(text.len(), |m| m.end());
        let part = |i: usize| c.get(i).map_or("", |m| m.as_str());
        let quote = c.get(0).and_then(|m| text[..m.start()].chars().next_back()).filter(|q| "\"'`".contains(*q));
        let lead = &text[..c.get(1).map_or(0, |m| m.start())];
        let lead = lead.rsplit('\n').next().unwrap_or("");
        let at = Assignment { name: part(1), before: part(2), op: part(3), after: part(4), quote, lead, work: &work };
        match rule(at.name) {
            Rule::Keep => continue,
            Rule::Hide => at.hidden(text, from, &mut all),
            Rule::Inspect => {
                at.hidden(text, from, &mut inspect);
                all.extend(inspect.drain(..).filter(|r| opaque(&text[r.clone()])));
            }
        }
        if work.over() {
            // No ordinary text needs this much. What follows was not looked at.
            push(from..text.len(), &mut all);
            break;
        }
        // The name in it has been dealt with.
        from += WITH_DEFAULT.find(near(&text[from..], FAR)).map_or(0, |m| m.end());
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
    /// The line up to the name.
    lead: &'a str,
    work: &'a Work,
}

impl Assignment<'_> {
    fn hidden(&self, text: &str, at: usize, out: &mut Vec<Range<usize>>) {
        let rest = &text[at..];
        let close = near(rest, FAR);
        if close.starts_with(['$', '{']) {
            self.work.spend(close.len().min(close.find(['}', '\n']).unwrap_or(FAR)));
        }
        // As in `.env` files and shells, where nothing is code.
        let env = self.op == "=" && self.before.is_empty() && !self.name.contains(|c: char| c.is_lowercase());
        if env && self.after.contains('\n') {
            return;
        }
        let env = env && self.after.is_empty();
        // On the next line there may be another name.
        if self.after.contains('\n') && close.split_whitespace().next().is_some_and(|w| w.ends_with(':')) {
            return;
        }
        if let Some(l) = Literal::at(rest, self.work) {
            let end = l.end;
            hide_text(rest, at, &l, out);
            let next = rest[end..].trim_start_matches([' ', '\t']);
            if next.starts_with(['+', '.', '|', '?']) {
                expression(text, at + end, self.work, out);
            }
            return;
        }
        if let Some(q) = rest.chars().next().filter(|c| "\"'".contains(*c)) {
            // It was cut off, or is no text: to the end of the line.
            let line = rest.split('\n').next().unwrap_or("");
            self.work.spend(line.len());
            push(at + q.len_utf8()..at + line.trim_end().len(), out);
            return;
        }
        if let Some(c) = WITH_DEFAULT.captures(close) {
            if let Some(d) = c.get(1).filter(|d| !is_reference(d.as_str())) {
                push(at + d.start()..at + d.end(), out);
            }
            return;
        }
        if let Some(inner) = rest.strip_prefix("$(") {
            let said = ["echo", "printf"].iter().any(|w| inner.trim_start().starts_with(w));
            match closing(rest, 1, self.work) {
                Some(end) if !said => expression_until(text, at + 1, at + end + 1, self.work, out),
                Some(end) => push(at..at + end + 1, out),
                None => {
                    let line = rest.find('\n').unwrap_or(rest.len());
                    self.work.spend(line);
                    push(at..at + line, out);
                }
            }
            return;
        }
        let ends = |s: &str| s.chars().next().is_none_or(|c| c.is_whitespace() || "\"'`,;&)}]@/:\\|<".contains(c));
        if REFERENCE.find(close).is_some_and(|m| ends(&rest[m.end()..])) {
            return;
        }
        if NOTHING.find(rest).is_some_and(|m| ends(&rest[m.end()..])) {
            return;
        }
        if env {
            let word = rest.split(|c: char| c.is_whitespace() || Some(c) == self.quote).next().unwrap_or("");
            self.work.spend(word.len());
            push(at..at + word.trim_end_matches(['"', '\'', '`']).len(), out);
            return;
        }
        if self.is_code(rest) {
            expression(text, at, self.work, out);
        } else if matches!(self.op, "=" | ":") {
            // Compared with something, or in a language where this is code.
            let word = rest.split(|c: char| c.is_whitespace() || "\"',;&".contains(c)).next().unwrap_or("");
            self.work.spend(word.len());
            push(at..at + word.len(), out);
        }
    }

    /// Whether what follows is clearly a type, a call or the name of a variable.
    fn is_code(&self, rest: &str) -> bool {
        let Some(b) = BEFORE.captures(near(rest, FAR)) else { return false };
        let word = b.get(1).map_or("", |m| m.as_str()).trim_end();
        let rest = &rest[b.get(0).map_or(0, |m| m.end())..];
        let Some(path) = PATH.find(near(rest, FAR)).map(|m| m.as_str()) else { return false };
        if path.len() > LEAD {
            return false;
        }
        let tail = &rest[path.len()..];
        let behind = near(tail, FAR).trim_start_matches([' ', '\t']);
        let next = behind.chars().next().unwrap_or('\n');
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
            let Some(end) = closing(open, 0, self.work) else {
                // The call goes on where this text ends.
                return compound && open[1..].trim_start().is_empty();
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
        // The end of a statement, a field or an argument that has its own line.
        let last = behind.get(1..).unwrap_or("").trim_start_matches([' ', '\t']);
        let last = last.is_empty() || last.starts_with(['\n', '\r', '#']) || last.starts_with("//");
        let alone = self.lead.trim().is_empty();
        let code = self.declared()
            || self.in_call()
            || last
                && match next {
                    ';' => apart,
                    ',' => apart || alone,
                    ')' => alone,
                    _ => false,
                };
        if path.contains("::") || path.contains("->") {
            return apart;
        }
        if path.contains('.') {
            let known = ROOT.is_match(path) && (apart || ",)\n".contains(next));
            return known || code && (says_so || apart && self.op == "=");
        }
        // Passwords that people choose say `secret` and `password` as well, so
        // the word alone is no sign of code.
        if self.op == ":" && KNOWN_TYPE.is_match(path) {
            return true;
        }
        let parts = path.matches(char::is_uppercase).count();
        if self.op == ":" && (2..5).contains(&parts) && TYPE_OF_SECRET.is_match(path) {
            return code || next == '=';
        }
        // No name has that many words, but a random value looks as if it had.
        says_so && code && parts < 5
    }

    /// `let password = …` and `self.password = …`
    fn declared(&self) -> bool {
        let lead = self.lead.trim_end();
        let word = lead.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
        let keyword = matches!(word, "let" | "const" | "var" | "val" | "mut" | "final" | "auto");
        let apart = !self.before.is_empty() || !self.after.is_empty();
        apart && (keyword && lead.len() < self.lead.len() || ["self.", "this.", "@"].iter().any(|e| lead.ends_with(e)))
    }

    /// Whether the name is an argument of a call that began on this line, and
    /// not a part of a text in it.
    fn in_call(&self) -> bool {
        let from = self.lead.ceil_char_boundary(self.lead.len().saturating_sub(LEAD));
        let lead = &self.lead[from..];
        self.work.spend(lead.len());
        let mut closed = 0;
        for (i, c) in lead.char_indices().rev() {
            match c {
                ')' => closed += 1,
                '(' if closed > 0 => closed -= 1,
                '(' => {
                    let quotes = |q: char| lead[i..].matches(q).count().is_multiple_of(2);
                    return lead[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                        && quotes('"')
                        && quotes('\'');
                }
                _ => {}
            }
        }
        false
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
    fn at(s: &str, work: &Work) -> Option<Self> {
        let letters = s.bytes().take(3).take_while(u8::is_ascii_alphabetic).count();
        let marks = s[letters..].bytes().take_while(|b| *b == b'#').count();
        let escapes = s[letters + marks..].bytes().take_while(|b| *b == b'\\').count();
        let start = letters + marks + escapes;
        work.spend(marks + escapes);
        let quote = s[start..].chars().next().filter(|c| "\"'`".contains(*c))?;
        if letters > 2 || letters + escapes > 0 && quote == '`' {
            return None;
        }
        let body = start + 1;
        let three = quote.to_string().repeat(3);
        if escapes == 0 && s[start..].starts_with(&three) {
            let long = s[start + 3..].find(&three);
            work.spend(long.unwrap_or(s.len()));
            let inner = start + 3..start + 3 + long?;
            return Some(Self { end: inner.end + 3, inner });
        }
        let mut before = 0;
        for (i, b) in s[body..].bytes().enumerate() {
            work.spend(1);
            if work.over() {
                return None;
            }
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
fn closing(s: &str, open: usize, work: &Work) -> Option<usize> {
    let mut depth = 0;
    let mut i = open;
    while i < s.len().min(open + FAR) && !work.over() {
        work.spend(1);
        let b = s.as_bytes()[i];
        match b {
            b'"' | b'\'' => {
                if let Some(l) = Literal::at(&s[i..], work) {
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

/// What a text is that comes first in a bracket.
enum First {
    Value,
    /// Of something that is looked up, if it looks like one.
    Name,
    /// As in `environ["API_KEY"]`.
    Key,
}

/// Hide texts in quotes up to the end of an expression, but not names of what
/// is looked up.
fn expression(text: &str, at: usize, work: &Work, out: &mut Vec<Range<usize>>) {
    expression_until(text, at, text.len(), work, out);
}
fn expression_until(text: &str, at: usize, end: usize, work: &Work, out: &mut Vec<Range<usize>>) {
    let b = text.as_bytes();
    // For each open bracket, what its first argument is.
    let mut open: Vec<First> = vec![];
    let mut i = at;
    while i < end.min(at + FAR) && !work.over() {
        work.spend(1);
        match b[i] {
            b'"' | b'\'' | b'`' => {
                if let Some(l) = Literal::at(&text[i..], work) {
                    let named = match open.last() {
                        Some(First::Key) => true,
                        Some(First::Name) => {
                            let s = near(&text[i..][l.inner.clone()], LEAD);
                            SAYS_SO.is_match(s) || NAMES.is_match(s)
                        }
                        _ => false,
                    };
                    if !named {
                        hide_text(&text[i..], i, &l, out);
                    }
                    i += l.end;
                    continue;
                }
            }
            b'(' | b'[' => {
                let word =
                    text[at..i].rsplit(|c: char| !(c.is_alphanumeric() || "_!".contains(c))).next().unwrap_or("");
                work.spend(word.len());
                open.push(match b[i] {
                    b'[' if !word.is_empty() => First::Key,
                    b'(' if LOOKS_UP.is_match(word) => First::Name,
                    _ => First::Value,
                });
            }
            b'{' if open.is_empty() => return,
            b'{' => open.push(First::Value),
            b')' | b']' | b'}' => {
                if open.pop().is_none() {
                    return;
                }
            }
            b',' | b';' if open.is_empty() => return,
            b',' => {
                if let Some(first) = open.last_mut() {
                    *first = First::Value;
                }
            }
            b'\n' if open.is_empty() => {
                let goes_on = near(&text[i..], FAR).trim_start().starts_with(['.', '|', '?', '+']);
                if !goes_on && !text[at..i].trim_end().ends_with(['=', '|', '?', '+']) {
                    return;
                }
            }
            _ => {}
        }
        i += 1;
    }
}
