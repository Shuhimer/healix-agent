//! Risk classification of commands.
//!
//! This is an allowlist: only programs and argument forms known to be
//! read-only are low risk, and everything unrecognized needs approval. It
//! reduces prompts; it is not a sandbox. Operating system permissions are the
//! actual boundary. The rule for what is not understood is in ADR 59.
pub mod cmdlets;
mod programs;
pub mod windows;
mod words;

use crate::policy::Risk;
use globset::Glob;
use healix_core::brand;
use healix_core::config::{CommandRule, parse_risk};
use healix_platform::shell::ShellKind;
use programs::wrapper;
pub use programs::{git_command, options};
use regex::Regex;
use std::sync::LazyLock;
pub use words::{Script, Word};

type Verdict = (Risk, String);

/// Programs that only read, whatever they are given. `xargs` may run these, so
/// nothing belongs here that writes or runs something with any option.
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
    "pgrep",
    "netstat",
    "vmstat",
    "iostat",
    "mpstat",
    "nproc",
    "lscpu",
    "lsblk",
    "lsmod",
    "lsusb",
    "echo",
    "true",
    "false",
    "pwd",
    "which",
    "cut",
    "tr",
    "nl",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    "sha512sum",
    "sha256sum",
    "sha1sum",
    "md5sum",
    "cmp",
    "last",
    "who",
    "w",
    "sleep",
    "cd",
    "seq",
    "getent",
    "locale",
    "tac",
    "rev",
    "column",
    "od",
    "strings",
    "tasklist",
    "systeminfo",
    "where",
    "findstr",
    "ver",
    "dir",
    "type",
    "vol",
];

/// Of the programs that are low risk, those that show nothing of what is in the
/// files they are given. For all others the names have to be known.
const NAMES_ONLY: &[&str] = &[
    "ls", "stat", "df", "du", "echo", "printf", "true", "false", "pwd", "which", "where", "basename", "dirname",
    "realpath", "readlink", "seq", "sleep", "tr", "id", "groups", "pgrep", "ps", "uname", "test", "[",
];

/// Programs that say their version and end, wherever they are called. Not
/// here: those that look into the project first to see which version of them,
/// or which program instead of them, it wants, such as `cargo`, `npm`, `yarn`.
const VERSIONED: &[&str] = &[
    "git",
    "bash",
    "zsh",
    "gcc",
    "g++",
    "cc",
    "c++",
    "clang",
    "clang++",
    "ld",
    "make",
    "gmake",
    "cmake",
    "ninja",
    "python3",
    "node",
    "perl",
    "awk",
    "gawk",
    "tar",
    "docker",
    "podman",
    "jq",
    "curl",
    "wget",
    "rg",
    "ssh",
    "psql",
    "mysql",
    "redis-cli",
    "systemctl",
];

/// Read-only programs that contact other hosts.
const DIAGNOSTIC: &[&str] = &["ping", "dig", "nslookup", "host", "traceroute", "tracert", "tracepath", "mtr"];

/// Of the programs with options that matter, those that take names of files, so
/// that a pattern may stand there.
const FILES: &[&str] =
    &["file", "diff", "rg", "sort", "sed", "comm", "paste", "shasum", "tree", "find", "git", "curl", "jq"];

/// Commands in each other, such as `nice time ls`.
pub const MAX_DEPTH: usize = 16;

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

pub fn base_name(program: &str) -> String {
    let n = program.rsplit(['/', '\\']).next().unwrap_or(program).to_lowercase();
    n.strip_suffix(".exe").unwrap_or(&n).to_string()
}

pub struct Classifier<'a> {
    pub rules: &'a [CommandRule],
    /// Network destinations are restricted, so free-form clients are not low risk.
    pub restricted_network: bool,
}

impl Classifier<'_> {
    pub fn argv(&self, program: &str, args: &[String]) -> Verdict {
        let words: Vec<Word> =
            std::iter::once(program).chain(args.iter().map(String::as_str)).map(Word::plain).collect();
        let outer = self.judge(&words);
        // A structured invocation remains a program call, including its
        // rules, scope and risk floor. Parse only a literal -c operand to
        // catch greater risk. Nested shells are never recursively unwrapped.
        if matches!(program, "bash" | "/bin/bash" | "/usr/bin/bash" | "sh" | "/bin/sh")
            && let [flag, line] = args
            && flag == "-c"
        {
            let inner = self.script(ShellKind::Posix, line);
            if inner.0 > outer.0 {
                return inner;
            }
            if outer.0 == Risk::R3 && !self.has_rule(&words) {
                return (outer.0, format!("{program} -c: not known to be read-only"));
            }
        }
        outer
    }

    fn judge(&self, words: &[Word]) -> Verdict {
        self.judge_in(words, 0)
    }

    /// One command, its program first. `depth`: how many others run it.
    fn judge_in(&self, words: &[Word], depth: usize) -> Verdict {
        if depth > MAX_DEPTH {
            return (Risk::R3, "more commands in each other than are looked at".into());
        }
        let Some((program, args)) = words.split_first() else { return (Risk::R0, "read-only".into()) };
        let name = base_name(&program.text);
        if name == brand::BIN_NAME {
            return own_command(args);
        }
        for r in self.rules {
            if self.rule_matches(r, &name, args) {
                let risk = parse_risk(&r.risk).map_or(Risk::R3, Risk::new);
                // What the shell makes of a word can be more than the rule means.
                if risk >= Risk::R3 || args.iter().all(Word::certain) {
                    return (risk, format!("operator rule for {name}"));
                }
            }
        }
        // A path such as ./ls or /tmp/ls is not the well-known program.
        if program.text.contains(['/', '\\']) && !is_system_path(&program.text) {
            return (Risk::R3, format!("{} is not in a system directory", program.text));
        }
        let (risk, why) = self.builtin(&name, args, depth);
        if risk > Risk::R2 {
            return (risk, why);
        }
        // Another spelling is another program, but on systems where it is not.
        if !cfg!(windows) && program.text.rsplit('/').next() != Some(&name) {
            return (Risk::R3, format!("{}: not known to be read-only", program.text));
        }
        // Low is only what is certain. `echo` does nothing with its words, and
        // of what a wrapper runs the words were judged already.
        let files = FILES.contains(&name.as_str()) || READ_ONLY.contains(&name.as_str());
        // The options of the first ones were read with their patterns.
        let ends = |i: usize| FILES.contains(&name.as_str()) || args[..i].iter().any(|a| a.text == "--" && a.certain());
        let known = |i: usize, a: &Word| {
            let names = files && a.glob && !a.vars && !a.place && !a.text.starts_with('-');
            a.certain() || a.number() || names && (!a.open || ends(i))
        };
        match args.iter().enumerate().find(|(i, a)| !known(*i, a)) {
            Some((_, a)) if name != "echo" && wrapper(&name).is_none() => {
                (Risk::R3, format!("{name}: {} is not known before it runs", a.text))
            }
            _ => (risk, why),
        }
    }

    fn rule_matches(&self, r: &CommandRule, name: &str, args: &[Word]) -> bool {
        base_name(&r.program) == name
            && (r.any_args && args.len() >= r.args.len() || args.len() == r.args.len())
            && r.args
                .iter()
                .zip(args)
                .all(|(p, a)| *p == a.text || Glob::new(p).is_ok_and(|g| g.compile_matcher().is_match(&a.text)))
    }

    fn builtin(&self, name: &str, args: &[Word], depth: usize) -> Verdict {
        let read = |why: &str| (Risk::R0, format!("{name}: {why}"));
        let ask = |why: &str| (Risk::R3, format!("{name}: {why}"));
        // For what a check says about the words.
        let check = |r: Result<(), String>, low: Verdict| match r {
            Ok(()) => low,
            Err(why) => ask(&why),
        };
        let known = || options(name).unwrap_or_default().read(args, false);
        let text = |i: usize| args.get(i).map_or("", |a| a.text.as_str());

        if args.len() == 1 && text(0) == "--version" && args[0].certain() && VERSIONED.contains(&name) {
            return read("says its version");
        }
        if let Some(o) = wrapper(name) {
            return self.wrapped(name, o, args, depth);
        }
        match name {
            _ if READ_ONLY.contains(&name) => check(programs::plain_reads(name, args), read("read-only")),
            _ if DIAGNOSTIC.contains(&name) => {
                check(programs::diagnoses(name, args), (Risk::R1, format!("{name}: network diagnostic")))
            }
            "jq" => check(programs::jq_reads(args), read("read-only")),
            _ if HIGH_IMPACT.contains(&name) || name.starts_with("mkfs") => {
                if matches!(name, "rm" | "del" | "rd" | "rmdir" | "shred") && args.iter().any(|a| is_root_path(&a.text))
                {
                    return (Risk::R5, format!("{name}: deletes a filesystem root"));
                }
                (Risk::R4, format!("{name}: high impact"))
            }
            "sudo" | "doas" | "runas" => {
                let (r, why) = self.guess(args, depth);
                (r.max(Risk::R3), format!("elevated privileges; {why}"))
            }
            // It compares files on Windows, and runs earlier commands in shells.
            "fc" if cfg!(windows) => read("read-only"),
            // With arguments it runs a program on macOS.
            "env" | "arch" if args.is_empty() => read("read-only"),
            // Plain input paths only. In particular never trust file lists
            // supplied to a checksum verifier, or infer options from globs.
            "cksum" | "b2sum" | "fold"
                if !args.is_empty() && args.iter().all(|w| w.certain() && !w.text.starts_with('-')) =>
            {
                read("read-only")
            }
            "test" | "[" => check(programs::test_reads(args), read("read-only")),
            // Where they are made is judged like the place of a file that is
            // written, so nothing about it may be open.
            "mkdir" | "touch" => match known() {
                // `touch -` changes whatever the output goes to.
                Ok(g) if g.operands.is_empty() || g.operands.iter().any(|i| args[*i].text == "-") => {
                    ask("options are not analyzed")
                }
                Ok(_) => match args.iter().find(|a| !a.certain()) {
                    Some(a) => ask(&format!("{} is not known before it runs", a.text)),
                    // `-p` makes `a` on the way of `a/../b`, wherever that is.
                    None if args.iter().any(|a| goes_back(&a.text)) => ask("options are not analyzed"),
                    None if name == "touch" => (Risk::R2, "touch: makes empty files".into()),
                    None => (Risk::R2, format!("{name}: makes directories")),
                },
                Err(why) => ask(&why),
            },
            // `-v` assigns, and some shells compute numbers.
            "printf" => {
                let odd = |a: &Word| a.text.contains(['$', '`']) && !a.number();
                let mut given = args.iter().skip_while(|a| a.text == "--");
                let format = given.next();
                match args.first() {
                    Some(f) if f.open || f.glob || f.text.starts_with('-') && f.text != "--" => {
                        ask("options are not analyzed")
                    }
                    _ if programs::counts(format.map_or("", |f| &f.text))
                        && !given.all(|a| a.number() || a.certain() && programs::is_number(&a.text)) =>
                    {
                        ask("computes what it is given")
                    }
                    _ if args.iter().any(odd) || args.iter().any(|a| programs::stores(&a.text)) => {
                        ask("an argument that some shells run")
                    }
                    _ => read("read-only"),
                }
            }
            "ps" => check(programs::ps_reads(args), read("read-only")),
            "find" => check(programs::find_reads(args), read("read-only")),
            "file" | "diff" | "rg" | "dmesg" | "journalctl" | "ss" | "lspci" | "printenv" | "tree" | "comm"
            | "paste" | "shasum" => check(known().map(drop), read("read-only")),
            "lsof" => match known() {
                // Options can begin with this as well.
                Ok(g) if g.operands.iter().any(|i| text(*i).starts_with('+') || args[*i].glob) => {
                    ask("options are not analyzed")
                }
                r => check(r.map(drop), read("read-only")),
            },
            "sort" => match known() {
                Ok(g) if cfg!(windows) && g.operands.iter().any(|i| text(*i).starts_with('/')) => {
                    ask("options are not analyzed")
                }
                r => check(r.map(drop), read("read-only")),
            },
            // The second name is written.
            "uniq" | "sed" if known().is_ok_and(|g| programs::mixed(args, &g)) => ask("an option after other words"),
            "uniq" => match known() {
                Ok(g) if g.operands.len() > 1 || g.operands.iter().any(|i| args[*i].many) => ask("writes a file"),
                r => check(r.map(drop), read("read-only")),
            },
            "hostname" => match known() {
                Ok(g) if !g.operands.is_empty() => ask("changes the name"),
                r => check(r.map(drop), read("read-only")),
            },
            "date" => match known() {
                Ok(g) if g.operands.iter().any(|i| !text(*i).starts_with('+') || args[*i].many) => {
                    ask("sets the clock")
                }
                r => check(r.map(drop), read("read-only")),
            },
            "top" => match known() {
                Ok(g) if g.has("b") => read("batch mode"),
                _ => ask("not in batch mode"),
            },
            "sed" => {
                let scripts = known().map(|g| {
                    let mut s: Vec<String> = g
                        .options
                        .iter()
                        .filter(|o| matches!(o.0.as_str(), "e" | "expression"))
                        .map(|o| o.1.clone())
                        .collect();
                    if s.is_empty() {
                        s.extend(g.operands.first().map(|i| args[*i].text.clone()));
                    }
                    s
                });
                match scripts {
                    // What a variable puts there could be any command.
                    Ok(s) if args.iter().any(|a| a.vars || a.many && s.contains(&a.text)) => {
                        ask("a script that is not known")
                    }
                    Ok(s) => check(s.iter().try_for_each(|s| programs::sed_reads(s)), read("prints changed lines")),
                    Err(why) => ask(&why),
                }
            }
            "systemctl" => {
                let given = known();
                let first = args.iter().find(|a| !a.text.starts_with('-')).map_or("", |a| a.text.as_str());
                let verb = given.as_ref().map_or(first, |g| g.operands.first().map_or("", |i| text(*i)));
                match verb {
                    "status" | "is-active" | "is-enabled" | "is-failed" | "list-units" | "list-timers"
                    | "list-unit-files" | "list-dependencies" | "" => check(given.map(drop), read("read-only")),
                    "show" => match given {
                        Ok(g) if !programs::shows_state(&g) => ask("may show the secrets of a service"),
                        g => check(g.map(drop), read("read-only")),
                    },
                    "cat" => ask("may show the secrets of a service"),
                    "start" | "stop" | "restart" | "reload" | "try-restart" | "reload-or-restart" | "reset-failed" => {
                        ask("changes a service")
                    }
                    _ => (Risk::R4, format!("systemctl {verb}: high impact")),
                }
            }
            "service" => match args {
                [n, s] if s.text == "status" && n.certain() && !n.text.contains('/') && !n.text.starts_with('-') => {
                    read("read-only")
                }
                _ => ask("changes a service"),
            },
            "sc" => match text(0) {
                "query" | "qc" | "queryex" | "qfailure" => read("read-only"),
                _ => (Risk::R4, "sc: changes services".into()),
            },
            "ipconfig" if args.iter().all(|a| a.text.eq_ignore_ascii_case("/all")) => read("read-only"),
            "ip" => {
                const SHOWS: &str = "-4 -6 -0 -s -stats -statistics -d -details -o -oneline -br -brief -c -color \
                    -j -json -p -pretty -h -human -human-readable -r -resolve -a -all -t -timestamp -ts";
                let known = |a: &&Word| SHOWS.split_whitespace().any(|s| s == a.text);
                let words: Vec<&str> = args.iter().filter(|a| !known(a)).map(|a| a.text.as_str()).collect();
                let plain = args.iter().all(Word::certain) && !words.iter().any(|w| w.starts_with('-'));
                match words.as_slice() {
                    [] | [_] | [_, "show" | "list" | "ls", ..] | ["route" | "r" | "ro", "get", ..] if plain => {
                        read("read-only")
                    }
                    _ => (Risk::R4, "ip: changes networking".into()),
                }
            }
            "git" => {
                let Some(at) = git_command(args) else { return ask("options before the command are not analyzed") };
                let (sub, rest) = (&args[at], &args[at + 1..]);
                let reads =
                    || check(programs::git_reads(&sub.text, rest), (Risk::R1, "git: read-only subcommand".into()));
                match sub.text.as_str() {
                    _ if !sub.certain() => ask("a subcommand that is not known"),
                    "status" | "log" | "show" | "diff" | "rev-parse" | "ls-files" | "blame" | "describe"
                    | "shortlog" | "rev-list" | "merge-base" | "grep" | "ls-tree" | "show-ref" | "for-each-ref"
                    | "cat-file" => reads(),
                    "branch" | "remote" | "tag" | "reflog" if rest.is_empty() => read("lists"),
                    "reflog" if rest[0].certain() && rest[0].text == "show" => {
                        check(programs::git_reads("log", &rest[1..]), read("lists"))
                    }
                    "remote" if matches!(rest, [g, n] if g.text == "get-url" && g.certain() && n.certain() && !n.text.starts_with('-')) => {
                        read("lists")
                    }
                    "branch" | "remote" | "tag" | "stash" | "worktree" | "config"
                        if programs::git_lists(&sub.text, rest) =>
                    {
                        read("lists")
                    }
                    _ => ask("changes the repository"),
                }
            }
            "docker" | "podman" => {
                let rest = args.get(1..).unwrap_or_default();
                let sub = args.first().filter(|a| a.certain()).map_or("", |a| a.text.as_str());
                let low = || (Risk::R1, format!("{name} {sub}: read-only"));
                let given = || options(name).unwrap_or_default().read(rest, false);
                match sub {
                    "ps" | "logs" | "images" | "version" | "info" | "port" => check(given().map(drop), low()),
                    "inspect" => ask("may show the secrets of a service"),
                    "image" | "network" if rest.first().is_some_and(|w| w.certain() && w.text == "ls") => {
                        check(options(name).unwrap_or_default().read(&rest[1..], false).map(drop), low())
                    }
                    // After the container come the options of `ps`.
                    "top" if rest.first().is_some_and(|c| !c.open && !c.text.starts_with('-')) => {
                        check(programs::ps_reads(&rest[1..]), low())
                    }
                    "stats" => match given() {
                        Ok(g) if g.has("no-stream") => low(),
                        _ => ask("does not end"),
                    },
                    // The files of the project can load others.
                    "compose" if rest.first().is_some_and(|w| w.text == "ps") => ask("loads the files of the project"),
                    "start" | "stop" | "restart" => ask("changes a container"),
                    _ => (Risk::R4, format!("{name} {sub}: high impact")),
                }
            }
            "kubectl" => {
                // `-f` belongs to `logs`. For others it names a file with objects.
                let before = programs::kubectl_command(args);
                let at = before.or_else(|| args.iter().position(|a| !a.text.starts_with('-')));
                let sub = at.map(|i| &args[i]).filter(|w| w.certain()).map_or("", |w| w.text.as_str());
                let rest = at.map_or(&[][..], |i| &args[i + 1..]);
                let mut o = options(name).unwrap_or_default();
                if sub == "logs" {
                    o.flags = "ARwpf";
                }
                let given = o.read(rest, false).and_then(|g| {
                    if before.is_none() {
                        return Err("options before the command are not analyzed".into());
                    }
                    if let Some(w) = args.iter().find(|w| !w.certain()) {
                        return Err(format!("{} is not known before it runs", w.text));
                    }
                    // Others show the environment of containers, or read a file.
                    match g.options.iter().all(|o| {
                        !matches!(&*o.0, "o" | "output") || matches!(o.1.trim_start_matches('='), "wide" | "name")
                    }) {
                        false => Err("may show the secrets of a service".into()),
                        true => Ok(g),
                    }
                });
                let words: Vec<&Word> = given.iter().flat_map(|g| &g.operands).map(|i| &rest[*i]).collect();
                let low = || (Risk::R1, format!("kubectl {sub}: read-only"));
                match sub {
                    "get" | "describe" if args.iter().any(|a| a.text.to_lowercase().contains("secret")) => {
                        ask("reads secrets")
                    }
                    "describe" => ask("may show the secrets of a service"),
                    "cluster-info" if words.iter().any(|w| w.text == "dump") => {
                        ask("may show the secrets of a service")
                    }
                    "rollout" if given.as_ref().is_ok_and(|g| g.has("revision")) => {
                        ask("may show the secrets of a service")
                    }
                    "get" | "logs" | "top" | "version" | "cluster-info" | "explain" | "api-resources" => {
                        check(given.map(drop), low())
                    }
                    "rollout" if words.first().is_some_and(|w| matches!(w.text.as_str(), "status" | "history")) => {
                        check(given.map(drop), low())
                    }
                    _ => (Risk::R4, format!("kubectl {sub}: changes the cluster")),
                }
            }
            "curl" if self.restricted_network => ask("the policy restricts addresses; http_request follows it"),
            "curl" => check(programs::curl_reads(args), (Risk::R1, "curl: GET request".into())),
            "kill" | "pkill" | "killall" | "taskkill" => ask("terminates processes"),
            _ => ask("not known to be read-only"),
        }
    }

    /// The command after the options of a program that runs it.
    fn wrapped(&self, name: &str, o: programs::Options, args: &[Word], depth: usize) -> Verdict {
        if name == "command" && args.first().is_some_and(|a| a.certain() && matches!(a.text.as_str(), "-v" | "-V")) {
            return (Risk::R0, "command: says where a program is".into());
        }
        let Some(at) = inner(name, o, args) else {
            let (r, why) = self.guess(args, depth);
            return (r.max(Risk::R3), format!("{name}: options are not analyzed; {why}"));
        };
        let (risk, why) = self.judge_in(&args[at..], depth + 1);
        // Whoever looks at where something is made sees only plain calls.
        if risk == Risk::R2 && makes(&base_name(&args[at].text)) {
            return (Risk::R3, format!("{}: not known to be read-only", args[at].text));
        }
        // In a terminal, into `nohup.out`.
        if name == "nohup" && risk < Risk::R2 {
            return (Risk::R2, "nohup: writes output to a file".into());
        }
        if name != "xargs" || risk > Risk::R2 {
            return (risk, why);
        }
        // It adds words that nobody has seen.
        let program = args[at].text.as_str();
        let program_name = base_name(program);
        // For these a word can be a list of files, or what is secret.
        let lists = matches!(program_name.as_str(), "strings" | "du" | "getent" | "findstr");
        match READ_ONLY.contains(&program_name.as_str()) && !lists {
            true => (risk, why),
            false => (Risk::R3, format!("{program}: gets words that are not known")),
        }
    }

    /// The command that probably follows options which are not understood.
    fn guess(&self, args: &[Word], depth: usize) -> Verdict {
        match args.iter().position(|a| !a.text.starts_with('-')) {
            Some(at) => self.judge_in(&args[at..], depth + 1),
            None => (Risk::R3, "wrapper without a recognizable command".into()),
        }
    }

    pub fn script(&self, kind: ShellKind, script: &str) -> Verdict {
        self.script_read(kind, script, &read(kind, script))
    }

    /// The same if more is known about the words than the script says.
    pub fn script_read(&self, kind: ShellKind, script: &str, read: &Script) -> Verdict {
        match kind {
            ShellKind::Posix => self.posix(read),
            ShellKind::PowerShell => self.powershell(script),
            ShellKind::Cmd => self.cmd(read),
        }
    }

    /// Whether a person has given this command a class.
    pub fn has_rule(&self, words: &[Word]) -> bool {
        words.split_first().is_some_and(|(p, args)| {
            let name = base_name(&p.text);
            self.rules.iter().any(|r| self.rule_matches(r, &name, args))
        })
    }

    /// Whether this is certainly the well-known program of that name, called
    /// directly and without a class that a person gave it.
    pub fn is_plain(&self, words: &[Word], name: &str) -> bool {
        words.first().is_some_and(|p| {
            p.certain() && (p.text == name || is_system_path(&p.text) && p.text.rsplit('/').next() == Some(name))
        }) && !self.has_rule(words)
    }

    /// One command of a script.
    pub fn judge_for(&self, kind: ShellKind, c: &[Word]) -> Verdict {
        match kind {
            ShellKind::PowerShell => self.cmdlet(c),
            ShellKind::Posix => self.judge(c),
            // There it is a command of the shell itself, with other options.
            ShellKind::Cmd => match self.judge_both(c) {
                (r, _) if r == Risk::R2 && !self.has_rule(c) && makes(&base_name(&c[0].text)) => {
                    (Risk::R3, format!("{}: not known to be read-only", c[0].text))
                }
                v => v,
            },
        }
    }

    /// `cmd` does not tell its own commands apart by their case, but programs do
    /// so with options: `curl -K` reads settings from a file and `-k` does not.
    fn judge_both(&self, c: &[Word]) -> Verdict {
        let option = |w: &Word| if w.text.starts_with('-') { w.as_written() } else { w.clone() };
        let (v, exact) = (self.judge(c), self.judge(&c.iter().map(option).collect::<Vec<_>>()));
        if exact.0 > v.0 { exact } else { v }
    }

    fn worst(&self, kind: ShellKind, commands: &[Vec<Word>], floor: Option<Verdict>) -> Verdict {
        let mut worst = floor.unwrap_or((Risk::R0, "read-only".into()));
        for c in commands {
            let v = self.judge_for(kind, c);
            if v.0 > worst.0 {
                worst = v;
            }
        }
        worst
    }

    /// The single commands of a script with their risk, and whether these are
    /// certainly all that it does.
    pub fn parts(&self, kind: ShellKind, script: &str, read: &Script) -> (Vec<(Risk, Vec<String>)>, bool) {
        let whole = self.floor(kind, script, read);
        let exact = match kind {
            ShellKind::Posix => {
                let plain = read.floor.is_none() && !has_control_flow(&read.commands) && !made_up(read);
                plain.then(|| read.commands.clone())
            }
            _ => read.floor.is_none().then(|| read.commands.clone()),
        };
        let known = exact.is_some() && !whole;
        let all = exact.unwrap_or_else(|| {
            let mut all = self::read(ShellKind::Posix, script).commands;
            all.extend(plain_words(rough_split(script)));
            all
        });
        let text = |c: Vec<Word>| c.into_iter().map(|w| w.text).collect();
        (all.into_iter().map(|c| (self.judge_for(kind, &c).0, text(c))).collect(), known)
    }

    /// Whether a script is more than its commands are by themselves.
    fn floor(&self, kind: ShellKind, script: &str, read: &Script) -> bool {
        match kind {
            ShellKind::Posix => false,
            ShellKind::PowerShell => match words::read_powershell(script) {
                Ok(c) => cmdlets::reads_unknown(&c) || reads_listed(&c),
                Err(_) => true,
            },
            ShellKind::Cmd => sorts_into(&read.commands),
        }
    }

    /// A script that [`read`] has read.
    fn posix(&self, s: &Script) -> Verdict {
        let floor = s.floor.clone().map(|w| (Risk::R3, w)).or_else(|| {
            has_control_flow(&s.commands).then(|| (Risk::R3, "shell control flow, assignment or expansion".into()))
        });
        let floor =
            floor.or_else(|| made_up(s).then(|| (Risk::R3, "xargs: which files it is given is not known".into())));
        self.worst(ShellKind::Posix, &s.commands, floor)
    }

    fn powershell(&self, script: &str) -> Verdict {
        if script.len() > words::MAX_LINE {
            return (Risk::R3, "a line that is too long to look at".into());
        }
        let commands = match words::read_powershell(script) {
            Ok(c) => c,
            Err(c) => {
                // Still notice high-impact cmdlets inside complex scripts.
                let high = [
                    "remove-",
                    "stop-computer",
                    "restart-computer",
                    "format-volume",
                    "clear-disk",
                    "invoke-expression",
                ];
                let l = script.to_lowercase();
                let r = if high.iter().any(|h| l.contains(h)) { Risk::R4 } else { Risk::R3 };
                return (r, format!("PowerShell expression ({c}) is not analyzed"));
            }
        };
        let mut worst: Verdict = (Risk::R0, "read-only".into());
        if cmdlets::reads_unknown(&commands) || reads_listed(&commands) {
            worst = (Risk::R3, "reads a file whose name is not known".into());
        }
        for words in &commands {
            let v = self.cmdlet(words);
            if v.0 > worst.0 {
                worst = v;
            }
        }
        worst
    }

    /// One command of PowerShell.
    fn cmdlet(&self, words: &[Word]) -> Verdict {
        let Some(name) = words.first().map(|w| w.text.to_lowercase()) else { return (Risk::R0, "read-only".into()) };
        const HIGH: &[&str] = &[
            "remove-",
            "clear-",
            "format-volume",
            "stop-computer",
            "restart-computer",
            "set-executionpolicy",
            "disable-",
            "uninstall-",
        ];
        if let Some(r) = cmdlets::reads(&name, &words[1..], cfg!(windows)) {
            return match r {
                Err(why) => (Risk::R3, format!("{name}: {why}")),
                Ok(true) => (Risk::R1, format!("{name}: network diagnostic")),
                Ok(false) => (Risk::R0, "read-only cmdlet".into()),
            };
        }
        if cmdlets::stands_for_other(&name, cfg!(windows)) {
            return (Risk::R3, format!("{name}: not known to be read-only"));
        }
        if HIGH.iter().any(|p| name.starts_with(p)) {
            return (Risk::R4, format!("{name}: high impact"));
        }
        if name.contains('-') && name.chars().next().is_some_and(char::is_alphabetic) && !name.ends_with(".exe") {
            return (Risk::R3, format!("{name}: not known to be read-only"));
        }
        match self.judge(words) {
            // A function there, whose parameters are others.
            (r, _) if r == Risk::R2 && !self.has_rule(words) && makes(&base_name(&name)) => {
                (Risk::R3, format!("{name}: not known to be read-only"))
            }
            v => v,
        }
    }

    fn cmd(&self, s: &Script) -> Verdict {
        let commands = &s.commands;
        let floor = s
            .floor
            .clone()
            .map(|why| (Risk::R3, why))
            .or_else(|| sorts_into(commands).then(|| (Risk::R3, "sort: options are not analyzed".into())));
        self.worst(ShellKind::Cmd, commands, floor)
    }
}

/// Programs that only make something, so that its place decides, as for a file
/// that is written.
pub(crate) fn makes(program: &str) -> bool {
    matches!(program, "mkdir" | "touch")
}

/// Whether a path goes up again behind a directory that it named.
pub(crate) fn goes_back(path: &str) -> bool {
    path.split('/').filter(|p| !matches!(*p, "" | ".")).skip_while(|p| *p == "..").any(|p| p == "..")
}

/// Whether `sort` may write: in `cmd` its option `/o` names a file.
fn sorts_into(commands: &[Vec<Word>]) -> bool {
    commands.iter().any(|c| base_name(&c[0].text) == "sort" && c[1..].iter().any(|a| a.text.contains('/')))
}

/// The commands of a line for `cmd`, and a character that is not followed.
fn cmd_words(script: &str) -> (Vec<Vec<Word>>, Option<char>) {
    static NOWHERE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(^|\s)(?:2>&1|[12]?>\s?nul)(\s|[&|]|$)").expect("static"));
    let mut s = script.to_string();
    // Two of them share the space between them.
    for _ in 0..2 {
        s = NOWHERE.replace_all(&s, "$1$2").into_owned();
    }
    // A directory can tell names apart that differ only in case.
    let word = |w: &str| Word { typed: Some(w.into()), ..Word::plain(w.to_lowercase()) };
    let commands = s.split(['&', '|', '\n']).map(|p| p.split_whitespace().map(word).collect::<Vec<_>>());
    // What separates words there is only a blank or these.
    let odd = |c: &char| {
        let blank = c.is_whitespace() && !c.is_ascii() || c.is_control() && !matches!(c, '\t' | '\n');
        blank || "^%()<>!\"".contains(*c)
    };
    (commands.filter(|c| !c.is_empty()).collect(), s.replace("\r\n", "\n").chars().find(odd))
}

/// Whether a program shows nothing of what is in the files it is given.
pub fn names_only(name: &str) -> bool {
    NAMES_ONLY.contains(&name)
}

/// The program that `xargs` runs, if this is one that shows files.
fn listed_reader(mut c: &[Word]) -> bool {
    // Such as `time xargs cat`
    for _ in 0..=MAX_DEPTH {
        let args = c.get(1..).unwrap_or_default();
        let Some(name) = c.first().map(|p| base_name(&p.text)) else { return false };
        let Some(at) = wrapper(&name).and_then(|o| inner(&name, o, args)) else { return false };
        c = &args[at..];
        if name == "xargs" {
            return !names_only(&base_name(&c[0].text));
        }
    }
    true
}

/// Whether a script shows files whose names come from another command.
pub fn reads_listed(commands: &[Vec<Word>]) -> bool {
    commands.iter().any(|c| listed_reader(c))
}

/// Whether the names for such a program can be any.
fn made_up(s: &Script) -> bool {
    let c = &s.commands;
    reads_listed(c) && !(s.inputs.is_empty() && c.iter().all(|c| lists_names(c, 0) || listed_reader(c)))
}

/// Whether a command writes only names that it found, or takes some away from
/// those it is given. Anything else could make up the name of any file, so
/// here only options are known that leave the names as they are.
fn lists_names(c: &[Word], depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    const fn o(flags: &'static str, values: &'static str, long: &'static str) -> programs::Options {
        programs::Options { flags, values, maybe: "", long, apart: false }
    }
    const LS: programs::Options = o("1aAdfprRStuUcLhkvXx", "", "all almost-all directory reverse recursive");
    const GREP: programs::Options = o(
        "lLrRiIvwxEFGPsqzZ",
        "em",
        "files-with-matches files-without-match recursive ignore-case invert-match word-regexp line-regexp \
         extended-regexp fixed-strings perl-regexp no-messages null regexp= include= exclude= exclude-dir= max-count=",
    );
    const RG: programs::Options = o(
        "liIFwxSsUuvPL0.",
        "egtTdm",
        "files files-with-matches files-without-match ignore-case fixed-strings word-regexp smart-case case-sensitive \
         multiline hidden no-ignore no-ignore-vcs unrestricted follow glob= iglob= type= type-not= max-depth= regexp= \
         null pcre2 no-messages sort= invert-match",
    );
    const LS_FILES: programs::Options =
        o("cdmosz", "x", "cached deleted modified others exclude-standard exclude= full-name error-unmatch");
    const GIT_DIFF: programs::Options = o("z", "", "name-only cached staged diff-filter=");
    let args = &c[1..];
    let given = |o: programs::Options| o.read(args, false).ok();
    let only =
        |g: &programs::Given| ["l", "L", "files", "files-with-matches", "files-without-match"].iter().any(|n| g.has(n));
    match base_name(&c[0].text).as_str() {
        "cd" | "true" => true,
        "ls" => given(LS).is_some(),
        // What this runs is given the names.
        "xargs" => {
            wrapper("xargs").and_then(|o| inner("xargs", o, args)).is_some_and(|at| lists_names(&args[at..], depth + 1))
        }
        "find" => !args.iter().any(|a| a.text.starts_with("-printf") || a.text == "-ls"),
        "grep" | "egrep" | "fgrep" => given(GREP).is_some_and(|g| {
            let names = usize::from(!g.has("e") && !g.has("regexp"));
            only(&g) || g.operands.len() <= names && !g.has("r") && !g.has("R") && !g.has("recursive")
        }),
        "rg" => given(RG).is_some_and(|g| only(&g)),
        "git" => git_command(args).is_some_and(|at| {
            let rest = &args[at + 1..];
            match args[at].text.as_str() {
                "ls-files" => LS_FILES.read(rest, false).is_ok(),
                "grep" => GREP.read(rest, false).is_ok_and(|g| only(&g)),
                // Other versions have names that nobody can look at here.
                "diff" => GIT_DIFF.read(rest, false).is_ok_and(|g| g.has("name-only") && g.operands.is_empty()),
                _ => false,
            }
        }),
        "sort" => given(o("rnufVbdhz", "", "")).is_some_and(|g| g.operands.is_empty()),
        "uniq" => given(o("udz", "", "")).is_some_and(|g| g.operands.is_empty()),
        "head" | "tail" => given(o("0123456789q", "n", "lines=")).is_some_and(|g| g.operands.is_empty()),
        _ => false,
    }
}

fn plain_words(commands: Vec<Vec<String>>) -> Vec<Vec<Word>> {
    commands.into_iter().map(|c| c.into_iter().map(Word::plain).collect()).collect()
}

/// The commands of a script with what is known about their words, as far as it
/// can be read at all.
pub fn read(kind: ShellKind, script: &str) -> Script {
    let commands = match kind {
        ShellKind::Posix => {
            return words::read(script, true).unwrap_or_else(|why| Script { floor: Some(why), ..Default::default() });
        }
        _ if script.len() > words::MAX_LINE => Err(("a line that is too long to look at".to_string(), vec![])),
        ShellKind::PowerShell => {
            words::read_powershell(script).map_err(|c| (format!("PowerShell expression ({c}) is not analyzed"), vec![]))
        }
        ShellKind::Cmd => match cmd_words(script) {
            (commands, None) => Ok(commands),
            (commands, Some(c)) => Err((format!("cmd syntax ({c}) is not analyzed"), commands)),
        },
    };
    let (floor, commands) = match commands {
        Ok(c) => (None, c),
        Err((why, c)) => (Some(why), c),
    };
    // Which ones is not told apart.
    let piped = if script.contains('|') { (0..commands.len()).collect() } else { vec![] };
    Script { commands, floor, piped, kind: Some(kind), ..Default::default() }
}

/// Where the command begins that `name` runs with these arguments. `None` if
/// its options are not all known, or if there is no command.
fn inner(name: &str, o: programs::Options, args: &[Word]) -> Option<usize> {
    let at = *o.read(args, true).ok()?.operands.first()?;
    if name != "timeout" {
        return Some(at);
    }
    // timeout [options] DURATION COMMAND
    (args[at].certain() && at + 1 < args.len()).then_some(at + 1)
}

/// The command inside one that only changes how it runs, if that is certain.
pub fn unwrapped(command: &[String]) -> Option<&[String]> {
    let (name, rest) = command.split_first()?;
    let args: Vec<Word> = rest.iter().map(Word::plain).collect();
    // `command -v` runs nothing.
    let at = inner(name, wrapper(name)?, &args)?;
    Some(&rest[at..])
}

/// A command of `git` without what stands before the subcommand.
pub fn git_plain(command: &[String]) -> Option<Vec<String>> {
    let (name, rest) = command.split_first().filter(|c| base_name(c.0) == "git")?;
    let args: Vec<Word> = rest.iter().map(Word::plain).collect();
    let at = git_command(&args).filter(|at| *at > 0)?;
    Some(std::iter::once(name).chain(&rest[at..]).cloned().collect())
}

/// The agent may look at its own state but not steer it from the outside.
fn own_command(args: &[Word]) -> Verdict {
    let a: Vec<&str> = args.iter().map(|a| a.text.as_str()).filter(|a| !a.starts_with('-')).take(2).collect();
    let read = matches!(
        a.as_slice(),
        ["version" | "doctor", ..] | ["daemon" | "service", "status"] | [_, "list" | "show" | "logs" | "status"]
    );
    // What follows `run` is a prompt.
    if read && a[0] != "run" && args.iter().all(Word::certain) {
        (Risk::R1, format!("{}: read-only command", brand::BIN_NAME))
    } else {
        (Risk::R5, format!("the agent may not operate {} itself", brand::BIN_NAME))
    }
}

fn is_system_path(p: &str) -> bool {
    // Elsewhere `c:` is the name of a directory like any other.
    if !cfg!(windows) {
        return !p.contains("..") && ["/bin/", "/sbin/", "/usr/bin/", "/usr/sbin/"].iter().any(|d| p.starts_with(d));
    }
    let l = p.replace('\\', "/").to_lowercase();
    !l.contains("..") && l.starts_with("c:/windows/")
}

fn is_root_path(p: &str) -> bool {
    let t = p.trim_end_matches(['*', '.']);
    let t = t.trim_end_matches(['/', '\\']);
    (t.is_empty() && p.starts_with(['/', '\\'])) || (t.len() == 2 && t.ends_with(':')) || p == "--no-preserve-root"
}

fn has_control_flow(commands: &[Vec<Word>]) -> bool {
    const KEYWORDS: &[&str] = &[
        "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "function", "{",
        "}", "!", "eval", "exec", "source", ".", "export", "alias", "trap", "set", "unset", "read", "fc",
    ];
    commands
        .iter()
        .filter_map(|c| c.first())
        .any(|w| KEYWORDS.contains(&w.text.as_str()) || is_assignment(&w.text) || !w.certain() || w.text.contains('$'))
}

pub fn is_assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_'))
}

/// Pieces of a script that may be commands. Finds too many rather than too
/// few; only for rules that restrict.
pub fn rough_split(script: &str) -> Vec<Vec<String>> {
    let words = |p: &str| p.split_whitespace().map(|w| w.trim_matches(['"', '\'']).to_string()).collect::<Vec<_>>();
    script.split(|c| "|;&\r\n(){}`<>".contains(c)).map(words).filter(|c| !c.is_empty()).collect()
}

/// Split a POSIX command line into simple commands. The second value explains
/// a construct that prevents a low-risk classification.
#[allow(clippy::type_complexity)]
pub fn split_posix(script: &str) -> Result<(Vec<Vec<String>>, Option<String>), String> {
    let s = words::read(script, false)?;
    let text = |c: Vec<Word>| c.into_iter().map(|w| w.text).collect();
    Ok((s.commands.into_iter().map(text).collect(), s.floor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cl() -> Classifier<'static> {
        Classifier { rules: &[], restricted_network: false }
    }

    #[test]
    fn explicit_shell_never_lowers_the_risk() {
        let c = cl();
        let pipe = "ls | wc -l";
        assert_eq!(c.script(ShellKind::Posix, pipe).0, Risk::R0);
        for line in [pipe, "cargo build", "cargo test", "ls > out", "sh -c ls"] {
            let (risk, why) = c.argv("bash", &["-c".into(), line.into()]);
            assert!(risk >= Risk::R3 && why.starts_with("bash -c:"), "{line}: {why}");
        }
        assert_eq!(c.argv("bash", &["-c".into(), "rm -rf /".into()]).0, Risk::R5);
        for (prog, flag) in [("cmd.exe", "/c"), ("powershell", "-Command"), ("bash", "-lc")] {
            assert!(c.argv(prog, &[flag.into(), pipe.into()]).0 >= Risk::R3);
        }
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

    /// Lines whose effect is hidden from a reader that is less exact than the
    /// shell, and options that write or run something.
    const HIDDEN: &[&str] = &[
        // This is a word and no number of a file.
        "echo ''2>a",
        // Set a variable.
        "echo {PATH}>/dev/null; ls",
        "echo {HOME}</dev/null; cat $HOME/x",
        "ls {a}<&1",
        // What a variable or a pattern makes of a word.
        "find $PWD",
        "find $HOME/x -name y",
        "cat $PWD/x",
        "find src -name *.rs",
        "find . -mtime -*",
        "find . -name -d*",
        "find . -name d*",
        "sort --random-source -* g",
        "sort -k x* g",
        "rg -e -* .",
        "rg -e x* .",
        "rg -g x* y",
        "diff -L a* b c",
        "git log -S x*",
        "git log --author x*",
        "git log -* x",
        "ls *.rs",
        "cat *",
        "ls $X",
        "ls \"$X\"",
        "cat -*",
        "[ \"$X\" = y ]",
        "printf '%s\\n' \"$X\"",
        "cat x$HOME",
        "cat =ls",
        "/usr/BIN/ls",
        // Secrets of services.
        "systemctl show nginx",
        "systemctl show -p Environment nginx",
        "systemctl show -p ActiveState,Environment nginx",
        "systemctl show --property=ExecStart nginx",
        "systemctl cat nginx",
        "docker inspect c",
        "docker image inspect x",
        "docker image rm x",
        "docker network rm x",
        "docker compose up",
        "docker compose -f x ps",
        "docker compose ps -a",
        "kubectl cluster-info dump",
        "kubectl rollout history deployment/x --revision=2",
        "sed 'w out' -e p README",
        "uniq README -c",
        "printf '%d' PATH=5",
        "printf -- '%*s' PATH=5 x",
        "printf '%.*f' x=1 2",
        "printf '%d' 'a%=1'",
        "ls d | xargs strings",
        "ls d | xargs -n1 du",
        "ls d | xargs getent",
        "docker compose config",
        "kubectl describe pod y",
        "kubectl get pods -o yaml",
        "kubectl get pods -o jsonpath='{.items}'",
        "git remote get-url --all origin",
        "git remote set-url origin x",
        "git reflog expire --all",
        "git reflog delete x",
        "git reflog show --output=x",
        // More addresses with such services.
        "curl http://100.100.100.200/latest",
        "curl http://[64:ff9b::169.254.169.254]/",
        "curl http://[2002:a9fe:a9fe::1]/",
        "curl http://metadata.goog/",
        // Not enough words.
        "timeout 5* ls",
        "timeout 5",
        "timeout",
        "timeout 5*",
        "nice",
        "xargs -n",
        "git -C",
        // Quotes and expansion.
        "echo $'\\'' ; touch p1 #'",
        "echo $\"x\"",
        "echo ${x:='$(touch p2)'} ${x@P}",
        "echo ${x@P}",
        "echo ${#x}",
        "echo $[1+1]",
        "echo $x[1]",
        "find d1 -{delete,print}",
        "find . -{exec,ok} touch x \\;",
        "find . -de{lete,pth}",
        "sort {-o,x} y",
        "echo {a,{b,c}}",
        "echo \u{a0}#; touch p5",
        "echo \u{3000}#; touch p5",
        "echo x > 1",
        "echo x > 2",
        "echo x 1>1",
        "echo x &>1",
        "echo x >&file",
        "echo x <> file",
        "cat <$F",
        "cat < /dev/tcp/host/80",
        "ls >'a b'",
        "ls 2>/dev/null2",
        "ls \\\n> x",
        // Words that are known only when it runs.
        "find . $X",
        "sort $X f",
        "sort \"$X\"",
        "cat $FILE",
        "ping $HOST",
        "find *",
        "find -d*",
        "sort *",
        "rg x *.c",
        // Programs with arguments that nobody has seen.
        "echo touch p6 | xargs env",
        "echo rm | xargs",
        "echo . -delete | xargs find",
        "ls | xargs sort",
        "ls | xargs -I{} sort {}",
        "ls | xargs git status",
        "ls | xargs curl",
        "ls | xargs --process-slot-var=X cat",
        "ls | xargs sh -c x",
        // Numbers and names that shells compute.
        "test -v 'a[$(touch p3)]'",
        "[ -v 'a[$(touch p3)]' ]",
        "test 'a[$(touch p3)]' -eq 0",
        "[ x -eq 'a[`touch p3`]' ]",
        "printf -v 'a[$(touch p4)]' x",
        "printf %d 'a[$(touch p4)]'",
        "$X -v",
        // Options that write or run.
        "sort -uo target src",
        "sort -no target src",
        "sort --output=target src",
        "sort --outp=target src",
        "sort --compress-program=./x src",
        "sort -T dir src",
        "sort src -o target",
        "uniq - target",
        "uniq src target",
        "uniq -c src target",
        "uniq src *",
        "find . -fprintf f x",
        "find . -fls f",
        "find . -files0-from f",
        "rg --pre ./x y",
        "rg --hostname-bin=./x y",
        "diff --output=x a b",
        "file -C -m magic",
        "journalctl --cursor-file=F",
        "journalctl --vacuum-size=1K",
        "journalctl --rotate",
        "ss -D F",
        "ss -K dst host",
        "lsof -D bfile",
        "lspci -O x",
        "date -s tomorrow",
        "date 01010000",
        "dmesg -C",
        "dmesg -c",
        "dmesg -n 1",
        "hostname new",
        "hostname -F file",
        "top",
        "top -d 1",
        "arch -x86_64 rm x",
        "env X=1 ls",
        "env ls",
        "fc -s",
        "nslookup",
        "nslookup -",
        "ps auxe",
        "ps eww",
        "ps -E",
        "ps -eo environ",
        "service ../../tmp/x status",
        "service x restart",
        "ip -batch f",
        "ip -b f show",
        "ip link set x down",
        "time -o f ls",
        "time -ao f ls",
        "nice -n 5 touch x",
        "nice --unknown ls",
        "timeout $T ls",
        "stdbuf -oL touch x",
        "command touch x",
        "tree -o f",
        "tree -Lo 1 f",
        "tree -R -H . -L 1",
        "systemctl -H host status x",
        "systemctl status x -M c",
        // The configuration of a cluster names programs that run.
        "kubectl get pods --kubeconfig=./k.yaml",
        "kubectl --kubeconfig ./k.yaml get pods",
        "kubectl get pods --server=http://x",
        "kubectl get --raw /api/v1/x",
        "kubectl cluster-info dump --output-directory=x",
        "kubectl get secrets",
        "kubectl get pods,Secrets",
        "docker --config x ps",
        "docker -H tcp://x ps",
        "docker stats",
        "docker top c e",
        // `curl`.
        "curl -w '%output{/tmp/x}text' http://host",
        "curl -w @f http://host",
        "curl -w@f http://host",
        "curl FILE:///etc/passwd",
        "curl file:///etc/passwd",
        "curl File:/etc/passwd",
        "curl gopher://host/x",
        "curl ftp.host.com/x",
        "curl http://169.254.169.254/latest/meta-data/",
        "curl http://169.254.169.254.nip.io@169.254.169.254/",
        "curl http://2852039166/",
        "curl http://0xa9fea9fe/",
        "curl http://0251.0376.0251.0376/",
        "curl 169.254.169.254/latest",
        "curl HTTP://169.254.169.254/",
        "curl http://[fe80::1]/",
        "curl http://[::ffff:169.254.169.254]/",
        "curl http://metadata.google.internal/",
        "curl http://METADATA.google.internal./",
        "curl http://host/$NAME",
        "curl http://host/${NAME}",
        "curl http://host/{a,b}",
        "curl http://h*st/",
        "curl http://host/* -K f",
        "curl -m 1* http://host/",
        "curl 'http://host/{a,b}'",
        "curl 'http://host/[1-9]'",
        "curl http://user:pass@host/",
        "curl http://host -K f",
        "curl -K f http://host",
        "curl -so f http://host",
        "curl -sO http://host/x",
        "curl -d @f http://host",
        "curl -F a=@f http://host",
        "curl -H @f http://host",
        "curl -b f -c g http://host",
        "curl -x http://p http://host",
        "curl --unix-socket /run/docker.sock http://x",
        "curl http://a http://b",
        "curl -sfo/etc/x http://a",
        // It goes where the answer says.
        "curl -L http://10.0.0.1/",
        "curl -sL http://host/",
        "curl --location http://host/",
        // A line that goes on where it ends.
        "echo \"$\\\n(touch p)\"",
        "echo \"$\\\n{x:=y}\"",
        "echo $\\\n(touch p)",
        "cat \"$HOME\\\nX\"",
        "cat $HOME\\\nX",
        "echo \"`\\\nid`\"",
        "find . -del\\\nete",
        "find . \"-del\\\nete\"",
        "ls #\\\ntouch p",
        // Forms of one shell.
        "cat $~x",
        "cat $^x",
        "cat $=x",
        "cat $+x",
        "cat $HOME:h",
        "cat ${HOME}:h",
        // Values that look like the end of the options.
        "git grep -e -- -O./x.sh",
        "git grep -e -- --open-files-in-pager=./x.sh",
        "git diff --no-index -S -- --output=FILE a b",
        "git blame -S -- --output=FILE a",
        "git log -G -- --output=FILE",
        "git log -- --output=FILE",
        "git log --format=%GK",
        "git log --pretty='%h %G?'",
        "git for-each-ref --format='%(signature)'",
        "git branch --format='%(contents:signature)'",
        "git cat-file --textconv HEAD:x",
        "git cat-file --filters HEAD:x",
        "git cat-file --batch --filters",
        "git show-ref --exclude-existing",
        "git ls-tree --unknown HEAD",
        "git log -Z",
        "git branch -avD x",
        "git branch -avm x",
        "git branch -av new",
        "git branch --sort=x new",
        "git tag --sort=x new",
        "git tag -n3 new",
        "git tag -nx",
        "git tag --contains x -d y",
        // Names from data.
        "xargs cat < list",
        "ls | xargs cat < list",
        "grep . < list | xargs cat",
        "sort --files0-from=list",
        "sort --files0-from list",
        "wc --files0-from=list",
        "du --files0=list",
        "file -f list",
        "file --files-from=list",
        "strings @list",
        "strings *",
        "git ls-files --format=/etc/x | xargs cat",
        "git ls-files --format /etc/x | xargs cat",
        "git diff --name-only --line-prefix=/etc/ | xargs cat",
        "git diff --name-only --dst-prefix=/etc/ | xargs cat",
        "git diff --name-only a b | xargs cat",
        "git grep -l --line-prefix=/ x | xargs cat",
        "git show --name-only | xargs cat",
        "ls --time-style=+/etc/x -l | xargs cat",
        "ls -l | xargs cat",
        "ls -Q | xargs cat",
        "ls | xargs echo /etc/x | xargs cat",
        "ls | xargs -I{} echo /etc/{} | xargs cat",
        "find . | grep -o x | xargs cat",
        "grep -l --label=/etc/x . | xargs cat",
        "rg -l --path-separator=x y | xargs cat",
        "rg -l --replace=x y | xargs cat",
        "find . | head -c 5 | xargs cat",
        // Clusters.
        "kubectl -f get apply",
        "kubectl -f get delete -f x",
        "kubectl --server x get pods",
        "kubectl get s?crets",
        "kubectl get $X",
        "kubectl get -f http://x",
        "kubectl get -k dir",
        "kubectl logs -k dir",
        "kubectl describe --filename=x",
        "kubectl get pods -o go-template-file=x",
        "kubectl get pods -ocustom-columns-file=x",
        "kubectl -ojson get pods",
        // Programs and their environment.
        "ps -uroot e",
        "ps -furoot e",
        "ps -u root e",
        "ps -Csleep e",
        "ps -C sleep e",
        "ps -xC sleep",
        "ps -xe",
        "ps -ve",
        "ps -eTL",
        "ps -e -u",
        "ps -e -u nobody_there",
        "ps -u jenkins",
        "ps -u go -o time",
        "ps -eo pid -u nobody",
        "ps --user o e",
        "ps --sort pid e",
        "ps axe",
        "ps -o pid,environ",
        "ps -oenviron",
        "ps --format environ",
        // Diagnostic programs.
        "dig -f FILE @host",
        "dig -fFILE @host",
        "dig -4f FILE @host",
        "dig -k key host",
        "dig *",
        "ping -f host",
        "mtr -F list",
        "mtr --filename=list",
        "host --unknown x",
        "nslookup -x host",
        "nslookup host -",
        "traceroute --unknown host",
        // More.
        "printf '%n' x",
        "printf '%5n' x",
        "printf '%%%n' x",
        "printf %ln x",
        "printf * x",
        "lspci -M x -O y",
        "rg -z x",
        "rg --search-zip x",
        "file -z x",
        "file -S x",
        "lsof -k x",
        "lsof +m x",
        "jq -f x",
        "jq --from-file x",
        "jq -L d .",
        "jq 'import \"a\" as $x; .' f",
        "jq 'include \"a\"; .' f",
        "jq --rawfile a b .",
        "ls | xargs jq .",
        "getent shadow",
        "getent gshadow x",
        "comm --unknown a b",
        "paste -x a",
        "shasum --unknown a",
        "sed s/a*/b/ f",
        "git config --get *",
        // `git`.
        "git -c core.fsmonitor=./x status",
        "git --git-dir=x status",
        "git --exec-path=x status",
        "git -C dir commit -m x",
        "git -C dir -c a=b status",
        "git grep -O x",
        "git grep -Oless x",
        "git grep -nO x",
        "git grep --open-files-in-pager x",
        "git grep --open-files=./x y",
        "git grep --ext-grep x",
        "git diff --output=f",
        "git diff --outp=f",
        "git log --output f",
        "git diff --ext-diff",
        "git log --textconv -p",
        "git log --ext-diff -p",
        "git log --show-signature",
        "git diff $X",
        "git diff *",
        "git $X",
        "git worktree add x",
        "git worktree list x",
        "git worktree prune",
        "git config --get http.x.extraheader",
        "git config a b",
        "git config --get-regexp .",
        "git config --unset a",
        "git config -f x --get a",
        "git merge-base --unknown a b",
        "git status --unknown",
        // `sed`.
        "sed 'w f' x",
        "sed '1w f' x",
        "sed -n '/a/w f' x",
        "sed 's/a/b/w f' x",
        "sed 's/a/b/gw f' x",
        "sed 's/a/touch x/e' x",
        "sed 's,a,b,e' x",
        "sed '1e touch x' x",
        "sed e x",
        "sed 'r f' x",
        "sed 'R f' x",
        "sed 'W f' x",
        "sed -e p -e 'w f' x",
        "sed -np -e'w f' x",
        "sed --expression='w f' x",
        "sed -f script x",
        "sed -nf script x",
        "sed -ni p x",
        "sed -i.bak p x",
        "sed --in-place p x",
        "sed --in-pl p x",
        "sed '{w f\n}' x",
        "sed 's/[/]/x/w f/' x",
        "sed 's/[\\/]w f\\/]/x/' x",
        "sed 'a\\\nx' x",
        "sed '/[[:alpha:]/w f' x",
        "sed $S x",
        "sed p; touch x",
        // Which program this is depends on the project.
        "cargo --version",
        "npm --version",
        "./git --version",
        "node --version x",
        "python3 --version -c x",
    ];

    #[test]
    fn names_for_xargs_come_from_programs_that_find_them() {
        for s in [
            "find . -name x | grep -v y | sort | head -5 | xargs cat",
            "rg -l foo src | xargs wc -l",
            "grep -rl foo . | xargs -n1 head -5",
            "git ls-files | xargs grep -n x",
            "git diff --name-only | xargs ls -l",
            "echo a b | xargs ls",
        ] {
            assert!(cl().script(ShellKind::Posix, s).0 <= Risk::R1, "{s}: {:?}", cl().script(ShellKind::Posix, s));
        }
        for s in [
            "echo x | xargs cat",
            "printf %s%s a b | xargs cat",
            "cat list | xargs cat",
            "sort list | xargs cat",
            "head -1 list | xargs cat",
            "grep x list | xargs cat",
            "grep -h -r x | xargs cat",
            "rg x | xargs cat",
            "find . -printf x | xargs cat",
            "find . | sed s/a/b/ | xargs cat",
            "echo x | time xargs cat",
            "xargs cat < list; tr a b",
        ] {
            assert_eq!(cl().script(ShellKind::Posix, s).0, Risk::R3, "{s}");
        }
    }

    #[test]
    fn nohup_writes_a_file() {
        assert_eq!(cl().script(ShellKind::Posix, "nohup ls").0, Risk::R2);
        assert_eq!(cl().script(ShellKind::Posix, "nohup touch x").0, Risk::R3);
    }

    #[test]
    fn nothing_hidden_from_the_reader_is_low() {
        let low: Vec<_> = HIDDEN
            .iter()
            // What stands there for any program is judged by its place.
            .map(|s| s.replace("touch ", "truncate "))
            .map(|s| (cl().script(ShellKind::Posix, &s), s))
            .filter(|v| v.0.0 < Risk::R3)
            .collect();
        assert!(low.is_empty(), "{low:#?}");
    }

    /// Windows starts the same program for each of these, others do not.
    #[test]
    fn another_spelling_is_another_program_but_on_windows() {
        for s in ["SORT x", "ls.exe"] {
            assert_eq!(cl().script(ShellKind::Posix, s).0 < Risk::R3, cfg!(windows), "{s}");
        }
    }

    /// A directory can have any name, also that of the other system.
    #[test]
    fn only_the_directories_of_this_system_have_its_programs() {
        for (s, on_windows) in [("c:/windows/ls", true), ("C:/Windows/cat x", true), ("/usr/bin/ls", false)] {
            let low = cl().script(ShellKind::Posix, s).0 < Risk::R3;
            assert_eq!(low, cfg!(windows) == on_windows, "{s}");
        }
    }

    #[test]
    fn what_people_rely_on_stays_low() {
        let mut wrong = vec![];
        for (s, max) in [
            ("ls | xargs cat", 0),
            ("ls | xargs -n1 -I{} grep -l x {}", 0),
            ("find . -name '*.rs' -print0 | xargs -0 grep -n foo", 0),
            ("find . -type f -name \\*.rs | xargs wc -l", 0),
            ("find . \\( -name a -o -name b \\) -prune -o -print", 0),
            ("find crates -maxdepth 2 -not -path './target/*' -newer x", 0),
            // With a pattern or `$HOME` in front it depends on the files that
            // are there: see `tests/named.rs`.
            ("find src -name '*.rs'", 0),
            ("find \"$HOME/x\" -name y", 0),
            ("ls src/*.rs", 0),
            ("[ a = b ]", 0),
            ("cat -- *", 0),
            ("cat src/*.rs", 0),
            ("cat {a,b}.txt", 0),
            ("head -n 20 file{1..3}", 0),
            ("cat < file", 0),
            ("echo \"$X done\"", 0),
            ("echo $? $$", 0),
            ("echo $HOME", 0),
            ("cd ~/x && ls", 0),
            ("cat 'it'\\''s'", 0),
            ("grep -E 'a|b' f", 0),
            ("grep 'x$' f", 0),
            ("grep -c '${x}' f", 0),
            ("ls 2>&1 >/dev/null", 0),
            ("ls &>/dev/null; pwd", 0),
            ("sort -t: -k2,2n -u f", 0),
            ("sort -rn | uniq -c | sort -rn | head", 0),
            ("uniq -c f", 0),
            ("sort ./*", 0),
            ("rg -n --glob '*.rs' foo src", 0),
            ("rg -n foo -- *.c", 0),
            ("diff -u a b", 0),
            ("diff -r --brief a b", 0),
            ("file x", 0),
            ("test -f x && echo yes || echo no", 0),
            ("[ -d x ] && [ 3 -lt 4 ]", 0),
            ("date +%Y-%m-%d", 0),
            ("date -u -d '1 day ago' +%s", 0),
            ("journalctl -u app --since '1 hour ago' --no-pager -n 50", 0),
            ("journalctl -xeu app", 0),
            ("dmesg -T | tail", 0),
            ("ss -tlnp", 0),
            ("lsof -i :8080", 0),
            ("lsof -nP -iTCP:8080 -sTCP:LISTEN", 0),
            ("ps aux", 0),
            ("ps -ef", 0),
            ("ps -eo pid,comm,pcpu --sort=-pcpu", 0),
            ("ps -p 12 -o pid=,args=", 0),
            ("top -bn1 | head -20", 0),
            ("top -b -n 1", 0),
            ("ip a", 0),
            ("ip -br addr show dev eth0", 0),
            ("ip route get 1.1.1.1", 0),
            ("service nginx status", 0),
            ("systemctl status nginx --no-pager -l", 0),
            ("systemctl --failed", 0),
            ("systemctl list-units --type=service --state=running", 0),
            ("nice -n 5 ls", 0),
            ("time ls", 0),
            ("command -v node", 0),
            ("timeout -k 1 5s ls", 0),
            ("docker ps -a", 1),
            ("docker logs --tail 100 -f c", 1),
            ("docker stats --no-stream", 1),
            ("kubectl get pods -A -o wide", 1),
            ("kubectl -n x logs deploy/y --tail=50", 1),
            ("kubectl --context c get nodes", 1),
            ("kubectl rollout status deploy/x", 1),
            ("curl -s https://example.com/a?b=c", 1),
            ("curl -sS -o /dev/null -w '%{http_code}' http://localhost:8080/", 1),
            ("curl localhost:8080/health", 1),
            ("curl HTTP://example.com", 1),
            ("curl -I http://127.0.0.1/", 1),
            // Fewer questions, where it is certain.
            ("git branch -av", 0),
            ("git branch -vva", 0),
            ("git branch --contains HEAD", 0),
            ("git branch -r --merged main", 0),
            ("git branch --sort=-committerdate", 0),
            ("git tag --sort=-v:refname", 0),
            ("git tag -n3", 0),
            ("git tag --contains HEAD", 0),
            ("git ls-tree -r --name-only HEAD", 1),
            ("git show-ref --heads", 1),
            ("git for-each-ref --sort=-committerdate --format='%(refname)' refs/heads", 1),
            ("git cat-file -p HEAD:x", 1),
            ("git cat-file -t HEAD", 1),
            ("git blame -L1,5 -w x", 1),
            ("git log -5 -p -M -U3", 1),
            ("git log -S foo -- x", 1),
            ("comm -12 a b", 0),
            ("paste -d, a b", 0),
            ("shasum -a 256 x", 0),
            ("ls |& cat", 0),
            ("jq -r '.a | .b' x", 0),
            ("jq --arg a b '.x == $a' f", 0),
            ("cat x \\\n  y", 0),
            ("echo \"cost: $\"", 0),
            ("echo \"$HOME: $PWD\"", 0),
            ("printf '100%% of %s\\n' x", 0),
            ("ps -ax -o pid,comm", 0),
            ("ps -aux", 0),
            ("ps auxf --sort=-rss", 0),
            ("ps aux --sort -rss", 0),
            ("ps -eLf", 0),
            ("ps -u root -o pid,time", 0),
            ("ps -C sleep -o pid", 0),
            ("ps -u postgres", 0),
            ("dig +short example.com MX @1.1.1.1", 1),
            ("ping -c 3 -W 2 example.com", 1),
            ("nslookup -type=mx example.com", 1),
            ("traceroute -n example.com", 1),
            ("mtr -rwc 5 example.com", 1),
            ("lspci -nn", 0),
            ("wc -l --total=never x", 0),
            ("kubectl --namespace x --context=c get pod y -o wide", 1),
            ("kubectl logs -f pod -n x", 1),
            ("systemctl show -p ActiveState,SubState nginx", 0),
            ("docker image ls", 1),
            ("docker network ls --no-trunc", 1),
            ("git remote get-url origin", 0),
            ("git reflog", 0),
            ("git reflog show -5", 0),
            ("git -C dir status", 1),
            ("git --no-pager log --oneline -5", 1),
            ("git --no-pager -C dir diff --stat", 1),
            ("git diff HEAD~1 -- src/*.rs", 1),
            ("git log -p -S'foo' --since='1 week'", 1),
            ("git log --format='%h %s' --graph --all", 1),
            ("git show HEAD:src/x.rs", 1),
            ("git grep -n foo -- '*.rs'", 1),
            ("git rev-list --count HEAD", 1),
            ("git merge-base main HEAD", 1),
            ("git rev-parse --show-toplevel --abbrev-ref HEAD", 1),
            ("git ls-files --others --exclude-standard", 1),
            ("git blame -L 1,5 x", 1),
            ("git worktree list --porcelain", 0),
            ("git config --get user.name", 0),
            ("git status -sb", 1),
            ("git --version", 0),
            ("tree -L 2 -a", 0),
            ("tree -I 'target|node_modules' src", 0),
            ("sed -n '1,20p' f", 0),
            ("sed -n 5p f", 0),
            ("sed 's/a/b/g' f", 0),
            ("sed -E 's|([a-z]+)/x|\\1|' f", 0),
            ("sed -e 's/^ *//' -e '/^$/d'", 0),
            ("sed -n '/start/,/end/p' f", 0),
            ("sed '$d' f", 0),
            ("sed 's/[[:space:]]*$//' f", 0),
            ("node --version", 0),
            ("python3 --version", 0),
        ] {
            let v = cl().script(ShellKind::Posix, s);
            if v.0 != Risk::new(max) {
                wrong.push(format!("{s}: {} {}", v.0, v.1));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn quotes_hide_nothing_in_other_shells() {
        use ShellKind::*;
        for (k, s, min) in [
            (PowerShell, "sort.exe '/o' x y", 3),
            (PowerShell, "sort.exe \"/o\" x y", 3),
            (PowerShell, "find . '-delete'", 3),
            (PowerShell, "git diff '--output=x'", 3),
            (PowerShell, "git diff \"--output=x\"", 3),
            (PowerShell, "'x' | Remove-Item", 4),
            (PowerShell, "Get-Content \u{2018}a\u{2019}; x", 3),
            (PowerShell, "Get-Content \"$(rm x)\"", 3),
            (PowerShell, "Get-Content a\u{a0}b", 3),
            (PowerShell, "git --% status", 3),
            (PowerShell, "ls # x\nrm y", 3),
            (PowerShell, "Get-WindowsUpdate -Install", 3),
            (PowerShell, "Get-Credential", 3),
            (PowerShell, "get-x\\run.ps1", 3),
            (PowerShell, "get-x/evil.exe", 3),
            (PowerShell, "get-x.ps1", 3),
            (PowerShell, "get-x:y", 3),
            (PowerShell, "Get-Whatever", 3),
            (PowerShell, "Get-Process -ComputerName x", 3),
            (PowerShell, "Get-Content Env:TOKEN", 3),
            (PowerShell, "'x' | Get-Content", 3),
            (PowerShell, "gci | xargs cat", 3),
            (PowerShell, "Get-Content x | ConvertFrom-Csv | Get-Content", 3),
            // A list becomes several words.
            (PowerShell, "find . x,-delete", 3),
            (PowerShell, "git log x,--output=y", 3),
            (PowerShell, "find . \u{2013}delete", 3),
            (Cmd, "tasklist /s host", 3),
            (Cmd, "findstr /f:list x", 3),
            (Cmd, "sort x /O y", 3),
            // Options of programs differ in their case.
            (Cmd, "curl -K x", 3),
            (Cmd, "curl -F x", 3),
            (Cmd, "sort x /o y", 3),
            (Cmd, "dir >nulx", 3),
            (Cmd, "dir 2>nul.txt", 3),
            (Cmd, "echo x>nul & del y", 3),
            (Cmd, "dir & echo x 2>&1y", 3),
        ] {
            let v = cl().script(k, s);
            assert!(v.0 >= Risk::new(min), "{s}: {} {}", v.0, v.1);
        }
        for (k, s) in [
            (PowerShell, "Get-Content 'it''s' | Select-String \"a b\""),
            (PowerShell, "Get-ChildItem *.log 2>&1 | Measure-Object"),
            (Cmd, "dir >nul 2>&1"),
            (Cmd, "findstr x f 2>nul"),
        ] {
            assert_eq!(cl().script(k, s).0, Risk::R0, "{s}: {}", cl().script(k, s).1);
        }
    }

    /// What a rule for one command is compared with are the commands that the
    /// shell runs, or it is said that they are not known.
    #[test]
    fn a_line_has_the_same_commands_for_rules() {
        use ShellKind::*;
        let parts = |k, s: &str| {
            let (c, known) = cl().parts(k, s, &read(k, s));
            (c.into_iter().map(|c| c.1.join(" ")).collect::<Vec<_>>(), known)
        };
        for (k, s, want) in [
            (PowerShell, "npm run x\rRemove-Item y", vec!["npm run x", "Remove-Item y"]),
            (PowerShell, "npm run 'a;b' | tee y", vec!["npm run a;b", "tee y"]),
            (Cmd, "npm run x & del y", vec!["npm run x", "del y"]),
            (Posix, "npm run x\nrm y", vec!["npm run x", "rm y"]),
        ] {
            assert_eq!(parts(k, s), (want.into_iter().map(String::from).collect(), true), "{s:?}");
        }
        for (k, s) in [
            (Cmd, "npm run x\rdel y"),
            (Cmd, "npm run x^\n& del y"),
            (Posix, "npm run x\rrm y"),
            (PowerShell, "npm run x\u{85}del y"),
            (PowerShell, "npm run x\u{2028}del y"),
            (PowerShell, "npm run (del y)"),
            (PowerShell, "npm run x\u{b}del y"),
        ] {
            assert!(!parts(k, s).1, "{s:?}");
        }
    }

    #[test]
    fn long_or_deep_lines_are_not_looked_at_to_the_end() {
        let long = format!("ls {}", "a ".repeat(40_000));
        for k in [ShellKind::Posix, ShellKind::PowerShell, ShellKind::Cmd] {
            assert_eq!(cl().script(k, &long).0, Risk::R3, "{k:?}");
            assert!(!cl().parts(k, &long, &read(k, &long)).1, "{k:?}");
        }
        for (n, low) in [(2, true), (15, true), (17, false), (5000, false), (12_000, false)] {
            let v = cl().script(ShellKind::Posix, &format!("{}ls", "nice ".repeat(n)));
            assert_eq!(v.0 < Risk::R3, low, "{n}: {}", v.1);
        }
        // As the list of a program, which has no such limit.
        let args: Vec<String> = vec!["nice".into(); 200_000];
        assert_eq!(cl().argv("nice", &args).0, Risk::R3);
        assert_eq!(cl().argv("sudo", &args).0, Risk::R3);
    }

    #[test]
    fn a_rule_of_the_operator_lowers_only_certain_words() {
        let rule = |program: &str, risk: &str| CommandRule {
            program: program.into(),
            args: vec!["*".into()],
            any_args: true,
            risk: risk.into(),
        };
        let rules = [rule("deploy", "R1"), rule("cat", "R4")];
        let c = Classifier { rules: &rules, restricted_network: false };
        let go = |s: &str| c.script(ShellKind::Posix, s).0;
        assert_eq!(go("deploy status"), Risk::R1);
        assert_eq!(go("deploy $X"), Risk::R3);
        assert_eq!(go("ls | xargs deploy x"), Risk::R3);
        // To raise it needs no certainty.
        assert_eq!(go("cat $X"), Risk::R4);
    }
}
