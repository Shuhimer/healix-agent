//! Which options of a program only read.
//!
//! The lists name what is allowed. An option that is missing here asks, also
//! if it is harmless, new, or a shortened form of one that is listed.
use super::words::Word;
use std::sync::LazyLock;

/// The options of a program.
#[derive(Clone, Copy, Default)]
pub struct Options {
    /// Letters without a value. They can stand together.
    pub flags: &'static str,
    /// Letters with a value, attached or as the next word.
    pub values: &'static str,
    /// Letters whose value can only be attached.
    pub maybe: &'static str,
    /// Without the dashes, separated by spaces. With `=` the value can be the
    /// next word.
    pub long: &'static str,
    /// The program knows no attached values: letters after one that takes a
    /// value are letters again.
    pub apart: bool,
}

/// What a command line gives to a program.
#[derive(Debug, Default)]
pub struct Given {
    /// Positions of the words that are no options.
    pub operands: Vec<usize>,
    /// Options in their order, with their values.
    pub options: Vec<(String, String)>,
}
impl Given {
    pub fn has(&self, name: &str) -> bool {
        self.options.iter().any(|o| o.0 == name)
    }
}

impl Options {
    /// `Err` names what is not known to be harmless. With `first`, reading
    /// ends at the first operand, as for programs that run another.
    pub fn read(&self, args: &[Word], first: bool) -> Result<Given, String> {
        let mut out = Given::default();
        let mut at = 0;
        while at < args.len() {
            let w = &args[at];
            at += 1;
            if w.text == "--" && w.certain() {
                out.operands.extend(at..args.len());
                break;
            }
            if w.open {
                return Err(format!("{} can become an option; write ./ or -- before it", w.text));
            }
            if !w.text.starts_with('-') || w.text == "-" {
                if first {
                    out.operands.extend(at - 1..args.len());
                    break;
                }
                out.operands.push(at - 1);
                continue;
            }
            let next = |at: &mut usize| -> Result<String, String> {
                let Some(v) = args.get(*at) else { return Ok(String::new()) };
                *at += 1;
                match v.open && v.many {
                    true => Err(format!("{} can become an option; write ./ or -- before it", v.text)),
                    false => Ok(v.text.clone()),
                }
            };
            if let Some(l) = w.text.strip_prefix("--") {
                let (name, value) = l.split_once('=').map_or((l, None), |(n, v)| (n, Some(v.to_string())));
                let known = self.long.split_whitespace().find(|k| k.trim_end_matches('=') == name);
                let Some(known) = known else {
                    return Err(format!("--{name} is not known to be harmless"));
                };
                let value = match value {
                    Some(v) => v,
                    None if known.ends_with('=') => next(&mut at)?,
                    None => String::new(),
                };
                out.options.push((name.into(), value));
                continue;
            }
            let mut letters = w.text[1..].char_indices();
            while let Some((i, c)) = letters.next() {
                let rest = &w.text[1 + i + c.len_utf8()..];
                let value = if self.flags.contains(c) {
                    String::new()
                } else if self.values.contains(c) && self.apart {
                    if !rest.is_empty() {
                        return Err(format!("-{c} is not known to be harmless"));
                    }
                    next(&mut at)?
                } else if self.values.contains(c) || self.maybe.contains(c) {
                    letters = "".char_indices();
                    if rest.is_empty() && self.values.contains(c) { next(&mut at)? } else { rest.into() }
                } else {
                    return Err(format!("-{c} is not known to be harmless"));
                };
                out.options.push((c.into(), value));
            }
        }
        Ok(out)
    }
}

const fn o(flags: &'static str, values: &'static str, long: &'static str) -> Options {
    Options { flags, values, maybe: "", long, apart: false }
}

/// Programs that run the command after their own options, and what of these
/// changes only how it runs.
pub fn wrapper(name: &str) -> Option<Options> {
    Some(match name {
        "nice" => o("0123456789", "n", "adjustment="),
        "nohup" => o("", "", ""),
        // `-o` writes a file.
        "time" => o("pvlh", "", "portability verbose"),
        "stdbuf" => o("", "ioe", "input= output= error="),
        "setsid" => o("w", "", "wait"),
        "ionice" => o("t", "cn", "class= classdata= ignore"),
        "command" => o("p", "", ""),
        "timeout" => o("vfp", "sk", "signal= kill-after= preserve-status foreground verbose"),
        "xargs" => o(
            "0rtx",
            "nLIPds",
            "null no-run-if-empty verbose exit max-args= max-procs= max-lines max-chars= delimiter= replace",
        ),
        _ => return None,
    })
}

/// Programs that write or run something with some of their options.
pub fn options(name: &str) -> Option<Options> {
    Some(match name {
        "sort" => o(
            "bdfghiMnRrVcCmsuz",
            "kSt",
            "ignore-leading-blanks dictionary-order ignore-case general-numeric-sort human-numeric-sort \
             ignore-nonprinting month-sort numeric-sort random-sort reverse version-sort sort= check merge stable \
             unique zero-terminated key= field-separator= buffer-size= parallel= batch-size= random-source= \
             files0-from= debug help version",
        ),
        "uniq" => o(
            "cdDiuz",
            "fsw",
            "count repeated all-repeated group ignore-case unique zero-terminated skip-fields= skip-chars= \
             check-chars= help version",
        ),
        "file" => o(
            "bikLhNnprsSz0EvI",
            "fFmeP",
            "brief mime mime-type mime-encoding dereference no-dereference raw keep-going no-pad no-buffer \
             preserve-date special-files uncompress print0 extension apple separator= files-from= magic-file= \
             exclude= parameter= help version",
        ),
        "diff" => Options {
            maybe: "UC",
            ..o(
                "0123456789qsrNaiEZbBwuycenpTtdPH",
                "UCWLFIxXS",
                "normal brief report-identical-files context unified ed rcs side-by-side width= left-column \
                 suppress-common-lines show-c-function show-function-line= label= expand-tabs initial-tab tabsize= \
                 suppress-blank-empty recursive no-dereference new-file unidirectional-new-file \
                 ignore-file-name-case no-ignore-file-name-case exclude= exclude-from= starting-file= from-file= \
                 to-file= ignore-case ignore-tab-expansion ignore-trailing-space ignore-space-change \
                 ignore-all-space ignore-blank-lines ignore-matching-lines= text strip-trailing-cr minimal \
                 horizon-lines= speed-large-files color palette= help version",
            )
        },
        "rg" => o(
            "acFHhiIlLnNopPqsSuUvVwxz.0",
            "ABCEefgjmMrtTd",
            "after-context= before-context= context= auto-hybrid-regex binary block-buffered byte-offset \
             case-sensitive color= colors= column context-separator= count count-matches crlf debug dfa-size-limit= \
             encoding= engine= field-context-separator= field-match-separator= file= files files-with-matches \
             files-without-match fixed-strings follow glob= glob-case-insensitive heading help hidden iglob= \
             ignore-case ignore-file= ignore-file-case-insensitive include-zero invert-match json line-buffered \
             line-number line-regexp max-columns= max-columns-preview max-count= max-depth= max-filesize= mmap \
             multiline multiline-dotall no-binary no-block-buffered no-column no-config no-context-separator no-crlf \
             no-encoding no-filename no-fixed-strings no-follow no-heading no-hidden no-ignore no-ignore-dot \
             no-ignore-exclude no-ignore-files no-ignore-global no-ignore-messages no-ignore-parent no-ignore-vcs \
             no-invert-match no-json no-line-buffered no-line-number no-messages no-mmap no-multiline \
             no-multiline-dotall no-one-file-system no-pcre2 no-pcre2-unicode no-require-git no-search-zip no-stats \
             no-text no-trim no-unicode null null-data one-file-system only-matching passthru path-separator= pcre2 \
             pretty quiet regex-size-limit= regexp= replace= search-zip smart-case sort= sortr= sort-files stats \
             stop-on-nonmatch text threads= trace trim type= type-add= type-clear= type-list type-not= unrestricted \
             version vimgrep with-filename word-regexp",
        ),
        "dmesg" => Options {
            maybe: "L",
            ..o(
                "HkPrStTuwWxJ",
                "flKFs",
                "human kernel color nopager raw syslog show-delta reltime ctime notime userspace follow follow-new \
                 decode json time-format= facility= level= since= until= file= kmsg-file= buffer-size= help version",
            )
        },
        "journalctl" => Options {
            maybe: "bn",
            ..o(
                "0123456789aefklmqrxN",
                "ucpotgSUTDF",
                "no-pager follow since= until= unit= user-unit= user system identifier= exclude-identifier= priority= \
                 facility= grep= case-sensitive boot list-boots list-invocations lines output= output-fields= reverse \
                 catalog no-hostname utc quiet merge all dmesg fields no-full full no-tail pager-end cursor= \
                 after-cursor= show-cursor directory= file= field= disk-usage header truncate-newline help version",
            )
        },
        "ss" => o(
            "HOnralompieisTzZbQ046tudwxSV",
            "fA",
            "no-header oneline numeric resolve all listening options extended memory processes threads info summary \
             tos cgroup context contexts bpf ipv4 ipv6 packet tcp mptcp sctp udp dccp raw unix tipc vsock xdp \
             family= query= socket= help version",
        ),
        "lsof" => Options { maybe: "iTFsrgfL", ..o("abClnNOPRtUVwXhvo?", "cdpuSk", "") },
        "lspci" => o("tvnkbxmPD", "sdipM", "version"),
        "top" => o("bcHiSs1", "dnpuUwoeE", ""),
        "hostname" => {
            o("fiIsdaAyv", "", "fqdn long ip-address all-ip-addresses short domain alias all-fqdns help version")
        }
        "printenv" => o("0", "", "null"),
        "date" => Options {
            maybe: "I",
            ..o(
                "uR",
                "drv",
                "date= reference= utc universal rfc-email rfc-3339= iso-8601 debug resolution help version",
            )
        },
        "sed" => o(
            "nErsuz",
            "e",
            "quiet silent regexp-extended expression= separate unbuffered null-data posix debug sandbox help version",
        ),
        // A value stands never attached, or `-Lo x` would write.
        "tree" => Options {
            apart: true,
            ..o(
                "adfiFhpugsDCAnNlxqQvtcrUJXSk",
                "LPIHT",
                "dirsfirst filesfirst noreport gitignore info du prune si inodes device matchdirs ignore-case fromfile \
                 metafirst charset filelimit sort timefmt nolinks hintro houtro help version",
            )
        },
        "systemctl" => o(
            "alqr",
            "tnop",
            "all full failed plain no-legend legend no-pager user system quiet recursive reverse after before value \
             type= state= lines= output= property= show-types timestamp help version",
        ),
        "docker" | "podman" => Options {
            maybe: "f",
            ..o(
                "aqlst",
                "n",
                "all quiet latest size no-trunc filter= format= last= tail= since= until= timestamps details type= \
                 follow digests no-stream",
            )
        },
        "kubectl" => Options {
            maybe: "f",
            ..o(
                "ARwpi",
                "nlocL",
                "namespace= context= cluster= selector= output= container= all-namespaces all-containers \
                 field-selector= filename= watch watch-only show-labels show-kind show-managed-fields sort-by= \
                 no-headers label-columns= ignore-not-found recursive chunk-size= previous follow tail= since= \
                 since-time= timestamps prefix max-log-requests= limit-bytes= show-events containers \
                 api-group= api-version= namespaced verbs= categories= cached client short revision= \
                 request-timeout= timeout= output-watch-events subresource= help",
            )
        },
        _ => return None,
    })
}

/// `find`: whether every word is a place or a condition that changes nothing.
pub fn find_reads(args: &[Word]) -> Result<(), String> {
    const ACTS: &[&str] =
        &["-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprintf", "-fprint0", "-fls", "-files0-from"];
    const ONE: &str = "-name -iname -path -ipath -wholename -iwholename -regex -iregex -lname -ilname -size -type \
        -xtype -mtime -atime -ctime -mmin -amin -cmin -newer -anewer -cnewer -perm -user -group -uid -gid -maxdepth \
        -mindepth -inum -links -samefile -fstype -regextype -printf -context -used -D -f -flags -Btime -Bmin";
    const NONE: &str = "-print -print0 -ls -prune -quit -not -and -or -a -o -true -false -depth -d -empty -xdev -x \
        -mount -daystart -follow -readable -writable -executable -nouser -nogroup -noleaf -ignore_readdir_race \
        -noignore_readdir_race -warn -nowarn -H -L -P -E -X -s -O0 -O1 -O2 -O3 ( ) ! , -version --version -help --help";
    let list = |l: &str, t: &str| l.split_whitespace().any(|x| x == t);
    // Only exactly these words act, so most patterns cannot become one.
    let hits = |w: &Word| {
        let g = globset::GlobBuilder::new(&w.text).build();
        w.vars || !w.glob || g.map_or(true, |g| ACTS.iter().any(|a| g.compile_matcher().is_match(a)))
    };
    let mut it = args.iter();
    while let Some(w) = it.next() {
        if w.open && hits(w) {
            return Err(format!("{} can become an action", w.text));
        }
        if w.open || !w.text.starts_with('-') || list(NONE, &w.text) {
            continue;
        }
        if list(ONE, &w.text) || w.text.starts_with("-newer") && w.text.len() == 8 {
            if let Some(v) = it.next().filter(|v| v.open && v.many && hits(v)) {
                return Err(format!("{} can become an action", v.text));
            }
            continue;
        }
        return Err(match ACTS.contains(&w.text.as_str()) {
            true => format!("{} acts on files", w.text),
            false => format!("{} is not known to be harmless", w.text),
        });
    }
    Ok(())
}

/// `ps` can show the environment of other programs.
pub fn ps_reads(args: &[Word]) -> Result<(), String> {
    // What has its value in the next word.
    let takes = |w: &str| match w.starts_with('-') {
        true => w.ends_with(['o', 'O', 'p', 'u', 'U', 'C', 'g', 'G', 't', 's', 'q']),
        false => w.ends_with(['o', 'O', 'p', 'U', 't', 'k', 'q']),
    };
    let (mut value, mut first) = (false, true);
    for w in args {
        if !w.certain() && w.text != "$$" {
            return Err(format!("{} is not known before it runs", w.text));
        }
        let t = w.text.as_str();
        let environment = match t.strip_prefix('-') {
            Some(o) if !o.starts_with('-') => o.contains('E') || o.contains("env"),
            Some(o) => o.contains("env"),
            None if value => t.contains("env"),
            None => !t.contains(|c: char| c.is_ascii_digit()) && t.contains(['e', 'E']),
        };
        if environment {
            return Err("shows the environment of programs".into());
        }
        value = !t.starts_with("--") && (t.starts_with('-') || first) && takes(t);
        first = false;
    }
    Ok(())
}

/// `test` and `[`. Numbers are computed in some shells, which can run what is
/// in brackets, so only numbers are taken there.
pub fn test_reads(args: &[Word]) -> Result<(), String> {
    const ONE: &str = "-e -f -d -r -w -x -s -L -h -p -S -b -c -g -k -u -G -O -n -z -t -a -o -nt -ot -ef";
    const NUMBERS: &str = "-eq -ne -lt -le -gt -ge";
    let list = |l: &str, t: &str| l.split_whitespace().any(|x| x == t);
    let number = |w: Option<&Word>| {
        w.is_some_and(|w| {
            let t = w.text.strip_prefix('-').unwrap_or(&w.text);
            !w.open && (!t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) || t == "$?" || t == "$#")
        })
    };
    for (i, w) in args.iter().enumerate() {
        let t = w.text.as_str();
        if list(NUMBERS, t) {
            if !(i > 0 && number(args.get(i - 1)) && number(args.get(i + 1))) {
                return Err("compares something that is not a plain number".into());
            }
        } else if t == "-t" && !number(args.get(i + 1)) {
            return Err("-t without a number".into());
        } else if t.starts_with('-') && !list(ONE, t) && !number(Some(w)) {
            return Err(format!("{t} is not known to be harmless"));
        } else if w.many && w.open || t.contains('[') && t.contains(['$', '`']) {
            return Err(format!("{t} is not known before it runs"));
        }
    }
    Ok(())
}

/// Whether a script of `sed` only selects and changes lines on their way to
/// the output. `w`, `W`, `e`, `r` and `R` are not known here, neither as
/// commands nor after `s`.
pub fn sed_reads(script: &str) -> Result<(), String> {
    let odd = || "a script that is more than selecting and replacing".to_string();
    let s: Vec<char> = script.chars().collect();
    let mut at = 0;
    let get = |i: usize| s.get(i).copied();
    // After the character at `at` up to the next one like it.
    let section = |at: &mut usize, end: char, pattern: bool| -> Result<(), String> {
        let mut class = false;
        loop {
            *at += 1;
            match get(*at).ok_or_else(odd)? {
                '\n' => return Err(odd()),
                '\\' => {
                    // Systems differ in what a backslash means in brackets.
                    let next = get(*at + 1).filter(|c| *c != '\n').ok_or_else(odd)?;
                    if class && (next == end || matches!(next, ']' | '[' | '\\')) {
                        return Err(odd());
                    }
                    *at += 1;
                }
                // In brackets some take it as the end and others do not.
                c if c == end => return if class { Err(odd()) } else { Ok(()) },
                '[' if pattern && !class => {
                    class = true;
                    if get(*at + 1) == Some('^') {
                        *at += 1;
                    }
                    if get(*at + 1) == Some(']') {
                        *at += 1;
                    }
                }
                // `[:alpha:]` has brackets of its own.
                '[' if class && matches!(get(*at + 1), Some(':' | '.' | '=')) => {
                    let kind = get(*at + 1);
                    *at += 2;
                    while !(get(*at) == kind && get(*at + 1) == Some(']')) {
                        if get(*at).is_none_or(|c| c == end || c == '\n') {
                            return Err(odd());
                        }
                        *at += 1;
                    }
                    *at += 1;
                }
                ']' => class = false,
                _ => {}
            }
        }
    };
    let digits = |at: &mut usize| {
        while get(*at).is_some_and(|c| c.is_ascii_digit()) {
            *at += 1;
        }
    };
    let blank = |at: &mut usize| {
        while get(*at).is_some_and(|c| c == ' ' || c == '\t') {
            *at += 1;
        }
    };
    while at < s.len() {
        if matches!(s[at], ' ' | '\t' | '\n' | ';') {
            at += 1;
            continue;
        }
        // Up to two addresses.
        for _ in 0..2 {
            match get(at) {
                Some('$') => at += 1,
                Some('0'..='9') => {
                    digits(&mut at);
                    if get(at) == Some('~') {
                        at += 1;
                        digits(&mut at);
                    }
                }
                Some('+' | '~') => {
                    at += 1;
                    digits(&mut at);
                }
                Some('/') => {
                    section(&mut at, '/', true)?;
                    at += 1;
                    if get(at) == Some('I') {
                        at += 1;
                    }
                }
                _ => break,
            }
            blank(&mut at);
            if get(at) != Some(',') {
                break;
            }
            at += 1;
            blank(&mut at);
        }
        if get(at) == Some('!') {
            at += 1;
            blank(&mut at);
        }
        match get(at).ok_or_else(odd)? {
            'p' | 'P' | 'd' | 'D' | 'h' | 'H' | 'g' | 'G' | 'x' | 'n' | 'N' | '=' => at += 1,
            'q' | 'Q' => {
                at += 1;
                digits(&mut at);
            }
            c @ ('s' | 'y') => {
                at += 1;
                let end =
                    get(at).filter(|c| !c.is_alphanumeric() && !c.is_whitespace() && *c != '\\').ok_or_else(odd)?;
                section(&mut at, end, true)?;
                section(&mut at, end, false)?;
                at += 1;
                while c == 's' && get(at).is_some_and(|c| c.is_ascii_digit() || "gpiI".contains(c)) {
                    at += 1;
                }
            }
            _ => return Err(odd()),
        }
        blank(&mut at);
        if !matches!(get(at), None | Some(';' | '\n')) {
            return Err(odd());
        }
    }
    Ok(())
}

/// Whether `curl` only asks one web server for something, and shows it.
pub fn curl_reads(args: &[Word]) -> Result<(), String> {
    const CURL: Options = o(
        "sSfLIivk46",
        "mwo",
        "silent show-error fail location head include insecure compressed verbose max-time= connect-timeout= \
         write-out= retry= retry-delay= output=",
    );
    let given = CURL.read(args, false)?;
    // The value of a variable would be sent. The `?` of an address is a
    // pattern too, but one that finds other names only behind the same host.
    let address = |i: usize, w: &Word| given.operands.contains(&i) && w.glob && !w.open && !w.vars;
    if let Some((_, w)) = args.iter().enumerate().find(|(i, w)| !w.certain() && !address(*i, w)) {
        return Err(format!("{} is not known before it runs", w.text));
    }
    for (name, value) in &given.options {
        let nothing = value == "/dev/null" || value == "-" || cfg!(windows) && value.eq_ignore_ascii_case("nul");
        if matches!(name.as_str(), "o" | "output") && !nothing {
            return Err("writes a file".into());
        }
        if matches!(name.as_str(), "w" | "write-out") && (value.starts_with('@') || value.contains("%output")) {
            return Err("the format reads or writes a file".into());
        }
    }
    match given.operands.as_slice() {
        [one] => web_address(&args[*one].text),
        _ => Err("not exactly one address".into()),
    }
}

/// An address of the web that every program reads in the same way, and not
/// one where no tool may go.
fn web_address(url: &str) -> Result<(), String> {
    static HOST: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^(?:[A-Za-z0-9._-]+|\[[0-9A-Fa-f:.]+\])(?::[0-9]+)?$").expect("static"));
    let lower = url.to_lowercase();
    let rest = match lower.split_once("://") {
        Some(("http" | "https", _)) => &url[url.find("://").map_or(0, |i| i + 3)..],
        Some(_) => return Err("not an address of the web".into()),
        // It guesses the protocol from the name.
        None if ["ftp", "dict", "ldap", "imap", "smtp", "pop3"].iter().any(|p| lower.starts_with(&format!("{p}."))) => {
            return Err("not an address of the web".into());
        }
        None => url,
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let more = &rest[host.len()..];
    // Several addresses in one, or signs that programs read differently.
    if !HOST.is_match(host) || more.contains(['{', '}', '[', ']', '\\']) || more.contains(char::is_whitespace) {
        return Err("an address that is not read further".into());
    }
    let parsed = reqwest::Url::parse(&format!("http://{rest}")).map_err(|e| e.to_string())?;
    let name = parsed.host_str().unwrap_or("").trim_matches(['[', ']']).trim_end_matches('.').to_lowercase();
    let metadata = ["metadata", "metadata.google.internal", "instance-data", "instance-data.ec2.internal"];
    if metadata.contains(&name.as_str()) || name.parse().is_ok_and(crate::tools::forbidden_address) {
        return Err(format!("{name} is no address for tools"));
    }
    Ok(())
}

/// Options of `git` before the subcommand that change nothing. Returns the
/// position of the subcommand.
pub fn git_command(args: &[Word]) -> Option<usize> {
    const GIT: Options = o(
        "P",
        "C",
        "no-pager no-optional-locks no-replace-objects no-lazy-fetch no-advice literal-pathspecs glob-pathspecs \
         noglob-pathspecs icase-pathspecs",
    );
    GIT.read(args, true).ok()?.operands.first().copied()
}

/// Long options of the subcommands of `git` that only read. Not among them:
/// `--output`, `--ext-diff`, `--textconv`, `--show-signature` and
/// `--open-files-in-pager`, which write a file or run a program.
const GIT_LONG: &str = "abbrev abbrev-commit abbrev-ref absolute-git-dir after ahead-behind all all-match always \
    ancestry-path anchored and author author-date-order basic-regexp before binary bisect bisect-all bisect-vars \
    boundary branch branches break break-rewrites broken cached candidates cc check cherry cherry-mark cherry-pick \
    children clear-decorations color color-by-age color-lines color-moved color-moved-ws color-words column \
    combined-all-paths committer compact-summary contains contents context count cover cumulative date date-order \
    debug decorate decorate-refs decorate-refs-exclude deduplicate default default-prefix deleted dense diff-algorithm \
    diff-filter diff-merges directory dirstat dirstat-by-file dirty disk-usage do-walk dst-prefix email encoding \
    end-of-options eol error-unmatch exact-match exclude exclude-first-parent-only exclude-from exclude-hidden \
    exclude-per-directory exclude-standard exit-code expand-tabs extended-regexp files-with-matches \
    files-without-match find-copies find-copies-harder find-object find-renames first-parent fixed-strings follow \
    fork-point format full-diff full-history full-index full-name function-context git-common-dir git-dir git-path glob \
    graph grep grep-reflog group heading histogram ignore-all-space ignore-blank-lines ignore-case ignore-cr-at-eol \
    ignore-matching-lines ignore-missing ignore-rev ignore-revs-file ignore-space-at-eol ignore-space-change \
    ignore-submodules ignored in-commit-order include-diversity incremental indent-heuristic independent index \
    indexed-objects inter-hunk-context invert-grep invert-match irreversible-delete is-ancestor is-bare-repository \
    is-inside-git-dir is-inside-work-tree is-shallow-repository ita-invisible-in-index ita-visible-in-index killed \
    left-only left-right line-number line-porcelain line-prefix local-env-vars log-size long mailmap match max-age \
    max-count max-depth max-parents merge merge-base merges min-age min-parents minimal modified name-only name-status \
    no-index no-walk not notes null numbered numstat objects objects-edge octopus oneline only-matching or others \
    output-indicator-context output-indicator-new output-indicator-old parents patch patch-with-raw patch-with-stat \
    path-format patience perl-regexp pickaxe-all no-prefix pickaxe-regex porcelain pretty progress quiet raw recurse-submodules \
    recursive reflog refs regexp-ignore-case relative relative-date remerge-diff remotes remove-empty rename-empty \
    renames resolve-undo reverse revs-only right-only root rotate-to score-debug shared-index-path short shortstat \
    show-cdup show-email show-function show-linear-break show-name show-notes show-number show-object-format \
    show-prefix show-pulls show-ref-format show-stash show-stats show-superproject-working-tree show-toplevel \
    simplify-by-decoration simplify-merges since skip skip-to source sparse split-index sq sq-quote src-prefix stage \
    standard-notes stat stat-count stat-graph-width stat-name-width stat-width stdin submodule summary symbolic \
    symbolic-full-name t tags text threads timestamp topo-order topo-full-history unified unmerged unpacked until \
    untracked untracked-files use-mailmap verbose verify walk-reflogs with-tree word-diff word-diff-regex word-regexp \
    ws-error-highlight";

/// Whether a subcommand of `git` with these words after it only reads. What
/// the configuration of the repository runs is not judged here.
pub fn git_reads(sub: &str, args: &[Word]) -> Result<(), String> {
    let end = args.iter().position(|a| a.text == "--" && a.certain()).unwrap_or(args.len());
    let args = &args[..end];
    if let Some(w) = args.iter().find(|w| w.open) {
        return Err(format!("{} can become an option; write ./ or -- before it", w.text));
    }
    let long: std::collections::HashSet<&str> = GIT_LONG.split_whitespace().collect();
    for w in args {
        let Some(l) = w.text.strip_prefix('-').filter(|l| !l.is_empty()) else { continue };
        let Some(l) = l.strip_prefix('-') else {
            // Only `git grep` has a letter that runs a program, in any place.
            let letters = l.split(['e', 'f']).next().unwrap_or("");
            if sub == "grep" && letters.contains('O') {
                return Err("-O runs a program".into());
            }
            continue;
        };
        let name = l.split_once('=').map_or(l, |l| l.0);
        let off = name.strip_prefix("no-").is_some_and(|n| long.contains(n) || matches!(n, "ext-diff" | "textconv"));
        if !off && !long.contains(name) {
            return Err(format!("--{name} is not known to be harmless"));
        }
    }
    Ok(())
}

/// Whether the arguments of `git branch`, `remote`, `tag`, `stash`, `worktree`
/// or `config` only list or show. A name makes something, except as a pattern
/// after `--list`. Each flag is known to change nothing, so one that is not
/// listed here asks.
pub fn git_lists(sub: &str, args: &[Word]) -> bool {
    if args.iter().any(|a| a.open) {
        return false;
    }
    let (flags, names): (Vec<&str>, Vec<&str>) = args.iter().map(|a| a.text.as_str()).partition(|a| a.starts_with('-'));
    let known: &[&str] = match sub {
        "branch" => &["-a", "--all", "-r", "--remotes", "-v", "-vv", "--verbose", "-l", "--list", "--show-current"],
        "tag" => &["-l", "--list"],
        "remote" => &["-v", "--verbose"],
        "stash" => return names == ["list"] && flags.is_empty(),
        "worktree" => {
            let quiet = ["--porcelain", "-v", "--verbose", "-z"];
            return names == ["list"] && args[0].text == "list" && flags.iter().all(|f| quiet.contains(f));
        }
        "config" => {
            const KEYS: &[&str] = &[
                "--get",
                "--get-all",
                "--global",
                "--local",
                "--system",
                "--worktree",
                "--bool",
                "--int",
                "--path",
                "--show-origin",
                "--show-scope",
                "--includes",
                "-z",
                "--null",
            ];
            // Some values are credentials.
            let secret = ["header", "token", "password", "passwd", "secret", "credential"];
            let gets = flags.iter().any(|f| matches!(*f, "--get" | "--get-all"));
            return gets
                && flags.iter().all(|f| KEYS.contains(f))
                && (1..=2).contains(&names.len())
                && !secret.iter().any(|s| names[0].to_lowercase().contains(s));
        }
        _ => return false,
    };
    // Before git 2.x `branch -l` made a branch with a log, so it takes no name.
    let pattern = flags.contains(&"--list") || sub == "tag" && flags.contains(&"-l");
    flags.iter().all(|f| known.contains(f)) && (names.is_empty() || pattern)
}
