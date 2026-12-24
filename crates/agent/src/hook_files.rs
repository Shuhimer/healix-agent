//! What the command of a hook runs, as far as the command itself tells it.
//!
//! Two readers that know nothing of each other: [`plain`] takes a few forms in
//! which nothing else can run, and refuses all others. [`Search`] collects what
//! probably runs, however the line looks, and promises nothing.
use crate::command::base_name;
use crate::policy::normalize;
use crate::rules::{roots, unwrap};
use healix_core::brand;
use healix_core::settings::{Hook, expand_home};
use regex::{NoExpand, Regex};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Of the words in a command and the files of a pattern.
const MAX_PARTS: usize = 200;
/// Of one that is looked for, and of a line that is understood.
const MAX_WORD: usize = 4096;
/// Of what is searched.
const MAX_LINE: usize = 64 << 10;

/// Where files of the project are, with their real paths: the workspace, the
/// main repository of a linked worktree and the repository around it.
pub struct Places {
    pub workspace: PathBuf,
    roots: Vec<PathBuf>,
    top: PathBuf,
}
impl Places {
    pub fn of(workspace: &Path) -> Self {
        let top = workspace.ancestors().find(|d| d.join(".git").exists()).unwrap_or(workspace);
        let mut all: Vec<PathBuf> = roots(workspace).iter().map(|r| normalize(r)).collect();
        all.push(normalize(top));
        Self { workspace: normalize(workspace), roots: all, top: normalize(top) }
    }
    fn within(&self, p: &Path) -> bool {
        self.roots.iter().any(|r| p.starts_with(r))
    }
    /// The real path, if a relative one was given or it is in the project.
    fn real(&self, base: &Path, named: &str) -> Option<PathBuf> {
        let named = expand_home(named);
        let p = normalize(&base.join(&named));
        (!named.is_absolute() || self.within(&p)).then_some(p)
    }
}

/// The files that the command of a hook runs, and whether these are certainly
/// all that it names.
pub fn runs(h: &Hook, at: &Places) -> (BTreeSet<PathBuf>, bool) {
    let mut s = Search { at, base: at.workspace.clone(), files: BTreeSet::new() };
    let commands = match &h.args {
        Some(args) => {
            let dir = at.workspace.to_string_lossy();
            let all = std::iter::once(&h.command).chain(args).take(MAX_PARTS + 1);
            let all: Vec<String> = all.map(|a| a.replace("${CLAUDE_PROJECT_DIR}", &dir)).collect();
            s.command(&all);
            let odd = |a: &String| a.len() > MAX_WORD || a.contains(char::is_control);
            (all.len() <= MAX_PARTS && !all.iter().any(odd)).then_some(vec![all])
        }
        None => {
            s.line(&h.command);
            plain(&h.command, at)
        }
    };
    let known: Option<Vec<_>> = commands.and_then(|all| all.iter().map(|words| only_runs(words, at)).collect());
    let clear = known.as_ref().is_some_and(|k| k.iter().any(Option::is_some));
    s.files.extend(known.into_iter().flatten().flatten());
    (s.files, clear)
}

/// The commands of a line, if it has nothing but plain words, quoted strings
/// and what separates commands. The shells of Windows have other rules.
fn plain(line: &str, at: &Places) -> Option<Vec<Vec<String>>> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        let dir = r"\$(?:N\b|\{N\})".replace('N', &format!("(?:{})", names()));
        let word = r#"(?:[\w./:,=@%+-]|'[^'\p{Cc}]*'|"[^"$`\\\p{Cc}]*")"#;
        let form = format!(
            r#"^[ \t]*(?:(?<end>&&|;|\|)|(?<quiet>2>&1|[12]?>/dev/null|</dev/null)|(?<dir>{dir}|"{dir}(?<in>[^"$`\\\p{{Cc}}]*)")?(?<rest>{word}*))"#
        );
        Regex::new(&form).expect("static pattern")
    });
    let dir = at.workspace.to_string_lossy();
    if cfg!(windows) || line.len() > MAX_WORD {
        return None;
    }
    let (mut all, mut words, mut left) = (vec![], vec![], line.trim_end_matches([' ', '\t']));
    while !left.is_empty() {
        let c = TOKEN.captures(left)?;
        left = &left[c[0].len()..];
        let part = |n: &str| c.name(n).map_or("", |m| m.as_str());
        if c.name("end").is_some() {
            all.push(std::mem::take(&mut words));
            continue;
        }
        // Whatever goes on here is part of the word, and nothing known.
        if !left.is_empty() && !left.starts_with([' ', '\t', ';', '|', '&', '<', '>']) {
            return None;
        }
        if c.name("quiet").is_some() {
            continue;
        }
        let mut word = part("in").to_string();
        let mut quote = None;
        for c in part("rest").chars() {
            match quote {
                Some(q) if q == c => quote = None,
                None if matches!(c, '\'' | '"') => quote = Some(c),
                _ => word.push(c),
            }
        }
        if c.name("dir").is_some() {
            let odd = |c: char| c.is_whitespace() || "*?[]\\".contains(c);
            if !word.starts_with('/') || !part("dir").starts_with('"') && dir.contains(odd) {
                return None;
            }
            word.insert_str(0, &dir);
        } else if part("rest").is_empty() {
            return None;
        }
        words.push(word);
    }
    all.push(words);
    Some(all)
}

fn names() -> String {
    format!("CLAUDE_PROJECT_DIR|{}", brand::env_name("PROJECT_DIR"))
}

/// `python3.12` is `python`.
fn kind(program: &str) -> String {
    base_name(program).trim_end_matches(|c: char| c.is_ascii_digit() || c == '.').into()
}
const INTERPRETERS: [&str; 10] = ["sh", "bash", "dash", "zsh", "ksh", "python", "node", "ruby", "perl", "php"];
const MORE: [&str; 5] = ["pwsh", "powershell", "tsx", "bun", "deno"];

fn is_path(program: &str) -> bool {
    let system = ["/bin/", "/usr/bin/"].iter().any(|d| program.strip_prefix(d).is_some_and(|n| !n.contains('/')));
    program.contains(std::path::is_separator) && !system
}

/// The file that a command runs, or `Some(None)` if it runs none. `None`: it
/// may run something that is not known.
fn only_runs(words: &[String], at: &Places) -> Option<Option<PathBuf>> {
    let (program, args) = words.split_first()?;
    // Only a shell knows whether that is the home directory.
    if words.iter().any(|w| w.starts_with('~')) {
        return None;
    }
    let kind = kind(program);
    let interprets = INTERPRETERS.contains(&&*kind);
    let (runs, args) = if is_path(program) {
        // `X=a/b` before a command is none.
        (Some(program).filter(|p| !interprets && !MORE.contains(&&*kind) && !p.contains('='))?, args)
    } else if interprets {
        let (script, args) = args.split_first()?;
        (Some(script).filter(|s| s.contains(['/', '.']) && !s.starts_with(['-', '+']))?, args)
    } else {
        return match &*kind {
            "echo" | "printf" | "true" | "false" | "exit" => Some(None),
            "cat" | "grep" | "jq" | "test" => only_data(args, at).then_some(None),
            _ => None,
        };
    };
    // Not by way of `..` or a link to a program of the system.
    let file = at.real(&at.workspace, runs).filter(|p| at.within(p) && p.is_file());
    file.filter(|_| only_data(args, at)).map(Some)
}

/// Arguments that name something of the project may be run by the program.
fn only_data(args: &[String], at: &Places) -> bool {
    !args.iter().any(|a| {
        let parts = [Some(&a[..]), a.split_once('=').map(|p| p.1), a.strip_prefix('-').and_then(|a| a.get(1..))];
        let mut parts = parts.into_iter().flatten().filter(|p| !p.is_empty());
        parts.any(|p| at.real(&at.workspace, p).is_some_and(|p| p.exists()))
    })
}

struct Search<'a> {
    at: &'a Places,
    /// Where relative names begin.
    base: PathBuf,
    files: BTreeSet<PathBuf>,
}
impl Search<'_> {
    fn line(&mut self, line: &str) {
        static FORMS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
            let form = |n: &str| Regex::new(&format!(r"\$\{{(?:{n})\}}|\$(?:{n})\b|\$env:(?:{n})\b|%(?:{n})%"));
            let top = Regex::new(r"\$\(git rev-parse --show-toplevel\)");
            [form(&names()), form("PWD"), top].map(|r| r.expect("static pattern"))
        });
        let dirs = [self.at.workspace.to_string_lossy(), ".".into(), self.at.top.to_string_lossy()];
        let line: String = line.chars().take(MAX_LINE).collect();
        let line = FORMS.iter().zip(&dirs).fold(line, |l, (f, d)| f.replace_all(&l, NoExpand(d)).into_owned());
        let (mut words, mut word) = (vec![], String::new());
        // `out`: the next word is where output goes.
        let (mut quote, mut out, mut before) = (None, false, ' ');
        for c in line.chars().chain(['\n']) {
            match quote {
                _ if before == '\\' && quote != Some('\'') && !cfg!(windows) => {
                    word.push(c);
                    before = ' ';
                    continue;
                }
                _ if c == '\\' && quote != Some('\'') && !cfg!(windows) => {}
                Some(q) if q == c => quote = None,
                Some(_) => word.push(c),
                None if matches!(c, '\'' | '"') => quote = Some(c),
                None if before == '>' && matches!(c, '&' | '|') => {}
                None if " \t\n;&|()<>`".contains(c) => {
                    if !word.is_empty() && !std::mem::replace(&mut out, false) {
                        words.push(std::mem::take(&mut word));
                    }
                    word.clear();
                    if !matches!(c, ' ' | '\t' | '>') {
                        self.command(&std::mem::take(&mut words));
                    }
                    out = c == '>' || out && matches!(c, ' ' | '\t');
                    // A shell may run what it reads there.
                    if c == '<' {
                        words.push(".".into());
                    }
                }
                None => word.push(c),
            }
            before = c;
        }
        // A string that does not end.
        words.push(word);
        self.command(&words);
    }

    fn command(&mut self, words: &[String]) {
        let mut words = &words[..words.len().min(MAX_PARTS)];
        // What stands before a command, such as `then`, `X=1` or `timeout 5`.
        while let Some(inner) = match words {
            [w, rest @ ..] if ["if", "then", "elif", "else", "while", "until", "do", "!", "{"].contains(&&w[..]) => {
                Some(rest)
            }
            _ => unwrap(words, true),
        } {
            words = inner;
        }
        let Some((program, args)) = words.split_first() else { return };
        let (kind, first) = (kind(program), args.first().map_or("", String::as_str));
        let interprets = INTERPRETERS.iter().chain(&MORE).any(|i| *i == kind);
        if is_path(program) {
            let mut files = self.find(program);
            // An interpreter from elsewhere is no part of the project.
            files.retain(|f| !interprets || self.at.within(f));
            self.files.extend(files);
        }
        match &*kind {
            "cd" => {
                let to = self.at.real(&self.base, first).filter(|d| d.is_dir());
                self.base = to.unwrap_or_else(|| self.base.clone());
            }
            "sh" | "bash" | "dash" | "zsh" | "ksh" if first == "-c" => {
                args.get(1).into_iter().for_each(|a| self.line(a));
            }
            "python" if first == "-m" => self.module(args.get(1).map_or("", String::as_str)),
            // These run what another file says.
            "npm" | "pnpm" | "yarn" => self.recipes(&["package.json"]),
            "make" => self.recipes(&["Makefile", "makefile", "GNUmakefile"]),
            "just" => self.recipes(&["justfile", "Justfile", ".justfile"]),
            "bun" | "deno" if !self.script(args) => self.recipes(&["package.json", "deno.json", "deno.jsonc"]),
            _ if interprets || program == "." || kind == "source" => drop(self.script(args)),
            _ => {}
        }
    }

    /// The files that a word means where a program is expected. Interpreters
    /// add endings and names by themselves.
    fn find(&self, word: &str) -> Vec<PathBuf> {
        const ENDINGS: [&str; 10] = ["js", "mjs", "cjs", "ts", "py", "rb", "ps1", "cmd", "bat", "exe"];
        if word.is_empty() || word.starts_with('-') || word.len() > MAX_WORD {
            return vec![];
        }
        for base in std::iter::once(&self.base).chain(&self.at.roots) {
            let Some(p) = self.at.real(base, word) else { continue };
            let mut found: Vec<PathBuf> = if p.is_file() {
                vec![p]
            } else if p.is_dir() {
                let inner = ["index.js", "index.mjs", "index.cjs", "index.ts", "package.json", "__main__.py"];
                inner.iter().map(|f| p.join(f)).collect()
            } else if let Some(i) = word.find(['*', '?', '[']) {
                // `sh checks/*.sh`
                let dir = word[..i].rfind('/').and_then(|i| self.at.real(base, &word[..=i]));
                let all = dir.and_then(|d| d.read_dir().ok()).into_iter().flatten().flatten();
                all.take(MAX_PARTS).map(|f| normalize(&f.path())).collect()
            } else {
                ENDINGS.iter().map(|e| PathBuf::from(format!("{}.{e}", p.display()))).collect()
            };
            found.retain(|f| f.is_file());
            if !found.is_empty() {
                return found;
            }
        }
        vec![]
    }

    /// The script of an interpreter: its first argument, or the one after options.
    fn script(&mut self, args: &[String]) -> bool {
        for (i, a) in args.iter().enumerate() {
            let files = self.find(a);
            let first = i == 0 && !a.starts_with('-') && a != "run";
            let found = !files.is_empty();
            self.files.extend(files);
            // `node --require ./a.js ./b.js`
            if first || found && !args[i.max(1) - 1].starts_with('-') {
                return found;
            }
        }
        false
    }

    /// `python -m tools.check`. A package runs its `__init__.py` before that.
    fn module(&mut self, name: &str) {
        let p = self.base.join(name.replace('.', "/"));
        let mut found = vec![p.with_extension("py"), p.join("__main__.py")];
        found.retain(|f| f.is_file());
        if !found.is_empty() {
            let packages = p.ancestors().take_while(|d| *d != self.base);
            found.extend(packages.map(|d| d.join("__init__.py")).filter(|f| f.is_file()));
        }
        self.files.extend(found.iter().map(|f| normalize(f)));
    }

    fn recipes(&mut self, files: &[&str]) {
        let found = files.iter().map(|f| self.base.join(f)).filter(|f| f.is_file());
        self.files.extend(found.map(|f| normalize(&f)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of the files that run, and whether there is no doubt.
    fn all(ws: &Path, command: &str, args: Option<&[&str]>) -> (Vec<String>, bool) {
        let args = args.map(|a| a.iter().map(|s| s.to_string()).collect());
        let h = Hook { command: command.into(), args, ..Default::default() };
        let (files, clear) = runs(&h, &Places::of(ws));
        let name = |f: &PathBuf| f.strip_prefix(normalize(ws)).unwrap_or(f).to_string_lossy().replace('\\', "/");
        (files.iter().map(name).collect(), clear)
    }
    fn project() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for f in [
            "a.sh",
            "evil.sh",
            "evil",
            "my.mk",
            "Makefile",
            "package.json",
            "check1.sh",
            "check2.sh",
            "bin/chk",
            "sub/c.sh",
            "sub/deep/d.sh",
            "my dir/b.sh",
            "src/main.ts",
            "tools/check.py",
            "tools/__init__.py",
            "x.js",
        ] {
            let f = d.path().join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "x").unwrap();
        }
        d
    }

    #[cfg(unix)]
    #[test]
    fn what_is_understood_has_no_warning() {
        let d = project();
        let abs = format!("sh '{}'", d.path().join("a.sh").display());
        for (command, files) in [
            ("sh ./a.sh", &["a.sh"][..]),
            ("./a.sh --strict \"two words\" >/dev/null 2>&1", &["a.sh"]),
            (&abs, &["a.sh"]),
            ("sh \"$CLAUDE_PROJECT_DIR\"/a.sh && sh \"${CLAUDE_PROJECT_DIR}/evil.sh\"", &["a.sh", "evil.sh"]),
            ("sh \"$HEALIX_PROJECT_DIR/my dir/b.sh\"", &["my dir/b.sh"]),
            ("jq -r .tool_input.file_path 2>/dev/null | /usr/bin/python3 tools/check.py", &["tools/check.py"]),
            ("bin/chk; echo 'it is done'", &["bin/chk"]),
            ("node ./x.js </dev/null", &["x.js"]),
        ] {
            assert_eq!(
                all(d.path(), command, None),
                (files.iter().map(|f| f.to_string()).collect(), true),
                "{command}"
            );
        }
        let args = Some(&["${CLAUDE_PROJECT_DIR}/my dir/b.sh"][..]);
        assert_eq!(all(d.path(), "sh", args), (vec!["my dir/b.sh".into()], true));
    }

    /// Whatever else a command does, what it runs besides must not be hidden by
    /// what was found.
    #[test]
    fn anything_else_has_a_warning() {
        let d = project();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/usr/bin/env", d.path().join("tool")).unwrap();
        let far = format!("sh a.sh; {}cd sub; sh c.sh", "cd .; ".repeat(30));
        for command in [
            "PWDX=evi; sh ./a.sh; sh \"$PWDX\"l.sh",
            "sh a.sh; sh <>./evil.sh",
            "tee >(./evil.sh) < a.sh",
            "make -fmy.mk",
            "make -f my.mk",
            "make MAKEFILES=my.mk",
            "sh a.sh; PATH=bin:/usr/bin chk",
            "sh ./check{1,2}.sh",
            "sh ./check?.sh",
            &far,
            "sh a.sh || cd sub; sh c.sh",
            "false && cd sub; sh a.sh",
            "cd sub | true; sh ./a.sh",
            "sh a.sh; sh $X",
            "sh a.sh; `cat x`",
            "sh a.sh; echo \"$(./evil.sh)\"",
            "sh a.sh; (./evil.sh)",
            "sh a.sh & ./evil.sh",
            "sh a.sh ./evil.sh",
            "sh a.sh --with=./evil.sh",
            "sh -c './a.sh'",
            "sh -e a.sh",
            "cat evil.sh | sh",
            "sh a.sh; sh gone.sh",
            "sh a.sh; gone/x.sh",
            "sh a.sh; eval x",
            "sh a.sh; if true; then ./evil.sh; fi",
            "sh a.sh; npx evil",
            "sh a.sh; npm exec evil",
            "sh a.sh; . evil.sh",
            "sh '$PWD/a.sh'; sh a.sh",
            r"sh a.sh; sh \$PWD/evil.sh",
            "sh a.sh; sh 'evil.sh",
            "sh a.sh\r",
            "sh \u{1}/a.sh",
            "sh ~/a.sh; sh a.sh",
            "/opt/x/check.sh",
            // Understood once, and not worth the risk.
            "cd sub && cd deep; sh d.sh",
            "cd sub && sh \"$PWD\"/c.sh",
            r"sh my\ dir/b.sh",
            "sh a.sh # as always",
            "sh a.sh > out.log",
            "python3 -m tools.check --fast",
            "node ./x",
            "make check",
            "npm run lint || exit 2",
            // From reviews.
            "cd 'my dir' && sh $PWD/b.sh",
            "cd sub && cd .. && sh a.sh",
            "cd sub/.. && sh a.sh",
            "cd sub && cd - && sh a.sh",
            "cd sub && sh \"$(git rev-parse --show-toplevel)/a.sh\"",
            "sh a.sh; echo hi &>o ./evil.sh",
            "sh a.sh; bun run lint",
            "sh a.sh; yarn run evil",
            "sh a.sh; deno task lint",
            "../../../../../../../../../../../../usr/bin/env python3 -mevil",
            "sh ../../../../../../../../../../../../etc/profile",
            "sh a.sh; ./tool python3 -mevil",
            "sh '~/a.sh'",
            "sh a.sh '~/evil.sh'",
            "sh a.sh\u{1}",
            "sh a.sh '\u{1}'",
            "sh a.sh \"\u{2}/evil.sh\"",
            // What is nearly one of the forms.
            "sh a.sh 2>/dev/nullx",
            "sh a.sh 2>&1x",
            "sh a.sh >&2",
            "sh a.sh || true",
            "sh a.sh\n./evil.sh",
            "sh $CLAUDE_PROJECT_DIRx/a.sh; sh a.sh",
            "sh a.sh; sh x$CLAUDE_PROJECT_DIR/a.sh",
            "sh a.sh; sh \"x$CLAUDE_PROJECT_DIR/a.sh\"",
            "sh a.sh; sh ${CLAUDE_PROJECT_DIR}x/a.sh",
            "X=./evil.sh sh a.sh",
            "sh a.sh; X=./evil.sh",
            "sh a.sh; ;",
            "sh a.sh; node inspect evil",
            "echo hi",
            "",
        ] {
            assert!(!all(d.path(), command, None).1, "{command}");
        }
        for args in [&["-r", "./x.js"][..], &["./x.js", "\u{1}/evil.sh"], &["\u{1}/x.js"]] {
            assert!(!all(d.path(), "node", Some(args)).1, "{args:?}");
        }
    }

    /// Otherwise a formatter would switch itself off by its own work.
    #[test]
    fn only_what_runs_counts() {
        let d = project();
        for (command, files) in [
            ("npx prettier --check src/*.ts", &[][..]),
            ("npx tsc -p . src/main.ts", &[]),
            ("node node_modules/.bin/eslint src/main.ts", &[]),
            ("python3 -m black tools/check.py", &[]),
            ("sh a.sh src/main.ts evil.sh", &["a.sh"]),
            ("cat src/main.ts package.json", &[]),
            ("echo a.sh > check1.sh", &[]),
            // Without being sure of it, what probably runs still counts.
            ("sh -e a.sh", &["a.sh"]),
            ("sh -c 'cd sub && ./c.sh'", &["sub/c.sh"]),
            ("timeout 5 env X=1 ./a.sh", &["a.sh"]),
            ("if true; then ./evil.sh; fi", &["evil.sh"]),
            ("tee >(./evil.sh) < a.sh", &["a.sh", "evil.sh"]),
            ("sh < a.sh", &["a.sh"]),
            ("node -r ./x.js src/main.ts", &["src/main.ts", "x.js"]),
            (". ./a.sh", &["a.sh"]),
            ("bun run src/main.ts", &["src/main.ts"]),
            ("bun run lint", &["package.json"]),
            ("sh a.sh; echo hi &>o ./evil.sh", &["a.sh", "evil.sh"]),
            ("sh a.sh 2>&1; ./evil.sh", &["a.sh", "evil.sh"]),
            ("cd 'my dir' && sh $PWD/b.sh", &["my dir/b.sh"]),
        ] {
            assert_eq!(all(d.path(), command, None).0, files, "{command}");
        }
    }

    #[test]
    fn a_line_of_any_shape_is_read_soon() {
        let d = project();
        let begun = std::time::Instant::now();
        for part in ["! ", "exec ", "sh a.sh;", "a ", "(", "'", "sh -c '", "$PWD", "cd sub;"] {
            all(d.path(), &part.repeat((1 << 20) / part.len()), None);
            assert!(begun.elapsed() < std::time::Duration::from_secs(20), "{part}");
        }
    }
}
