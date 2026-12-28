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
            if w.text.starts_with('-') && !w.certain() {
                return Err(format!("{} is not known before it runs", w.text));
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
                // Of a pattern only the first name would be the value.
                match v.certain() {
                    false => Err(format!("{} is not known before it runs", v.text)),
                    true => Ok(v.text.clone()),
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
        // Not the mode or the context of SELinux, which are more than a place.
        "mkdir" => o("pv", "", "parents verbose"),
        // Not a time of its own (`-t`, `-d`, `-r`): `make` and others go by it.
        "touch" => o("c", "", "no-create"),
        // Neither whole directories nor, for `cp`, what makes room for itself.
        "rm" => o("fv", "", "force verbose"),
        "cp" => o("v", "", "verbose"),
        "sort" => o(
            "bdfghiMnRrVcCmsuz",
            "kSt",
            "ignore-leading-blanks dictionary-order ignore-case general-numeric-sort human-numeric-sort \
             ignore-nonprinting month-sort numeric-sort random-sort reverse version-sort sort= check merge stable \
             unique zero-terminated key= field-separator= buffer-size= parallel= batch-size= random-source= \
             debug help version",
        ),
        "uniq" => o(
            "cdDiuz",
            "fsw",
            "count repeated all-repeated group ignore-case unique zero-terminated skip-fields= skip-chars= \
             check-chars= help version",
        ),
        "file" => o(
            "bikLhNnprs0EvI",
            "FmeP",
            "brief mime mime-type mime-encoding dereference no-dereference raw keep-going no-pad no-buffer \
             preserve-date special-files print0 extension apple separator= magic-file= \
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
            "acFHhiIlLnNopPqsSuUvVwx.0",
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
             pretty quiet regex-size-limit= regexp= replace= smart-case sort= sortr= sort-files stats \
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
        "lsof" => Options { maybe: "iTFsrgfLS", ..o("abClnNOPRtUVwXhvo?", "cdpu", "") },
        "lspci" => o("tvnkbxmPD", "sdip", "version"),
        "top" => Options { maybe: "w", ..o("bcHiSs1", "dnpuUoeE", "") },
        // Any other option of it only reads as well. This is for telling
        // options from names.
        "grep" | "egrep" | "fgrep" => o(
            "0123456789EFGPivwxyzcLloqsbHhnTZaIrRU",
            "efmABCdD",
            "extended-regexp fixed-strings basic-regexp perl-regexp regexp= file= ignore-case no-ignore-case \
             invert-match word-regexp line-regexp count color colour files-without-match files-with-matches \
             max-count= only-matching quiet silent no-messages byte-offset with-filename no-filename label= \
             line-number initial-tab null after-context= before-context= context= text binary-files= devices= \
             directories= exclude= exclude-from= exclude-dir= include= recursive dereference-recursive \
             line-buffered null-data",
        ),
        "comm" => o("123iz", "", "check-order nocheck-order output-delimiter= total zero-terminated help version"),
        "paste" => o("sz", "d", "delimiters= serial zero-terminated help version"),
        "shasum" => o("bctUqsw", "a", "algorithm= binary check text UNIVERSAL quiet status ignore-missing warn strict"),
        // Not `-f` of `dig` and `-F` of `mtr`, which read what to ask from a file.
        "ping" | "ping6" => o("46aAbBdDhLnOqrRUvV", "cgGIilmMpQsStTwW", ""),
        "dig" => o("46hmruv", "bcpqtx", ""),
        "host" => o("aCdilrsTvVwU46", "cNRtWm", ""),
        "traceroute" => o("46dFIinrTUA", "fgmNqstwzp", ""),
        "tracert" => o("46dRn", "hwSj", ""),
        "tracepath" => o("nb46V", "lmp", ""),
        "mtr" => o(
            "46rwnbzTuCjl",
            "csiofm",
            "report report-wide report-cycles= no-dns show-ips aslookup json csv raw tcp udp interval= max-ttl= first-ttl= \
             psize= port= address= version help",
        ),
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
        // `-f` of `ps` takes a value and that of `logs` none.
        "docker" | "podman" => Options {
            maybe: "f",
            ..o(
                "aqlst",
                "n",
                "all quiet latest size no-trunc filter= format= last= tail= since= until= timestamps details type= \
                 follow digests no-stream",
            )
        },
        // `-f` is a file with objects for all but `logs`.
        "kubectl" => o(
            "ARwp",
            "nlocL",
            "namespace= context= cluster= selector= output= container= all-namespaces all-containers \
             field-selector= watch watch-only show-labels show-kind show-managed-fields sort-by= \
             no-headers label-columns= ignore-not-found recursive chunk-size= previous follow tail= since= \
             since-time= timestamps prefix max-log-requests= limit-bytes= show-events containers \
             api-group= api-version= namespaced verbs= categories= cached client short revision= \
             request-timeout= timeout= output-watch-events subresource= help",
        ),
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
    let mut it = args.iter().peekable();
    // First the places.
    while let Some(w) = it.next_if(|w| !w.text.starts_with(['-', '(', '!', ','])) {
        if w.open {
            return Err(format!("{} can become an action", w.text));
        }
    }
    while let Some(w) = it.next() {
        if !w.certain() {
            return Err(format!("{} is not known before it runs", w.text));
        }
        if list(ONE, &w.text) || w.text.starts_with("-newer") && w.text.len() == 8 {
            if let Some(v) = it.next().filter(|v| !v.certain()) {
                return Err(format!("{} is not known before it runs", v.text));
            }
        } else if w.text.starts_with('-') && !list(NONE, &w.text) {
            return Err(match ACTS.contains(&w.text.as_str()) {
                true => format!("{} acts on files", w.text),
                false => format!("{} is not known to be harmless", w.text),
            });
        }
    }
    Ok(())
}

/// The options of `kubectl` before the subcommand. Others, such as `-f`, would
/// take the word after them, which looks like the subcommand here.
pub fn kubectl_command(args: &[Word]) -> Option<usize> {
    const BEFORE: Options = o("", "n", "namespace= context= cluster=");
    BEFORE.read(args, true).ok()?.operands.first().copied()
}

/// `ps` can show the environment of other programs. Its options come in two
/// ways, and if one way fails it reads the whole line in the other.
pub fn ps_reads(args: &[Word]) -> Result<(), String> {
    const FLAGS: &str = "aAcdefFHjlLmMNPTwyZ";
    // Of one system only; on others they make the first way fail.
    const ODD: &str = "xrhvSX";
    const VALUES: &str = "CgGoOpqstuUkn";
    const BSD_FLAGS: &str = "aAcfghHjlLmnrSTuvwxXZ";
    const BSD_VALUES: &str = "oOpUtkq";
    const LONG: &str = "no-headers no-heading headers forest cumulative deselect version help";
    const LONG_VALUES: &str =
        "sort format pid ppid quick-pid cols columns width rows lines user User group Group tty sid";
    let list = |l: &str, t: &str| l.split_whitespace().any(|x| x == t);
    let shows = || "shows the environment of programs".to_string();
    if let Some(w) = args.iter().find(|w| !w.certain() && !w.number()) {
        return Err(format!("{} is not known before it runs", w.text));
    }
    let text: Vec<&str> = args.iter().map(|w| w.text.as_str()).collect();
    // Whether the line is certainly right as it is read first.
    let mut sure = true;
    // Words that are letters in the other way, and whether these can move
    // where the values are.
    let (mut letter_e, mut moves, mut threads) = (false, false, 0);
    let mut at = 0;
    while at < text.len() {
        let t = text[at];
        at += 1;
        if t.contains("env") {
            return Err(shows());
        }
        if let Some(l) = t.strip_prefix("--") {
            let (name, value) = l.split_once('=').map_or((l, None), |(n, v)| (n, Some(v)));
            if list(LONG_VALUES, name) {
                let value = value.or_else(|| {
                    at += 1;
                    text.get(at - 1).copied()
                });
                sure &= value.is_some()
                    && matches!(name, "sort" | "format" | "pid" | "ppid" | "cols" | "columns" | "width");
                if value.is_some_and(|v| v.contains("env")) {
                    return Err(shows());
                }
            } else if !list(LONG, name) {
                return Err(format!("--{name} is not known to be harmless"));
            }
            continue;
        }
        let (letters, flags, values) = match t.strip_prefix('-') {
            Some(l) => (l, FLAGS, VALUES),
            None if t == "$$" || t.chars().all(|c| c.is_ascii_digit() || c == ',') => continue,
            None => (t, BSD_FLAGS, BSD_VALUES),
        };
        for (i, c) in letters.char_indices() {
            if values.contains(c) {
                // The rest of the word is the value, or else the next word.
                let mut value = &letters[i + 1..];
                if value.is_empty() {
                    value = text.get(at).copied().unwrap_or("");
                    sure &= !value.is_empty();
                    at += 1;
                }
                if !BSD_VALUES.contains(c) {
                    let at = value.find(|c| BSD_VALUES.contains(c));
                    letter_e |= value[..at.unwrap_or(value.len())].contains(['e', 'E']);
                    moves |= at.is_some_and(|at| at + 1 == value.len());
                }
                if value.contains("env") {
                    return Err(shows());
                }
                let number = value == "$$" || value.chars().all(|c| c.is_ascii_digit() || c == ',');
                sure &= matches!(c, 'C' | 'o' | 'O' | 'k' | 'n') || number || c == 'u' && value == "root";
                break;
            }
            if !flags.contains(c) && !(t.starts_with('-') && ODD.contains(c)) {
                return Err(if matches!(c, 'e' | 'E') { shows() } else { format!("-{c} is not known to be harmless") });
            }
            sure &= flags.contains(c);
            letter_e |= c == 'e';
            threads += usize::from("HLmT".contains(c));
        }
    }
    // A name that nobody has makes the first reading fail, and so do two ways
    // to show threads.
    if (!sure || threads > 1) && (letter_e || moves && text.iter().any(|t| t.contains('e'))) {
        return Err(shows());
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
            w.number() || w.certain() && !t.is_empty() && t.chars().all(|c| c.is_ascii_digit())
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
        } else if !w.certain() && !w.number() || t.contains('[') && t.contains(['$', '`']) {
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

/// Whether an option of a program that otherwise only reads lets it take names
/// or commands from a file, or shows what nobody should see.
pub fn plain_reads(name: &str, args: &[Word]) -> Result<(), String> {
    let names = "takes names from a file".to_string();
    for w in args {
        let t = w.text.to_lowercase();
        // Also shortened, such as `--files0`.
        let list = t.split('=').next().is_some_and(|n| n.len() > 2 && "--files0-from".starts_with(n));
        let first = w.glob && t.starts_with(['*', '?', '[']);
        match name {
            "wc" | "du" if list => return Err(names),
            "strings" if t.starts_with('@') || first => return Err(names),
            "getent" if !w.certain() || t.contains("shadow") => return Err("reads secrets".into()),
            "findstr" if t.starts_with(['/', '-']) && t.contains(['f', 'g']) && t.contains(':') => return Err(names),
            "tasklist" | "systeminfo" if t.starts_with(['/', '-']) && t[1..].starts_with(['s', 'u', 'p']) => {
                return Err("opens a network connection".into());
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether `printf` stores something in a variable, whose name some shells
/// compute.
pub fn stores(format: &str) -> bool {
    let mut it = format.chars().peekable();
    while let Some(c) = it.next() {
        if c == '%' {
            while it.next_if(|c| c.is_ascii_digit() || "-+ #'0.*$hlLqjzt".contains(*c)).is_some() {}
            if it.next() == Some('n') {
                return true;
            }
        }
    }
    false
}

/// Whether `printf` takes a word for a number. Some shells compute it, and
/// with `PATH=5` that assigns.
pub fn counts(format: &str) -> bool {
    let mut it = format.chars().peekable();
    while let Some(c) = it.next() {
        if c != '%' {
            continue;
        }
        while let Some(c) = it.next_if(|c| c.is_ascii_digit() || "-+ #'0.*$hlLqjzt".contains(*c)) {
            // `%q` stands by itself, and `*` takes a number.
            if c == '*' {
                return true;
            }
        }
        if !matches!(it.next(), None | Some('%' | 's' | 'b' | 'c')) {
            return true;
        }
    }
    false
}

/// A number and nothing to compute.
pub fn is_number(text: &str) -> bool {
    let t = text.strip_prefix(['-', '+']).unwrap_or(text);
    !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// Whether an option comes after another word. Not every system takes it for
/// one there: for some it is a file, and the word before it a script.
pub fn mixed(args: &[Word], given: &Given) -> bool {
    given.operands.first().is_some_and(|i| args[*i..].iter().any(|w| w.text.len() > 1 && w.text.starts_with('-')))
}

/// Whether `systemctl show` is asked only for what is no secret. It also knows
/// the environment and the command lines of services.
pub fn shows_state(given: &Given) -> bool {
    const KNOWN: &str = "Id Names Description LoadState ActiveState SubState UnitFileState UnitFilePreset Result \
        FragmentPath MainPID ControlPID ExecMainPID ExecMainStatus ExecMainCode ExecMainStartTimestamp \
        ExecMainExitTimestamp ActiveEnterTimestamp ActiveExitTimestamp InactiveEnterTimestamp StateChangeTimestamp \
        NRestarts Restart RestartUSec Type User Group MemoryCurrent MemoryPeak MemoryMax CPUUsageNSec TasksCurrent \
        TasksMax LimitNOFILE Requires Wants After Before WantedBy PartOf ControlGroup Slice";
    let mut names = given.options.iter().filter(|o| matches!(&*o.0, "p" | "property")).peekable();
    names.peek().is_some() && names.all(|o| o.1.split(',').all(|n| KNOWN.split_whitespace().any(|k| k == n)))
}

/// `jq` without modules and other files with programs.
pub fn jq_reads(args: &[Word]) -> Result<(), String> {
    const JQ: Options = o(
        "cCMrjaSsnReh",
        "",
        "compact-output color-output monochrome-output raw-output raw-output0 join-output ascii-output sort-keys slurp \
         null-input raw-input exit-status tab unbuffered stream seq help version",
    );
    let mut rest = vec![];
    let mut it = args.iter();
    while let Some(w) = it.next() {
        if matches!(w.text.as_str(), "--arg" | "--argjson") && w.certain() {
            // Two words, whatever they are.
            if it.by_ref().take(2).filter(|w| w.certain()).count() < 2 {
                return Err(format!("{} is not known before it runs", w.text));
            }
            continue;
        }
        rest.push(w.clone());
    }
    let given = JQ.read(&rest, false)?;
    let filter = given.operands.first().map(|i| &rest[*i]);
    if let Some(f) = filter.filter(|f| f.many || f.text.contains("import") || f.text.contains("include")) {
        return Err(format!("{} is not known before it runs", f.text));
    }
    Ok(())
}

/// Whether a diagnostic program only asks the hosts that are named.
pub fn diagnoses(name: &str, args: &[Word]) -> Result<(), String> {
    if let Some(w) = args.iter().find(|w| !w.certain()) {
        return Err(format!("{} is not known before it runs", w.text));
    }
    if name == "nslookup" {
        // Without a name it takes commands from its input.
        let (options, names): (Vec<_>, Vec<_>) = args.iter().map(|a| a.text.as_str()).partition(|a| a.starts_with('-'));
        const KNOWN: &str = "type querytype query q port timeout retry class debug nodebug";
        let known = |o: &&str| KNOWN.split_whitespace().any(|k| o[1..].split('=').next() == Some(k));
        return match options.iter().find(|o| !known(o)) {
            Some(o) if *o != "-" => Err(format!("{o} is not known to be harmless")),
            None if !names.is_empty() => Ok(()),
            _ => Err("reads commands".into()),
        };
    }
    options(name).unwrap_or_default().read(args, false).map(drop)
}

/// Whether `curl` only asks one web server for something, and shows it. Where
/// a redirection leads nobody knows, so `-L` is not among the options.
pub fn curl_reads(args: &[Word]) -> Result<(), String> {
    const CURL: Options = o(
        "sSfIivk46",
        "mwo",
        "silent show-error fail head include insecure compressed verbose max-time= connect-timeout= \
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
    if crate::tools::forbidden_name(&name) || name.parse().is_ok_and(crate::tools::forbidden_address) {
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

/// The letters of a subcommand without and with a value. A value ends the word.
fn git_letters(sub: &str) -> (&'static str, &'static str) {
    match sub {
        "grep" => ("hHiIvwEGFPnlLzcpWqaor0123456789", "efmABC"),
        "status" => ("sbvzu", "uM"),
        "shortlog" => ("nsecEFPi", "w"),
        "blame" => ("bcflntsewph0123456789", "LSMC"),
        "ls-files" => ("cdmosiuktvfrz", "xX"),
        "describe" | "rev-parse" => ("q", ""),
        "merge-base" => ("a", ""),
        "ls-tree" => ("drtlz", ""),
        "show-ref" => ("dqs", ""),
        "for-each-ref" => ("", ""),
        "cat-file" => ("ptes", ""),
        _ => ("puszRabwniEFPgcmqtrW0123456789", "UBMCDlSGOILX"),
    }
}

/// Options of the subcommands that show references and objects.
fn git_more(sub: &str) -> Option<&'static str> {
    Some(match sub {
        "ls-tree" => "name-only name-status object-only long full-name full-tree abbrev format",
        "show-ref" => "head heads branches tags verify exists dereference hash abbrev quiet",
        "for-each-ref" => {
            "count sort format points-at merged no-merged contains no-contains ignore-case omit-empty exclude \
             include-root-refs"
        }
        // `--textconv` and `--filters` run programs.
        "cat-file" => "batch batch-check batch-all-objects buffer unordered follow-symlinks allow-unknown-type",
        _ => return None,
    })
}

/// Whether a format makes `git` run the program that checks signatures.
fn signs(t: &str) -> bool {
    t.contains("%G") || t.contains("signature")
}

/// Whether a subcommand of `git` with these words after it only reads. What
/// the configuration of the repository runs is not judged here.
pub fn git_reads(sub: &str, args: &[Word]) -> Result<(), String> {
    if let Some(w) = args.iter().find(|w| w.open) {
        return Err(format!("{} can become an option; write ./ or -- before it", w.text));
    }
    static LONG: LazyLock<std::collections::HashSet<&str>> = LazyLock::new(|| GIT_LONG.split_whitespace().collect());
    let more = git_more(sub);
    let long = |n: &str| more.map_or_else(|| LONG.contains(n), |m| m.split_whitespace().any(|x| x == n));
    let (flags, values) = git_letters(sub);
    // A pattern names files. After an option its first name could be a value.
    const ALONE: &[&str] =
        &["--", "--stat", "--cached", "--staged", "--name-only", "--name-status", "--oneline", "-p", "-w"];
    for (i, w) in args.iter().enumerate().filter(|(_, w)| w.glob) {
        let before = i.checked_sub(1).map_or("", |i| args[i].text.as_str());
        if w.text.starts_with('-') || before.starts_with('-') && !ALONE.contains(&before) {
            return Err(format!("{} is not known before it runs", w.text));
        }
    }
    // Every word that looks like an option counts as one, also behind `--`,
    // which could be the value of the option before it.
    for w in args {
        let Some(l) = w.text.strip_prefix('-').filter(|l| !l.is_empty() && *l != "-") else { continue };
        let Some(l) = l.strip_prefix('-') else {
            for c in l.chars() {
                if values.contains(c) {
                    break;
                }
                if !flags.contains(c) {
                    return Err(format!("-{c} is not known to be harmless"));
                }
            }
            continue;
        };
        let name = l.split_once('=').map_or(l, |l| l.0);
        let off = name.strip_prefix("no-").is_some_and(|n| long(n) || matches!(n, "ext-diff" | "textconv"));
        if !off && !long(name) {
            return Err(format!("--{name} is not known to be harmless"));
        }
        if signs(l) {
            return Err(format!("--{l} is not known to be harmless"));
        }
    }
    Ok(())
}

/// Whether the arguments of `git branch`, `remote`, `tag`, `stash`, `worktree`
/// or `config` only list or show. A name makes something, except as a pattern
/// after `--list`. Each flag is known to change nothing, so one that is not
/// listed here asks.
pub fn git_lists(sub: &str, args: &[Word]) -> bool {
    if args.iter().any(|a| !a.certain()) {
        return false;
    }
    let (flags, names): (Vec<&str>, Vec<&str>) = args.iter().map(|a| a.text.as_str()).partition(|a| a.starts_with('-'));
    if args.iter().any(|a| signs(&a.text)) {
        return false;
    }
    // With one of these it lists, and names are patterns.
    const FINDS: &[&str] = &["--contains", "--no-contains", "--merged", "--no-merged", "--points-at"];
    let finds = |f: &str| FINDS.contains(&f.split_once('=').map_or(f, |f| f.0));
    let shapes = |f: &str| f.starts_with("--sort=") || f.starts_with("--format=") || f == "--ignore-case";
    let known: &[&str] = match sub {
        "branch" => &["--all", "--remotes", "--verbose", "--list", "--show-current"],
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
    let letters = |f: &str| {
        sub == "branch" && !f.starts_with("--") && f.len() > 1 && f[1..].chars().all(|c| "arvl".contains(c))
            || sub == "tag" && f.strip_prefix("-n").is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
    };
    let lists = matches!(sub, "branch" | "tag");
    let pattern =
        flags.contains(&"--list") || sub == "tag" && flags.contains(&"-l") || lists && flags.iter().any(|f| finds(f));
    flags.iter().all(|f| known.contains(f) || letters(f) || lists && (finds(f) || shapes(f)))
        && (names.is_empty() || pattern)
}
