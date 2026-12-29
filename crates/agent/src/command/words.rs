//! Reading a command line as the shell will.
//!
//! What a shell makes of a word before the program sees it is noted at the
//! word. What this reader does not follow gives the whole script a floor, or
//! is an error; it never guesses that something is harmless.
use healix_platform::shell::ShellKind;
use std::iter::Peekable;
use std::str::Chars;

/// One word of a command, with what is not known about it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Word {
    pub text: String,
    /// The program may get something that begins differently, such as an
    /// option: `$x`, `"$x"`, `*.c`.
    pub open: bool,
    /// The program may get several words or none.
    pub many: bool,
    /// Depends on a variable other than `HOME` and `PWD`.
    pub vars: bool,
    /// Has a pattern that the shell compares with names of files.
    pub glob: bool,
    /// Begins with `$HOME` or `$PWD` outside of quotes, so the shell takes the
    /// value apart if that has blanks or patterns.
    pub place: bool,
    /// Stood in quotes as a whole. Only known of PowerShell, where such a word
    /// is never the name of a parameter.
    pub quoted: bool,
    /// The first word of a command that gets what another one gives. Only known
    /// of PowerShell, where this can say what the command acts on.
    pub fed: bool,
    /// As it was written, if `text` is not. Only known of `cmd`.
    pub typed: Option<String>,
}

impl Word {
    /// A word that nothing interprets.
    pub fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Default::default() }
    }
    /// Whether the program gets exactly this.
    pub fn certain(&self) -> bool {
        !(self.open || self.many || self.vars || self.glob || self.place)
    }
    /// The word as it was written, for whoever looks for a file. `cmd` leaves
    /// the letters as they are, and in small ones a name can be another file.
    pub fn as_written(&self) -> Word {
        Word { text: self.written().into(), typed: None, ..self.clone() }
    }
    /// The word with the letters that were written.
    pub fn written(&self) -> &str {
        self.typed.as_deref().unwrap_or(&self.text)
    }
    /// `$?`, `$$` or `$#`, which are always a number.
    pub fn number(&self) -> bool {
        self.vars && matches!(self.text.as_str(), "$?" | "$$" | "$#")
    }
}

/// The simple commands of a script.
#[derive(Debug, Default)]
pub struct Script {
    pub commands: Vec<Vec<Word>>,
    /// Files that are read with `<`, and the number of the command.
    pub inputs: Vec<(usize, Word)>,
    /// Commands of a pipe. They run at the same time. Of other shells all
    /// commands of a line that has one.
    pub piped: Vec<usize>,
    /// A construct that prevents a low-risk classification.
    pub floor: Option<String>,
    /// Not a shell of POSIX.
    pub kind: Option<ShellKind>,
}

/// Longer than anybody writes or reads a line.
pub const MAX_LINE: usize = 64 * 1024;
/// More words than anybody writes with braces.
const MAX_BRACES: usize = 256;
/// Characters that braces may make.
const MAX_MADE: usize = 1 << 16;
/// Words that all braces of a line may make.
const MAX_WORDS: usize = 4096;

#[derive(Clone, Copy, PartialEq)]
enum Redirect {
    Read,
    Write,
    /// `>&` and `<&`, which take a number, but `>&` also a file.
    Copy,
}

struct Reader<'a> {
    it: Peekable<Chars<'a>>,
    out: Script,
    /// The word so far, and which characters stand there unquoted.
    word: Vec<(char, bool)>,
    inside: bool,
    /// Something in the word stands in quotes, if only nothing.
    quoted: bool,
    /// What variables do to the word.
    flags: Word,
    redirect: Option<Redirect>,
    /// `&>` ends the command in some shells and not in others.
    split: bool,
    /// This command reads a file with `<`.
    reads: bool,
    braces: bool,
    /// Words that braces have made.
    made: usize,
}

/// `braces`: do what the shell does with `{a,b}`.
pub fn read(script: &str, braces: bool) -> Result<Script, String> {
    if script.len() > MAX_LINE {
        return Err("a line that is too long to look at".into());
    }
    let mut r = Reader {
        it: script.chars().peekable(),
        out: Script { commands: vec![vec![]], ..Default::default() },
        word: vec![],
        inside: false,
        quoted: false,
        flags: Word::default(),
        redirect: None,
        split: false,
        reads: false,
        braces,
        made: 0,
    };
    r.all()?;
    let mut out = r.out;
    // The numbers of inputs and pipes count only commands that are left.
    let kept: Vec<usize> = out
        .commands
        .iter()
        .scan(0, |n, c| {
            let at = *n;
            *n += usize::from(!c.is_empty());
            Some(at)
        })
        .collect();
    out.inputs.iter_mut().for_each(|i| i.0 = kept[i.0]);
    out.piped.iter_mut().for_each(|i| *i = kept[*i]);
    out.commands.retain(|c| !c.is_empty());
    Ok(out)
}

impl Reader<'_> {
    fn floor(&mut self, why: &str) {
        self.out.floor.get_or_insert_with(|| why.into());
    }
    fn push(&mut self, c: char, bare: bool) {
        self.inside = true;
        self.word.push((c, bare));
    }

    fn all(&mut self) -> Result<(), String> {
        while let Some(c) = self.it.next() {
            match c {
                '\'' => self.single()?,
                '"' => self.double()?,
                '\\' => match self.it.next() {
                    // What stands on both sides belongs together, also `$` and
                    // what makes a command of it.
                    Some('\n') if self.inside => self.floor("a line that goes on in the middle of a word"),
                    Some('\n') => {}
                    // Shells keep it or drop it.
                    None => self.floor("a line that goes on in the middle of a word"),
                    Some(c) => self.push(c, false),
                },
                '`' => return Err("command substitution".into()),
                '$' => self.dollar(false)?,
                '(' | ')' => return Err("subshell".into()),
                '#' if !self.inside => {
                    while self.it.peek().is_some_and(|c| *c != '\n') {
                        self.it.next();
                    }
                }
                '>' | '<' => {
                    // A digit directly before the operator is a descriptor.
                    if self.inside && !self.quoted && self.word.iter().all(|(c, bare)| *bare && c.is_ascii_digit()) {
                        self.word.clear();
                        self.inside = false;
                    }
                    // Of `{name}` the shell makes a variable.
                    if self.word.first() == Some(&('{', true)) && self.word.last() == Some(&('}', true)) {
                        self.floor("a redirection that sets a variable");
                    }
                    self.end()?;
                    self.operator(c)?;
                }
                '&' if self.it.peek() == Some(&'>') => {
                    self.end()?;
                    self.it.next();
                    self.operator('>')?;
                    self.split = true;
                }
                '&' | '|' | ';' | '\n' => {
                    if c == '&' && self.it.peek() != Some(&'&') {
                        self.floor("starts a background job");
                    }
                    if c == '|' && self.it.peek() != Some(&'|') {
                        let n = self.out.commands.len();
                        self.out.piped.extend([n - 1, n]);
                    }
                    if matches!(c, '&' | '|') && self.it.peek() == Some(&c) || c == '|' && self.it.peek() == Some(&'&')
                    {
                        self.it.next();
                    }
                    self.end()?;
                    if self.redirect.is_some() {
                        return Err("redirection without a file".into());
                    }
                    self.command();
                    self.out.commands.push(vec![]);
                }
                ' ' | '\t' => self.end()?,
                c => {
                    // Shells and languages differ in what separates words.
                    if c.is_whitespace() || c.is_control() {
                        self.floor("an unusual character between words");
                    }
                    // Some shells put the path of a program or a home there.
                    let before = self.word.last();
                    let more = !matches!(self.it.peek(), None | Some(' ' | '\t' | '\n' | ';' | '|' | '&'));
                    if c == '=' && !self.inside && more || c == '~' && matches!(before, Some(('=' | ':', true))) {
                        self.floor("an expansion that does more than to insert a variable");
                    }
                    self.push(c, true);
                }
            }
        }
        self.end()?;
        self.command();
        match self.redirect {
            Some(_) => Err("redirection without a file".into()),
            None => Ok(()),
        }
    }

    /// The command is complete.
    fn command(&mut self) {
        self.split = false;
        let c = self.out.commands.last_mut().expect("never empty");
        if std::mem::take(&mut self.reads) && c.is_empty() {
            // Some shells show a file that is given to no program.
            c.push(Word::plain("cat"));
        }
    }

    fn single(&mut self) -> Result<(), String> {
        (self.inside, self.quoted) = (true, true);
        loop {
            match self.it.next() {
                Some('\'') => return Ok(()),
                Some(c) => self.push(c, false),
                None => return Err("unterminated quote".into()),
            }
        }
    }

    fn double(&mut self) -> Result<(), String> {
        (self.inside, self.quoted) = (true, true);
        loop {
            match self.it.next() {
                Some('"') => return Ok(()),
                Some('`') => return Err("command substitution".into()),
                Some('$') => self.dollar(true)?,
                Some('\\') => match self.it.next() {
                    Some('\n') => self.floor("a line that goes on in the middle of a word"),
                    Some(c @ ('$' | '`' | '"' | '\\')) => self.push(c, false),
                    Some(c) => {
                        self.push('\\', false);
                        self.push(c, false);
                    }
                    None => return Err("unterminated quote".into()),
                },
                Some(c) => self.push(c, false),
                None => return Err("unterminated quote".into()),
            }
        }
    }

    /// What follows a `$`.
    fn dollar(&mut self, quoted: bool) -> Result<(), String> {
        let first = self.word.is_empty();
        let mut name = String::new();
        match self.it.peek().copied() {
            Some('(') => return Err("command substitution".into()),
            Some('\'') if !quoted => {
                // Here a backslash can hide the quote.
                self.floor("a quote with escapes");
                self.it.next();
                self.inside = true;
                loop {
                    match self.it.next() {
                        Some('\'') => return Ok(()),
                        Some('\\') => {
                            self.push('\\', false);
                            self.it.next().into_iter().for_each(|c| self.push(c, false));
                        }
                        Some(c) => self.push(c, false),
                        None => return Err("unterminated quote".into()),
                    }
                }
            }
            Some('"') if !quoted => {
                self.floor("a quote that is translated");
                return Ok(());
            }
            Some('{') => {
                let simple: String = self.it.clone().skip(1).take(100).take_while(|c| *c != '}').collect();
                if !is_name(&simple) {
                    // It can assign, compute and run what a variable contains.
                    self.floor("an expansion that does more than to insert a variable");
                    self.push('$', false);
                    (self.flags.open, self.flags.many, self.flags.vars) = (true, true, true);
                    return Ok(());
                }
                self.it.by_ref().take(simple.chars().count() + 2).for_each(drop);
                name = simple;
            }
            // One shell expands with these too.
            Some('~' | '^' | '=' | '+' | ':') => {
                self.floor("an expansion that does more than to insert a variable");
                self.push('$', false);
                (self.flags.open, self.flags.many, self.flags.vars) = (true, true, true);
                return Ok(());
            }
            Some('[') => {
                self.floor("arithmetic");
                self.push('$', false);
                return Ok(());
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                while let Some(c) = self.it.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    name.push(c);
                }
            }
            Some(c) if c.is_ascii_digit() || "?#$!@*-".contains(c) => {
                self.it.next();
                name.push(c);
            }
            // Here it stands for itself.
            None | Some(' ' | '\t' | '\n' | '"' | '\'' | '|' | '/' | '.' | ',' | ')' | ']' | '%' | '\\') => {
                self.push('$', false);
                return Ok(());
            }
            Some(_) => {
                self.floor("an expansion that does more than to insert a variable");
                self.push('$', false);
                return Ok(());
            }
        }
        // One shell computes what stands in the brackets.
        if self.it.peek() == Some(&'[') {
            self.floor("a part of a variable");
        }
        // The same shell changes the value with letters after a colon.
        let mut after = self.it.clone();
        if after.next() == Some(':') && after.next().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.floor("a part of a variable");
        }
        match name.as_str() {
            // The beginning of a path. Anywhere else the value could mean
            // something to the program.
            "HOME" | "PWD"
                if first && matches!(self.it.peek(), None | Some('/' | '"' | ' ' | '\t' | '\n' | ';' | '|' | '&')) =>
            {
                self.flags.place |= !quoted;
            }
            // Numbers.
            "?" | "#" | "$" | "!" => self.flags.vars = true,
            n => {
                self.flags.vars = true;
                self.flags.open |= first || !quoted || n == "@";
                self.flags.many |= !quoted || n == "@";
            }
        }
        self.push('$', false);
        name.chars().for_each(|c| self.push(c, false));
        Ok(())
    }

    /// `c` and what belongs to it. The next word is the file.
    fn operator(&mut self, c: char) -> Result<(), String> {
        if self.redirect.is_some() {
            return Err("redirection without a file".into());
        }
        let mut kind = if c == '<' { Redirect::Read } else { Redirect::Write };
        match self.it.peek() {
            Some('(') => return Err("process substitution".into()),
            Some('<') if c == '<' => return Err("here-document".into()),
            // Makes the file if it is not there.
            Some('>') => {
                self.it.next();
                kind = Redirect::Write;
            }
            Some('|') if c == '>' => {
                self.it.next();
            }
            Some('&') => {
                self.it.next();
                kind = Redirect::Copy;
            }
            _ => {}
        }
        self.redirect = Some(kind);
        Ok(())
    }

    /// The word is complete.
    fn end(&mut self) -> Result<(), String> {
        self.quoted = false;
        if !std::mem::take(&mut self.inside) {
            return Ok(());
        }
        let (word, flags) = (std::mem::take(&mut self.word), std::mem::take(&mut self.flags));
        let words = match self.braces.then(|| expand(&word)) {
            Some(Some(w)) if w.len() == 1 || !flags.vars && self.made + w.len() <= MAX_WORDS => {
                self.made += if w.len() == 1 { 0 } else { w.len() };
                w
            }
            None => vec![word],
            Some(_) => {
                self.floor("braces that are not analyzed");
                vec![word]
            }
        };
        let several = words.len() > 1;
        let words: Vec<Word> = words
            .into_iter()
            // Of `{,x}` nothing is left, of `''` a word.
            .filter(|w| !several || !w.is_empty())
            .map(|w| finish(&w, flags.clone()))
            .collect();
        let at = self.out.commands.len() - 1;
        let Some(kind) = self.redirect.take() else {
            if self.split {
                self.floor("a redirection that shells read differently");
            }
            self.out.commands[at].extend(words);
            return Ok(());
        };
        let number = |t: &str| {
            let t = t.strip_suffix('-').unwrap_or(t);
            t.chars().all(|c| c.is_ascii_digit())
        };
        match words.as_slice() {
            [w] if w.certain() && (w.text == "/dev/null" || kind == Redirect::Copy && number(&w.text)) => {}
            // Such a name is a connection in some shells.
            [w] if kind == Redirect::Read && w.text.starts_with("/dev/tcp/") || w.text.starts_with("/dev/udp/") => {
                self.floor("opens a network connection");
            }
            [w] if kind == Redirect::Read && !w.vars => {
                let w = w.clone();
                self.out.inputs.push((at, w));
                self.reads = true;
            }
            _ if kind == Redirect::Read => self.floor("reads a file whose name is not known"),
            _ => self.floor("writes output to a file"),
        }
        Ok(())
    }
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What patterns and `~` do to a word.
fn finish(w: &[(char, bool)], mut out: Word) -> Word {
    let bare = |c: char| w.iter().position(|x| *x == (c, true));
    let class = bare('[').is_some_and(|i| w[i..].contains(&(']', true)));
    if bare('*').or(bare('?')).is_some() || class {
        (out.glob, out.many) = (true, true);
        out.open |= matches!(w.first(), Some(('*' | '?', true))) || class && w.first() == Some(&('[', true));
    }
    // The home of somebody else, or the directory before.
    out.vars |= w.first() == Some(&('~', true)) && w.get(1).is_some_and(|c| c.0 != '/');
    out.text = w.iter().map(|c| c.0).collect();
    out
}

/// The words that braces make of one. `None` for forms that are not followed.
fn expand(w: &[(char, bool)]) -> Option<Vec<Vec<(char, bool)>>> {
    let find = |from: usize, c: char| w[from..].iter().position(|x| *x == (c, true)).map(|i| from + i);
    let mut out: Vec<Vec<(char, bool)>> = vec![vec![]];
    // What is before `done` is in `out`.
    let (mut done, mut from) = (0, 0);
    while let Some(open) = find(from, '{') {
        let Some(close) = find(open, '}') else { break };
        let inner = &w[open + 1..close];
        if inner.contains(&('{', true)) {
            return None;
        }
        from = close + 1;
        let parts: Vec<Vec<(char, bool)>> = if inner.contains(&(',', true)) {
            if inner.len() > MAX_BRACES * 64 {
                return None;
            }
            inner.split(|x| *x == (',', true)).map(<[_]>::to_vec).collect()
        } else {
            let text: String = inner.iter().map(|c| c.0).collect();
            let Some((a, b)) = text.split_once("..") else { continue };
            let small = |n: &str| n.parse::<i64>().ok().filter(|n| (0..100_000).contains(n));
            let zeros = |n: &str| n.len() > 1 && n.starts_with('0') || n.starts_with('+');
            if zeros(a) || zeros(b) || !inner.iter().all(|c| c.1) {
                return None;
            }
            let (a, b) = (small(a)?, small(b)?);
            if a.abs_diff(b) >= MAX_BRACES as u64 {
                return None;
            }
            let mut all: Vec<i64> = (a.min(b)..=a.max(b)).collect();
            if a > b {
                all.reverse();
            }
            all.iter().map(|n| n.to_string().chars().map(|c| (c, false)).collect()).collect()
        };
        let before = &w[done..open];
        let longest = |l: &[Vec<(char, bool)>]| l.iter().map(Vec::len).max().unwrap_or(0);
        let words = out.len() * parts.len();
        if words > MAX_BRACES || words * (longest(&out) + before.len() + longest(&parts)) > MAX_MADE {
            return None;
        }
        out = out.iter().flat_map(|o| parts.iter().map(move |p| [o, before, p].concat())).collect();
        done = from;
    }
    out.iter_mut().for_each(|o| o.extend(&w[done..]));
    Some(out)
}

/// The same for PowerShell, as far as it is plain: words, quotes without
/// anything in them that is computed, and conditions on one property. The
/// error is the character that is not followed.
pub fn read_powershell(script: &str) -> Result<Vec<Vec<Word>>, char> {
    static FILTER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let r = r#"^\{\s*\$_\.\w+\s+-\w+\s+(?:'[^'\u2018-\u201f]*'|"[^"$`\u2018-\u201f]*"|[\w.]+)\s*\}"#;
        regex::Regex::new(r).expect("static")
    });
    let mut out: Vec<Vec<Word>> = vec![vec![]];
    // Whether a pipe stands before the command that is being read.
    let mut fed = vec![false];
    let mut word: Option<String> = None;
    if script.len() > MAX_LINE {
        return Err('…');
    }
    let mut at = 0;
    let ends = |rest: &str| rest.chars().next().is_none_or(|c| " \t\r\n|;".contains(c));
    let done = |out: &mut Vec<Vec<Word>>, word: &mut Option<String>| {
        let Some(text) = word.take() else { return };
        let glob = text.contains(['*', '?']);
        let open = text.starts_with(['*', '?']);
        // A program gets several words of a list.
        let many = glob || text.contains(',');
        out.last_mut().expect("never empty").push(Word { glob, many, open, text, ..Default::default() });
    };
    while let Some(c) = script[at..].chars().next() {
        let rest = &script[at + c.len_utf8()..];
        at += c.len_utf8();
        match c {
            ' ' | '\t' => done(&mut out, &mut word),
            '|' | ';' | '\n' | '\r' => {
                done(&mut out, &mut word);
                // A pipe can also stand at the end or the beginning of a line.
                let goes_on = out.last().is_none_or(Vec::is_empty) && fed.last() == Some(&true);
                out.push(vec![]);
                fed.push(c == '|' || goes_on);
            }
            '2' if word.is_none() && rest.strip_prefix(">&1").is_some_and(ends) => at += 3,
            '\'' | '"' if word.is_none() => {
                let (mut text, mut len, mut it) = (String::new(), 0, rest.chars().peekable());
                loop {
                    let x = it.next().ok_or(c)?;
                    len += x.len_utf8();
                    match x {
                        // Twice stands for the character itself.
                        x if x == c && it.peek() == Some(&c) => {
                            it.next();
                            len += 1;
                            text.push(c);
                        }
                        x if x == c => break,
                        // PowerShell takes these for quotes as well.
                        '\u{2018}'..='\u{201f}' => return Err(x),
                        '$' | '`' if c == '"' => return Err(x),
                        x => text.push(x),
                    }
                }
                at += len;
                if !ends(&script[at..]) {
                    return Err(c);
                }
                let cmd = out.last_mut().expect("never empty");
                // In the place of a command it is a text and no command.
                let text = if cmd.is_empty() { format!("'{text}'") } else { text };
                cmd.push(Word { quoted: true, ..Word::plain(text) });
            }
            '{' if word.is_none() => {
                let m = FILTER.find(&script[at - 1..]).ok_or('{')?;
                at += m.len() - 1;
                out.last_mut().expect("never empty").push(Word::plain("FILTER"));
            }
            c if "(){}[]&<>$`=@\"'#".contains(c) || c.is_whitespace() || c.is_control() => return Err(c),
            // It takes some of these for quotes and for the beginning of a
            // parameter.
            '\u{2010}'..='\u{201f}' => return Err(c),
            c => {
                let w = word.get_or_insert_default();
                w.push(c);
                // Everything after this is passed on unread.
                if w == "--%" {
                    return Err('%');
                }
            }
        }
    }
    done(&mut out, &mut word);
    for (c, fed) in out.iter_mut().zip(fed) {
        c.iter_mut().take(1).for_each(|w| w.fed = fed);
    }
    out.retain(|c| !c.is_empty());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_word_before_a_redirection_stays_a_word() {
        for (s, want) in [
            ("sort ''>/dev/null x", vec!["sort", "", "x"]),
            ("cat \"\"2>&1", vec!["cat", "2"]),
            ("cat 2>&1", vec!["cat"]),
            ("cat x2>&1", vec!["cat", "x2"]),
        ] {
            let read = read(s, true).unwrap();
            let words: Vec<&str> = read.commands[0].iter().map(|w| w.text.as_str()).collect();
            assert_eq!(words, want, "{s}");
        }
    }

    #[test]
    fn braces_make_the_words_that_the_shell_makes() {
        let words = |s: &str| {
            let r = read(s, true).unwrap();
            r.floor.is_none().then(|| r.commands[0].iter().skip(1).map(|w| w.text.clone()).collect::<Vec<_>>())
        };
        for (s, want) in [
            ("echo a{b,c}d{1..3}", "abd1 abd2 abd3 acd1 acd2 acd3"),
            ("echo {3..1}x", "3x 2x 1x"),
            ("echo {a}{b,}", "{a}b {a}"),
            ("echo {a,b", "{a,b"),
            ("echo '{a,b}'", "{a,b}"),
        ] {
            assert_eq!(words(s).unwrap().join(" "), want, "{s}");
        }
        // Not followed, or too many.
        let many = format!("echo {}", "{a,b}".repeat(9));
        let long = format!("echo {}", "{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b} ".repeat(17));
        for s in ["echo {a,{b,c}}", "echo {01..3}", "echo {1..999}", many.as_str(), long.as_str()] {
            assert_eq!(words(s), None, "{s}");
        }
    }
}
