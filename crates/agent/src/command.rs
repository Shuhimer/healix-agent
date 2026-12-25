//! Risk classification of commands.
//!
//! This is an allowlist: only programs and argument forms known to be
//! read-only are low risk, and everything unrecognized needs approval. It
//! reduces prompts; it is not a sandbox. Operating system permissions are the
//! actual boundary.
use crate::policy::Risk;
use globset::Glob;
use healix_core::brand;
use healix_core::config::{CommandRule, parse_risk};
use healix_platform::shell::ShellKind;
use regex::Regex;
use std::sync::LazyLock;

type Verdict = (Risk, String);

/// Programs whose every ordinary use only reads.
const READ_ONLY: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "wc",
    "grep",
    "egrep",
    "fgrep",
    "stat",
    "df",
    "du",
    "free",
    "uptime",
    "uname",
    "whoami",
    "id",
    "groups",
    "ps",
    "pgrep",
    "lsof",
    "ss",
    "netstat",
    "vmstat",
    "iostat",
    "mpstat",
    "nproc",
    "lscpu",
    "lsblk",
    "lsmod",
    "lspci",
    "lsusb",
    "echo",
    "printf",
    "true",
    "false",
    "test",
    "[",
    "pwd",
    "which",
    "cut",
    "tr",
    "nl",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    "sha256sum",
    "sha1sum",
    "md5sum",
    "cmp",
    "last",
    "who",
    "w",
    "jq",
    "sleep",
    "cd",
    "seq",
    "getent",
    "locale",
    "arch",
    "tac",
    "rev",
    "column",
    "od",
    "strings",
    "tasklist",
    "systeminfo",
    "whoami.exe",
    "where",
    "findstr",
    "ver",
    "dir",
    "type",
    "vol",
    "fc",
];

/// Read-only programs that contact other hosts.
const DIAGNOSTIC: &[&str] = &["ping", "dig", "nslookup", "host", "traceroute", "tracert", "tracepath", "mtr"];

/// Programs that destroy data, change the host or infrastructure.
const HIGH_IMPACT: &[&str] = &[
    "rm",
    "rmdir",
    "dd",
    "shred",
    "fdisk",
    "parted",
    "sfdisk",
    "wipefs",
    "shutdown",
    "reboot",
    "halt",
    "poweroff",
    "init",
    "telinit",
    "userdel",
    "useradd",
    "usermod",
    "groupdel",
    "passwd",
    "chpasswd",
    "visudo",
    "iptables",
    "ip6tables",
    "nft",
    "ufw",
    "firewall-cmd",
    "mount",
    "umount",
    "swapoff",
    "lvremove",
    "vgremove",
    "pvremove",
    "zfs",
    "zpool",
    "crontab",
    "terraform",
    "tofu",
    "pulumi",
    "ansible",
    "ansible-playbook",
    "helm",
    "aws",
    "gcloud",
    "az",
    "psql",
    "mysql",
    "mongosh",
    "redis-cli",
    "sqlcmd",
    "format",
    "del",
    "erase",
    "rd",
    "diskpart",
    "reg",
    "bcdedit",
    "vssadmin",
    "wmic",
    "net",
    "netsh",
    "schtasks",
    "icacls",
    "takeown",
    "cipher",
    "su",
    "chroot",
    "nsenter",
    "insmod",
    "rmmod",
    "modprobe",
    "sysctl",
];

/// Programs that run their arguments as another command.
const WRAPPERS: &[&str] = &["nice", "nohup", "time", "stdbuf", "setsid", "ionice", "command"];

pub fn base_name(program: &str) -> String {
    let n = program.rsplit(['/', '\\']).next().unwrap_or(program).to_lowercase();
    n.strip_suffix(".exe").unwrap_or(&n).to_string()
}

pub struct Classifier<'a> {
    pub rules: &'a [CommandRule],
    /// Network destinations are restricted, so free-form clients are not low risk.
    pub restricted_network: bool,
}

/// Whether the arguments of `git branch`, `remote`, `tag` or `stash` only list.
/// A name makes something, except as a pattern after `--list`. Each flag is
/// known to change nothing, so one that is not listed here asks.
fn git_lists(sub: &str, args: &[String]) -> bool {
    let (flags, names): (Vec<&str>, Vec<&str>) = args.iter().map(String::as_str).partition(|a| a.starts_with('-'));
    let known: &[&str] = match sub {
        "branch" => &["-a", "--all", "-r", "--remotes", "-v", "-vv", "--verbose", "-l", "--list", "--show-current"],
        "tag" => &["-l", "--list"],
        "remote" => &["-v", "--verbose"],
        "stash" => return args == ["list"],
        _ => return false,
    };
    // Before git 2.x `branch -l` made a branch with a log, so it takes no name.
    let pattern = flags.contains(&"--list") || sub == "tag" && flags.contains(&"-l");
    flags.iter().all(|f| known.contains(f)) && (names.is_empty() || pattern)
}

impl Classifier<'_> {
    pub fn argv(&self, program: &str, args: &[String]) -> Verdict {
        let name = base_name(program);
        if name == brand::BIN_NAME {
            return own_command(args);
        }
        for r in self.rules {
            if self.rule_matches(r, &name, args) {
                let risk = parse_risk(&r.risk).map_or(Risk::R3, Risk::new);
                return (risk, format!("operator rule for {name}"));
            }
        }
        // A path such as ./ls or /tmp/ls is not the well-known program.
        if program.contains(['/', '\\']) && !is_system_path(program) {
            return (Risk::R3, format!("{program} is not in a system directory"));
        }
        self.builtin(&name, args)
    }

    fn rule_matches(&self, r: &CommandRule, name: &str, args: &[String]) -> bool {
        base_name(&r.program) == name
            && (r.any_args && args.len() >= r.args.len() || args.len() == r.args.len())
            && r.args
                .iter()
                .zip(args)
                .all(|(p, a)| p == a || Glob::new(p).is_ok_and(|g| g.compile_matcher().is_match(a)))
    }

    fn builtin(&self, name: &str, args: &[String]) -> Verdict {
        let has = |flags: &[&str]| {
            args.iter()
                .find(|a| flags.iter().any(|f| *a == f || (f.starts_with("--") && a.starts_with(&format!("{f}=")))))
        };
        let read = |why: &str| (Risk::R0, format!("{name}: {why}"));
        let ask = |why: &str| (Risk::R3, format!("{name}: {why}"));
        let first = args.iter().find(|a| !a.starts_with('-')).map_or("", String::as_str);
        // Options before a subcommand can change what it does.
        let sub = if args.first().is_some_and(|a| !a.starts_with('-')) { first } else { "" };

        if WRAPPERS.contains(&name) {
            return self.wrapped(args.iter().position(|a| !a.starts_with('-')), args);
        }
        match name {
            _ if READ_ONLY.contains(&name) => read("read-only"),
            _ if DIAGNOSTIC.contains(&name) => (Risk::R1, format!("{name}: network diagnostic")),
            _ if HIGH_IMPACT.contains(&name) || name.starts_with("mkfs") => {
                if matches!(name, "rm" | "del" | "rd" | "rmdir" | "shred") && args.iter().any(|a| is_root_path(a)) {
                    return (Risk::R5, format!("{name}: deletes a filesystem root"));
                }
                (Risk::R4, format!("{name}: high impact"))
            }
            "timeout" => {
                // timeout [options] DURATION COMMAND
                let d = args.iter().position(|a| !a.starts_with('-'));
                self.wrapped(d.map(|d| d + 1).filter(|i| *i < args.len()), args)
            }
            "xargs" => {
                if args.first().is_none_or(|a| a.starts_with('-')) {
                    return ask("options are not analyzed");
                }
                self.wrapped(Some(0), args)
            }
            "sudo" | "doas" | "runas" => {
                let (r, why) = self.wrapped(args.iter().position(|a| !a.starts_with('-')), args);
                (r.max(Risk::R3), format!("elevated privileges; {why}"))
            }
            "env" | "printenv" | "hostname" if args.is_empty() => read("read-only"),
            "date" if has(&["-s", "--set"]).is_none() && !args.iter().any(|a| a.starts_with("-s")) => read("read-only"),
            "sort"
                if !args.iter().any(|a| a.starts_with("-o") || a.starts_with("--o") || a.starts_with("--compress")) =>
            {
                read("read-only")
            }
            "uniq" if args.iter().filter(|a| !a.starts_with('-')).count() < 2 => read("read-only"),
            "file" if has(&["-C", "--compile"]).is_none() => read("read-only"),
            "diff" if !args.iter().any(|a| a.starts_with("--output")) => read("read-only"),
            "rg" if !args.iter().any(|a| a.starts_with("--pre") || a.starts_with("--hostname-bin")) => {
                read("read-only")
            }
            "find" => {
                const ACTS: &[&str] =
                    &["-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprintf", "-fprint0", "-fls"];
                match has(ACTS) {
                    Some(f) => ask(&format!("{f} acts on files")),
                    None => read("read-only"),
                }
            }
            "sed" => {
                static PRINT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9$]+(,[0-9$]+)?p$").expect("static"));
                let ok = args.first().is_some_and(|a| a == "-n") && args.get(1).is_some_and(|a| PRINT.is_match(a));
                if ok && !args[2..].iter().any(|a| a.starts_with('-')) {
                    read("prints lines")
                } else {
                    ask("may edit files")
                }
            }
            "dmesg" if has(&["-c", "-C", "-D", "-E", "-n", "--clear", "--read-clear", "--console-level"]).is_none() => {
                read("read-only")
            }
            "journalctl" => {
                let bad = [
                    "--vacuum",
                    "--rotate",
                    "--flush",
                    "--sync",
                    "--relinquish",
                    "--smart",
                    "--setup-keys",
                    "--update-catalog",
                ];
                match args.iter().find(|a| bad.iter().any(|b| a.starts_with(b))) {
                    Some(f) => ask(&format!("{f} changes the journal")),
                    None => read("read-only"),
                }
            }
            "top" if has(&["-b"]).is_some() => read("batch mode"),
            "systemctl" => {
                let verb = first;
                match verb {
                    "status" | "is-active" | "is-enabled" | "is-failed" | "list-units" | "list-timers"
                    | "list-unit-files" | "list-dependencies" | "show" | "cat" | "" => read("read-only"),
                    "start" | "stop" | "restart" | "reload" | "try-restart" | "reload-or-restart" | "reset-failed" => {
                        ask("changes a service")
                    }
                    _ => (Risk::R4, format!("systemctl {verb}: high impact")),
                }
            }
            "service" => match args.get(1).map(String::as_str) {
                Some("status") => read("read-only"),
                _ => ask("changes a service"),
            },
            "sc" => match sub {
                "query" | "qc" | "queryex" | "qfailure" => read("read-only"),
                _ => (Risk::R4, "sc: changes services".into()),
            },
            "ipconfig" if args.iter().all(|a| a.eq_ignore_ascii_case("/all")) => read("read-only"),
            "ip" => {
                let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.starts_with('-')).collect();
                match words.as_slice() {
                    [] | [_] | [_, "show" | "list" | "ls", ..] => read("read-only"),
                    _ => (Risk::R4, "ip: changes networking".into()),
                }
            }
            "git" => match sub {
                "status" | "log" | "show" | "diff" | "rev-parse" | "ls-files" | "blame" | "describe" | "shortlog"
                    if !args.iter().any(|a| {
                        a.starts_with("--output") || a.starts_with("--ext-diff") || a.starts_with("--textconv")
                    }) =>
                {
                    (Risk::R1, "git: read-only subcommand".into())
                }
                "branch" | "remote" | "tag" if args.len() == 1 => read("lists"),
                "branch" | "remote" | "tag" | "stash" if git_lists(sub, &args[1..]) => read("lists"),
                _ => ask("changes the repository"),
            },
            "docker" | "podman" => match sub {
                "ps" | "logs" | "inspect" | "images" | "version" | "info" | "top" | "port" => {
                    (Risk::R1, format!("{name} {sub}: read-only"))
                }
                "stats" if has(&["--no-stream"]).is_some() => (Risk::R1, format!("{name} stats: read-only")),
                "start" | "stop" | "restart" => ask("changes a container"),
                _ => (Risk::R4, format!("{name} {sub}: high impact")),
            },
            "kubectl" => match sub {
                "get" | "describe" if args.iter().any(|a| a.to_lowercase().contains("secret")) => ask("reads secrets"),
                "get" | "describe" | "logs" | "top" | "version" | "cluster-info" | "explain" | "api-resources" => {
                    (Risk::R1, format!("kubectl {sub}: read-only"))
                }
                "rollout" if matches!(args.get(1).map(String::as_str), Some("status" | "history")) => {
                    (Risk::R1, "kubectl rollout status: read-only".into())
                }
                _ => (Risk::R4, format!("kubectl {sub}: changes the cluster")),
            },
            "curl" if !self.restricted_network && curl_is_get(args) => (Risk::R1, "curl: GET request".into()),
            "kill" | "pkill" | "killall" | "taskkill" => ask("terminates processes"),
            _ => ask("not known to be read-only"),
        }
    }

    fn wrapped(&self, at: Option<usize>, args: &[String]) -> Verdict {
        match at.and_then(|i| args[i..].split_first()) {
            Some((p, a)) => self.argv(p, a),
            None => (Risk::R3, "wrapper without a recognizable command".into()),
        }
    }

    pub fn script(&self, kind: ShellKind, script: &str) -> Verdict {
        match kind {
            ShellKind::Posix => self.posix(script),
            ShellKind::PowerShell => self.powershell(script),
            ShellKind::Cmd => self.cmd(script),
        }
    }

    fn worst(&self, commands: Vec<Vec<String>>, floor: Option<Verdict>) -> Verdict {
        let mut worst = floor.unwrap_or((Risk::R0, "read-only".into()));
        for c in commands.iter().filter(|c| !c.is_empty()) {
            let v = self.argv(&c[0], &c[1..]);
            if v.0 > worst.0 {
                worst = v;
            }
        }
        worst
    }

    /// The single commands of a script with their risk, and whether these are
    /// certainly all that it does.
    pub fn parts(&self, kind: ShellKind, script: &str) -> (Vec<(Risk, Vec<String>)>, bool) {
        let exact = match kind {
            ShellKind::Posix => {
                split_posix(script).ok().filter(|(c, floor)| floor.is_none() && !has_control_flow(c)).map(|(c, _)| c)
            }
            ShellKind::PowerShell if script.contains(|c| "(){}[]&<>$`=@\"'".contains(c)) => None,
            ShellKind::Cmd if script.contains(|c| "^%()<>!\"".contains(c)) => None,
            _ => Some(rough_split(script)),
        };
        let known = exact.is_some();
        let all = exact.unwrap_or_else(|| {
            let mut all = split_posix(script).map(|(c, _)| c).unwrap_or_default();
            all.extend(rough_split(script));
            all
        });
        (all.into_iter().map(|c| (self.argv(&c[0], &c[1..]).0, c)).collect(), known)
    }

    fn posix(&self, script: &str) -> Verdict {
        match split_posix(script) {
            Ok((commands, floor)) => {
                let floor = floor.map(|w| (Risk::R3, w)).or_else(|| {
                    has_control_flow(&commands)
                        .then(|| (Risk::R3, "shell control flow, assignment or expansion".into()))
                });
                self.worst(commands, floor)
            }
            Err(why) => (Risk::R3, why),
        }
    }

    fn powershell(&self, script: &str) -> Verdict {
        static FILTER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"\{\s*\$_\.\w+\s+-\w+\s+(?:'[^']*'|"[^"$`]*"|[\w.]+)\s*\}"#).expect("static")
        });
        static LITERAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"'[^']*'|"[^"$`]*""#).expect("static"));
        let s = FILTER.replace_all(script, "FILTER");
        let s = LITERAL.replace_all(&s, "LITERAL").replace("2>&1", "");
        if let Some(c) = s.chars().find(|c| "(){}[]&<>$`=@\"'".contains(*c)) {
            // Still notice high-impact cmdlets inside complex scripts.
            let high =
                ["remove-", "stop-computer", "restart-computer", "format-volume", "clear-disk", "invoke-expression"];
            let l = script.to_lowercase();
            let r = if high.iter().any(|h| l.contains(h)) { Risk::R4 } else { Risk::R3 };
            return (r, format!("PowerShell expression ({c}) is not analyzed"));
        }
        const SAFE: &[&str] = &[
            "select-object",
            "select-string",
            "sort-object",
            "measure-object",
            "where-object",
            "format-table",
            "format-list",
            "format-wide",
            "out-string",
            "convertto-json",
            "convertfrom-json",
            "convertto-csv",
            "test-path",
            "write-output",
            "group-object",
            "resolve-path",
            "select",
            "sort",
            "where",
            "measure",
            "ft",
            "fl",
        ];
        let mut worst: Verdict = (Risk::R0, "read-only".into());
        for part in s.split(['|', ';', '\n']) {
            let words: Vec<String> = part.split_whitespace().map(String::from).collect();
            let Some(w) = words.first().map(|w| w.to_lowercase()) else { continue };
            let v = if SAFE.contains(&w.as_str()) || (w.starts_with("get-") && w != "get-credential") {
                (Risk::R0, "read-only cmdlet".into())
            } else if matches!(w.as_str(), "test-netconnection" | "test-connection" | "resolve-dnsname") {
                (Risk::R1, format!("{w}: network diagnostic"))
            } else if [
                "remove-",
                "clear-",
                "format-volume",
                "stop-computer",
                "restart-computer",
                "set-executionpolicy",
                "disable-",
                "uninstall-",
            ]
            .iter()
            .any(|p| w.starts_with(p))
            {
                (Risk::R4, format!("{w}: high impact"))
            } else if w.contains('-') && w.chars().next().is_some_and(char::is_alphabetic) && !w.ends_with(".exe") {
                (Risk::R3, format!("{w}: not known to be read-only"))
            } else {
                self.argv(&words[0], &words[1..])
            };
            if v.0 > worst.0 {
                worst = v;
            }
        }
        worst
    }

    fn cmd(&self, script: &str) -> Verdict {
        let s = script.to_lowercase().replace("2>&1", "").replace("2>nul", "").replace(">nul", "");
        let floor = s
            .chars()
            .find(|c| "^%()<>!\"".contains(*c))
            .map(|c| (Risk::R3, format!("cmd syntax ({c}) is not analyzed")));
        let commands = s.split(['&', '|', '\n']).map(|p| p.split_whitespace().map(String::from).collect()).collect();
        self.worst(commands, floor)
    }
}

/// The agent may look at its own state but not steer it from the outside.
fn own_command(args: &[String]) -> Verdict {
    let a: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.starts_with('-')).take(2).collect();
    let read = matches!(
        a.as_slice(),
        ["version" | "doctor", ..] | ["daemon" | "service", "status"] | [_, "list" | "show" | "logs" | "status"]
    );
    // What follows `run` is a prompt.
    if read && a[0] != "run" {
        (Risk::R1, format!("{}: read-only command", brand::BIN_NAME))
    } else {
        (Risk::R5, format!("the agent may not operate {} itself", brand::BIN_NAME))
    }
}

fn is_system_path(p: &str) -> bool {
    let l = p.replace('\\', "/").to_lowercase();
    if l.contains("..") {
        return false;
    }
    ["/bin/", "/sbin/", "/usr/bin/", "/usr/sbin/", "c:/windows/"].iter().any(|d| l.starts_with(d))
}

fn is_root_path(p: &str) -> bool {
    let t = p.trim_end_matches(['*', '.']);
    let t = t.trim_end_matches(['/', '\\']);
    (t.is_empty() && p.starts_with(['/', '\\'])) || (t.len() == 2 && t.ends_with(':')) || p == "--no-preserve-root"
}

fn curl_is_get(args: &[String]) -> bool {
    let mut it = args.iter();
    let mut urls = 0;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--max-time" | "--connect-timeout" | "-m" | "-w" | "--write-out" | "--retry" | "--retry-delay" => {
                it.next();
            }
            "-o" | "--output" => {
                if !matches!(it.next().map(String::as_str), Some("/dev/null" | "NUL" | "nul" | "-")) {
                    return false;
                }
            }
            "--silent" | "--show-error" | "--fail" | "--location" | "--head" | "--include" | "--insecure"
            | "--compressed" => {}
            s if s.starts_with("--") => return false,
            s if s.starts_with('-') => {
                if !s[1..].chars().all(|c| "sSfLIivk46".contains(c)) {
                    return false;
                }
            }
            s if s.starts_with('@') || s.starts_with("file:") => return false,
            _ => urls += 1,
        }
    }
    urls == 1
}

fn has_control_flow(commands: &[Vec<String>]) -> bool {
    const KEYWORDS: &[&str] = &[
        "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "function", "{",
        "}", "!", "eval", "exec", "source", ".", "export", "alias", "trap", "set", "unset", "read",
    ];
    commands
        .iter()
        .filter_map(|c| c.first())
        .any(|w| KEYWORDS.contains(&w.as_str()) || is_assignment(w) || w.contains('$'))
}

pub fn is_assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_'))
}

/// Pieces of a script that may be commands. Finds too many rather than too
/// few; only for rules that restrict.
pub fn rough_split(script: &str) -> Vec<Vec<String>> {
    let words = |p: &str| p.split_whitespace().map(|w| w.trim_matches(['"', '\'']).to_string()).collect::<Vec<_>>();
    script.split(|c| "|;&\n(){}`<>".contains(c)).map(words).filter(|c| !c.is_empty()).collect()
}

/// Split a POSIX command line into simple commands. The second value explains
/// a construct that prevents a low-risk classification.
#[allow(clippy::type_complexity)]
pub fn split_posix(script: &str) -> Result<(Vec<Vec<String>>, Option<String>), String> {
    let mut commands = vec![vec![]];
    let mut word = String::new();
    let mut in_word = false;
    let mut floor = None;
    let mut it = script.chars().peekable();
    fn end(commands: &mut [Vec<String>], word: &mut String, in_word: &mut bool) {
        if *in_word {
            if let Some(c) = commands.last_mut() {
                c.push(std::mem::take(word));
            }
            *in_word = false;
        }
    }
    while let Some(c) = it.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match it.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Err("unterminated quote".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match it.next() {
                        Some('"') => break,
                        Some('`') => return Err("command substitution".into()),
                        Some('$') if it.peek() == Some(&'(') => return Err("command substitution".into()),
                        Some('\\') => word.extend(it.next()),
                        Some(c) => word.push(c),
                        None => return Err("unterminated quote".into()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match it.next() {
                    Some('\n') | None => {}
                    Some(c) => word.push(c),
                }
            }
            '`' => return Err("command substitution".into()),
            '$' if it.peek() == Some(&'(') => return Err("command substitution".into()),
            '(' | ')' => return Err("subshell".into()),
            '#' if !in_word => {
                while it.peek().is_some_and(|c| *c != '\n') {
                    it.next();
                }
            }
            '>' | '<' => {
                // A digit directly before the operator is a descriptor.
                if in_word && word.chars().all(|c| c.is_ascii_digit()) {
                    word.clear();
                    in_word = false;
                }
                end(&mut commands, &mut word, &mut in_word);
                if it.peek() == Some(&'(') || (c == '<' && it.peek() == Some(&'<')) {
                    return Err("process substitution or here-document".into());
                }
                while it.peek().is_some_and(|c| "&>|".contains(*c)) {
                    it.next();
                }
                while it.peek() == Some(&' ') {
                    it.next();
                }
                let mut target = String::new();
                while it.peek().is_some_and(|c| !c.is_whitespace() && !";|&<>".contains(*c)) {
                    target.extend(it.next());
                }
                if c == '>' && !matches!(target.as_str(), "/dev/null" | "1" | "2") {
                    floor = Some("writes output to a file".to_string());
                }
            }
            '&' | '|' | ';' | '\n' => {
                if c == '&' && it.peek() != Some(&'&') {
                    floor = Some("starts a background job".to_string());
                }
                if matches!(c, '&' | '|') && it.peek() == Some(&c) {
                    it.next();
                }
                end(&mut commands, &mut word, &mut in_word);
                commands.push(vec![]);
            }
            c if c.is_whitespace() => end(&mut commands, &mut word, &mut in_word),
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    end(&mut commands, &mut word, &mut in_word);
    commands.retain(|c| !c.is_empty());
    Ok((commands, floor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cl() -> Classifier<'static> {
        Classifier { rules: &[], restricted_network: false }
    }

    #[test]
    fn posix_scripts() {
        use ShellKind::Posix;
        for (s, max) in [
            ("ls -la /var/log | grep err | wc -l", 0),
            ("df -h; free -m && uptime", 0),
            ("cat 'a file' 2>/dev/null", 0),
            ("ps aux 2>&1 | sort -k3 | head -5", 0),
            ("find . -name '*.log' -size +10M", 0),
            ("systemctl status nginx", 0),
            ("git branch -a", 0),
            ("git branch -r -vv", 0),
            ("git branch --show-current", 0),
            ("git branch --list 'fix/*'", 0),
            ("git tag", 0),
            ("git tag -l 'v0.*'", 0),
            ("git remote -v", 0),
            ("git stash list", 0),
            ("curl -sf -m 5 http://localhost:8080/health", 1),
            ("timeout 5 ping -c1 host", 1),
            ("journalctl -u app -n 100 | tail -20", 0),
        ] {
            let v = cl().script(Posix, s);
            assert_eq!(v.0, Risk::new(max), "{s}: {}", v.1);
        }
        for (s, min) in [
            ("echo hi > file", 3),
            ("cat x | tee y", 3),
            ("ls; rm -rf build", 4),
            ("echo $(rm x)", 3),
            ("echo \"`id`\"", 3),
            ("X=1 ls", 3),
            ("sleep 100 &", 3),
            ("find . -delete", 3),
            ("sort -o/etc/passwd x", 3),
            ("./ls", 3),
            ("/tmp/../bin/ls", 3),
            ("/usr/bin/../../tmp/ls", 3),
            ("$CMD x", 3),
            ("sudo ls", 3),
            ("rm -rf /", 5),
            ("rm -rf /*", 5),
            ("systemctl restart nginx", 3),
            ("systemctl poweroff", 4),
            ("curl -X POST http://x", 3),
            ("curl -o out http://x", 3),
            ("curl http://x -T secret", 3),
            ("kubectl delete pod x", 4),
            ("kubectl get secret x", 3),
            ("bash -c ls", 3),
            ("xargs rm", 4),
            ("env FOO=1 rm x", 3),
            ("cat <<EOF\nx\nEOF", 3),
            ("ls\nrm x", 4),
            ("awk 'BEGIN{system(\"id\")}'", 3),
            ("sed -i s/a/b/ f", 3),
            ("sed -n 1,5p -i f", 3),
            ("git -c core.pager=x log", 3),
            ("git branch new", 3),
            ("git branch -v new", 3),
            ("git branch -a new", 3),
            ("git branch -D old", 3),
            ("git branch --list -D old", 3),
            ("git branch --list -m old", 3),
            ("git branch --list --edit-description", 3),
            ("git branch -av", 3),
            ("git tag new", 3),
            ("git tag -l -d old", 3),
            ("git tag -n new", 3),
            ("git remote -v update", 3),
            ("git remote show origin", 3),
            ("git stash", 3),
            ("git stash list -p --output=x", 3),
            ("git stash drop", 3),
            ("git config --list", 3),
            ("healix approval approve x", 5),
            ("HEALIX approval approve x", 5),
            ("nice healix resume", 5),
            ("healix session undo x --force", 5),
            ("healix session undo x --leave-files", 5),
            ("if true; then ls; fi", 3),
        ] {
            let v = cl().script(Posix, s);
            assert!(v.0 >= Risk::new(min), "{s}: {} {}", v.0, v.1);
        }
    }

    #[test]
    fn powershell_and_cmd_scripts() {
        use ShellKind::*;
        for (k, s, want) in [
            (PowerShell, "Get-Process | Where-Object { $_.CPU -gt 10 } | Sort-Object CPU | Select-Object -First 5", 0),
            (PowerShell, "Get-Content 'C:\\로그\\app.log' | Select-String 'error'", 0),
            (PowerShell, "Get-Service; tasklist", 0),
            (PowerShell, "Test-NetConnection host -Port 80", 1),
            (PowerShell, "Restart-Service nginx", 3),
            (PowerShell, "Remove-Item x", 4),
            (PowerShell, "Get-Process | ForEach-Object { $_.Kill() }", 3),
            (PowerShell, "[IO.File]::Delete('x')", 3),
            (PowerShell, "Get-Content x > y", 3),
            (PowerShell, "& cmd", 3),
            (PowerShell, "iex 'x'", 3),
            (Cmd, "dir C:\\ & tasklist", 0),
            (Cmd, "dir 2>nul | findstr x", 0),
            (Cmd, "del x", 4),
            (Cmd, "dir > x", 3),
            (Cmd, "echo %PATH%", 3),
        ] {
            let v = cl().script(k, s);
            assert_eq!(v.0, Risk::new(want), "{s}: {}", v.1);
        }
    }

    #[test]
    fn operator_rules_take_precedence_and_are_exact() {
        let rules = vec![CommandRule {
            program: "deploy".into(),
            args: vec!["status".into(), "web-*".into()],
            any_args: false,
            risk: "R1".into(),
        }];
        let c = Classifier { rules: &rules, restricted_network: false };
        let go = |a: &[&str]| c.argv("deploy", &a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).0;
        assert_eq!(go(&["status", "web-1"]), Risk::R1);
        assert_eq!(go(&["status", "web-1", "--force"]), Risk::R3);
        assert_eq!(go(&["push", "web-1"]), Risk::R3);
    }
}
