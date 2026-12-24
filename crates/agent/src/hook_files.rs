//! What the command of a hook runs, as far as the command itself tells it.
//!
//! Only a few forms are understood. Files that certainly or probably run are
//! collected; of everything else it is only known that it is not understood.
use crate::command::base_name;
use crate::policy::normalize;
use crate::rules::{roots, unwrap};
use healix_core::brand;
use healix_core::settings::{Hook, expand_home};
use regex::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Of the commands in a line, and of the words in a command.
const MAX_PARTS: usize = 200;
const MAX_WORD: usize = 4096;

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
    let mut r = Runs { at, base: at.workspace.clone(), files: BTreeSet::new(), clear: true };
    match &h.args {
        Some(args) => {
            let all = std::iter::once(&h.command).chain(args);
            let all: Vec<String> = all.map(|a| a.replace("${CLAUDE_PROJECT_DIR}", WORKSPACE)).collect();
            r.command(&all);
        }
        None => r.line(&h.command),
    }
    let clear = r.clear && !r.files.is_empty();
    (r.files, clear)
}

/// What stands for a directory until it is known which one that is.
const WORKSPACE: &str = "\u{1}";
const HERE: &str = "\u{2}";
const TOP: &str = "\u{3}";
fn is_mark(c: char) -> bool {
    matches!(c, '\u{1}'..='\u{3}')
}

fn marked(line: &str) -> String {
    static FORMS: LazyLock<[(Regex, &str); 3]> = LazyLock::new(|| {
        let own = brand::env_name("PROJECT_DIR");
        let form = |names: &str| {
            let more = if cfg!(windows) { format!(r"|\$env:(?:{names})\b|%(?:{names})%") } else { String::new() };
            Regex::new(&format!(r"\$\{{(?:{names})\}}|\$(?:{names})\b{more}")).expect("static pattern")
        };
        let top = Regex::new(r"\$\(git rev-parse --show-toplevel\)").expect("static pattern");
        [(form(&format!("CLAUDE_PROJECT_DIR|{own}")), WORKSPACE), (form("PWD"), HERE), (top, TOP)]
    });
    FORMS.iter().fold(line.to_string(), |s, (form, mark)| form.replace_all(&s, *mark).into_owned())
}

/// The simple commands of a line for a shell, and whether a shell certainly
/// reads it like that. With each command, whether what follows runs after it in
/// the same shell. `breaks`: a directory of the project falls into words.
fn split(line: &str, breaks: bool) -> (Vec<(Vec<String>, bool)>, bool) {
    let (mut all, mut words, mut clear) = (vec![], vec![], true);
    let mut word: Option<String> = None;
    // The next word is where output goes.
    let mut target = false;
    let mut it = line.chars().peekable();
    loop {
        let c = it.next();
        if c.is_none_or(|c| " \t\n;&|<>()`".contains(c))
            && let Some(w) = word.take()
        {
            let descriptor = matches!(c, Some('<' | '>')) && w.chars().all(|c| c.is_ascii_digit());
            if !descriptor && !std::mem::take(&mut target) {
                words.push(w);
            }
        }
        match c {
            Some(' ' | '\t') => {}
            // `&> file`
            Some('&') if it.peek() == Some(&'>') => {}
            None | Some('\n' | ';' | '&' | '|' | '(' | ')' | '`') => {
                let twice = matches!(c, Some('&' | '|')) && it.next_if(|n| Some(*n) == c).is_some();
                clear &= match c {
                    Some('&') => twice,
                    c => !matches!(c, Some('(' | ')' | '`')),
                };
                if !words.is_empty() {
                    all.push((std::mem::take(&mut words), matches!(c, None | Some('\n' | ';' | '&'))));
                }
                target = false;
                if c.is_none() {
                    return (all, clear);
                }
            }
            Some('>') => {
                while it.next_if(|c| ">&|".contains(*c)).is_some() {}
                target = true;
            }
            // A shell may run what it reads there.
            Some('<') => {
                while it.next_if(|c| "<>&".contains(*c)).is_some() {}
                clear = false;
                all.push((std::mem::take(&mut words), false));
                words.push(".".into());
            }
            Some('#') if word.is_none() => while it.next_if(|c| *c != '\n').is_some() {},
            Some('\'') => {
                let word = word.get_or_insert_default();
                loop {
                    match it.next() {
                        Some('\'') => break,
                        Some(c) => {
                            clear &= !is_mark(c);
                            word.push(c);
                        }
                        None => {
                            clear = false;
                            break;
                        }
                    }
                }
            }
            Some('"') => {
                let word = word.get_or_insert_default();
                loop {
                    match it.next() {
                        Some('"') => break,
                        Some('\\') => match it.next_if(|c| "$`\"\\\n".contains(*c)) {
                            Some('\n') => {}
                            Some(c) => word.push(c),
                            None => {
                                clear &= !it.peek().is_some_and(|c| is_mark(*c));
                                word.push('\\');
                            }
                        },
                        Some(c) => {
                            clear &= !matches!(c, '$' | '`');
                            word.push(c);
                        }
                        None => {
                            clear = false;
                            break;
                        }
                    }
                }
            }
            Some('\\') if !cfg!(windows) => match it.next() {
                Some('\n') | None => {}
                Some(c) => {
                    clear &= !is_mark(c);
                    word.get_or_insert_default().push(c);
                }
            },
            Some(c) => {
                clear &= !"$*?[]{}~".contains(c) && !(c.is_whitespace() || is_mark(c) && breaks);
                word.get_or_insert_default().push(c);
            }
        }
    }
}

struct Runs<'a> {
    at: &'a Places,
    /// Where relative names begin.
    base: PathBuf,
    files: BTreeSet<PathBuf>,
    clear: bool,
}
impl Runs<'_> {
    fn line(&mut self, line: &str) {
        let odd = |c: char| c.is_whitespace() || "*?[]\\".contains(c);
        let breaks = [&self.at.workspace, &self.at.top].iter().any(|d| d.to_string_lossy().contains(odd));
        let (commands, clear) = split(&marked(line), breaks);
        // The rules of the shells of Windows are others.
        self.clear &= clear && !cfg!(windows) && !line.contains(is_mark) && commands.len() <= MAX_PARTS;
        let mut first = true;
        for (words, goes_on) in commands.into_iter().take(MAX_PARTS) {
            // `cd sub && ./check.sh`
            if words.first().is_some_and(|w| w == "cd") {
                let to = words.get(1).filter(|_| words.len() == 2).map(|w| self.place(w));
                let to = to.and_then(|w| self.at.real(&self.base, &w)).filter(|d| d.is_dir());
                self.clear &= first && goes_on && to.is_some();
                self.base = to.unwrap_or_else(|| self.base.clone());
                continue;
            }
            first = false;
            self.command(&words);
        }
    }

    /// The word with its directories. One that is too long for a path is empty.
    fn place(&mut self, word: &str) -> String {
        let marks = [(WORKSPACE, &self.at.workspace), (HERE, &self.base), (TOP, &self.at.top)];
        let few = word.len() <= MAX_WORD && word.chars().filter(|c| is_mark(*c)).count() <= 2;
        self.clear &= few;
        if !few {
            return String::new();
        }
        marks.iter().fold(word.to_string(), |w, (m, dir)| w.replace(m, &dir.to_string_lossy()))
    }

    fn command(&mut self, words: &[String]) {
        let all: Vec<String> = words.iter().take(MAX_PARTS).map(|w| self.place(w)).collect();
        self.clear &= words.len() <= MAX_PARTS;
        let mut words = &all[..];
        // What stands before a command, such as `then`, `X=1` or `timeout 5`.
        while let Some(inner) = match words {
            [w, rest @ ..] if ["if", "then", "elif", "else", "while", "until", "do", "!", "{"].contains(&&w[..]) => {
                Some(rest)
            }
            _ => unwrap(words, true),
        } {
            self.clear = false;
            words = inner;
        }
        let Some((program, args)) = words.split_first() else { return };
        // `python3.12`
        let name = base_name(program);
        let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        let interprets = ["sh", "bash", "dash", "zsh", "ksh", "pwsh", "powershell", "python", "node", "ruby", "perl"]
            .contains(&name)
            || ["php", "tsx", "bun", "deno"].contains(&name);
        let system = ["/bin/", "/usr/bin/"].iter().any(|d| program.strip_prefix(d).is_some_and(|n| !n.contains('/')));
        if program.contains(['/', '\\']) && !system {
            let mut files = self.find(program);
            self.clear &= !files.is_empty() && !interprets;
            // An interpreter from elsewhere is no part of the project.
            files.retain(|f| !interprets || self.at.within(f));
            self.files.extend(files);
            if !interprets {
                return self.only_data(args);
            }
        }
        match name {
            _ if program == "." || name == "source" => {
                self.clear &= args.first().is_some_and(|a| a.contains('/'));
                self.script(args);
            }
            "sh" | "bash" | "dash" | "zsh" | "ksh" if args.first().is_some_and(|a| a == "-c") => {
                self.clear = false;
                args.get(1).into_iter().for_each(|a| self.line(a));
            }
            "python" if args.first().is_some_and(|a| a == "-m") => self.module(&args[1..]),
            // These run what another file says.
            "npm" | "pnpm" | "yarn" => {
                let script = args.first().is_some_and(|a| matches!(&a[..], "run" | "run-script" | "test"));
                self.recipes(&["package.json"], args, script);
            }
            "make" => self.recipes(&["Makefile", "makefile", "GNUmakefile"], args, true),
            "just" => self.recipes(&["justfile", "Justfile", ".justfile"], args, true),
            _ if interprets => self.script(args),
            // These run nothing.
            "echo" | "printf" | "true" | "false" | ":" | "exit" => {}
            "cat" | "grep" | "jq" | "test" => self.only_data(args),
            _ => self.clear = false,
        }
    }

    /// The files that a word means where a program is expected. Interpreters
    /// add endings and names by themselves.
    fn find(&mut self, word: &str) -> Vec<PathBuf> {
        const ENDINGS: [&str; 10] = ["js", "mjs", "cjs", "ts", "py", "rb", "ps1", "cmd", "bat", "exe"];
        if word.is_empty() || word.starts_with('-') {
            return vec![];
        }
        let bases = std::iter::once(&self.base).chain(&self.at.roots);
        for (i, base) in bases.enumerate() {
            let Some(p) = self.at.real(base, word) else { continue };
            let mut found: Vec<PathBuf> = if p.is_file() {
                vec![p]
            } else if p.is_dir() {
                self.clear = false;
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
                // Only what lies where the command runs is what it means.
                self.clear &= i == 0;
                return found;
            }
        }
        vec![]
    }

    /// The script of an interpreter: its first argument, or the one after options.
    fn script(&mut self, args: &[String]) {
        for (i, a) in args.iter().enumerate() {
            let files = self.find(a);
            if files.is_empty() {
                // That is the script, only not here. `bun run a.ts`
                if i == 0 && !a.starts_with('-') && a != "run" {
                    break;
                }
                continue;
            }
            self.files.extend(files);
            if i == 0 {
                return self.only_data(&args[1..]);
            }
            self.clear = false;
            // `node --require ./a.js ./b.js`
            if !args[i - 1].starts_with('-') {
                return;
            }
        }
        self.clear = false;
    }

    /// `python -m tools.check`. A package runs its `__init__.py` before that.
    fn module(&mut self, args: &[String]) {
        let Some((name, rest)) = args.split_first() else { return self.clear = false };
        let p = self.base.join(name.replace('.', "/"));
        let mut found = vec![p.with_extension("py"), p.join("__main__.py")];
        found.retain(|f| f.is_file());
        self.clear &= !found.is_empty();
        if !found.is_empty() {
            let packages = p.ancestors().take_while(|d| *d != self.base);
            found.extend(packages.map(|d| d.join("__init__.py")).filter(|f| f.is_file()));
        }
        self.files.extend(found.iter().map(|f| normalize(f)));
        self.only_data(rest);
    }

    fn recipes(&mut self, files: &[&str], args: &[String], understood: bool) {
        let found: Vec<PathBuf> = files.iter().map(|f| self.base.join(f)).filter(|f| f.is_file()).collect();
        self.clear &= understood && !found.is_empty() && !args.iter().any(|a| a.starts_with('-') || a.contains('='));
        self.files.extend(found.iter().map(|f| normalize(f)));
        self.only_data(args);
    }

    /// Arguments that name something of the project may be run by the program.
    fn only_data(&mut self, args: &[String]) {
        for a in args {
            let parts = [Some(&a[..]), a.split_once('=').map(|p| p.1), a.strip_prefix('-').and_then(|a| a.get(1..))];
            let mut parts = parts.into_iter().flatten().filter(|p| !p.is_empty());
            self.clear &= !parts.any(|p| self.at.real(&self.base, p).is_some_and(|p| p.exists()));
        }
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
        let name = |f: &PathBuf| f.strip_prefix(normalize(ws)).unwrap().to_string_lossy().replace('\\', "/");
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
            ("./a.sh --strict \"two words\" >> out.log 2>&1", &["a.sh"]),
            (&abs, &["a.sh"]),
            ("sh \"$CLAUDE_PROJECT_DIR\"/a.sh && sh \"${PWD}/evil.sh\"", &["a.sh", "evil.sh"]),
            ("cd sub && cd deep; sh d.sh", &["sub/deep/d.sh"]),
            ("cd sub && sh \"$PWD\"/c.sh", &["sub/c.sh"]),
            (r"sh my\ dir/b.sh # as always", &["my dir/b.sh"]),
            ("jq -r .tool_input.file_path | /usr/bin/python3 tools/check.py", &["tools/check.py"]),
            ("python3 -m tools.check --fast", &["tools/__init__.py", "tools/check.py"]),
            ("node ./x", &["x.js"]),
            ("make check", &["Makefile"]),
            ("npm run lint || exit 2", &["package.json"]),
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
            "echo hi",
            "",
        ] {
            assert!(!all(d.path(), command, None).1, "{command}");
        }
        assert!(!all(d.path(), "node", Some(&["-r", "./x.js"])).1);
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
