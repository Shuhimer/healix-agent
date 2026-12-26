//! The cmdlets of PowerShell that only read, with the parameters of each that
//! are known. Another cmdlet or parameter asks, also a shortened one.
use super::words::Word;

struct Cmdlet {
    /// Lower case, as all names here.
    name: &'static str,
    /// Parameters with a value.
    values: &'static str,
    switches: &'static str,
}

const fn c(name: &'static str, values: &'static str, switches: &'static str) -> Cmdlet {
    Cmdlet { name, values, switches }
}

const CMDLETS: &[Cmdlet] = &[
    c(
        "get-childitem",
        "path literalpath filter include exclude depth",
        "recurse force name file directory hidden readonly system",
    ),
    c("get-content", "path literalpath totalcount head first tail last encoding readcount delimiter", "raw force"),
    c(
        "select-string",
        "path literalpath pattern include exclude encoding context",
        "simplematch casesensitive quiet list notmatch allmatches raw noemphasis",
    ),
    c("get-item", "path literalpath include exclude", "force"),
    c("get-itemproperty", "path literalpath name include exclude", ""),
    c("get-filehash", "path literalpath algorithm", ""),
    c("get-acl", "path literalpath", ""),
    c("test-path", "path literalpath pathtype include exclude", "isvalid"),
    c("resolve-path", "path literalpath", "relative"),
    c("split-path", "path literalpath", "parent leaf leafbase extension qualifier noqualifier isabsolute"),
    c("join-path", "path childpath", ""),
    c("set-location", "path literalpath", ""),
    c("get-location", "", ""),
    c("get-process", "name id", "includeusername module"),
    c("get-service", "name displayname include exclude", "dependentservices requiredservices"),
    c("get-date", "date format uformat year month day hour minute second", "asutc"),
    c("get-host", "", ""),
    c("get-history", "id count", ""),
    c("get-uptime", "", "since"),
    c("get-timezone", "", ""),
    c("get-culture", "", ""),
    c("get-uiculture", "", ""),
    c("get-computerinfo", "property", ""),
    c("get-hotfix", "id description", ""),
    c("get-psdrive", "name psprovider", ""),
    c("get-volume", "driveletter", ""),
    c("get-disk", "number", ""),
    c("get-partition", "disknumber driveletter", ""),
    c("get-netadapter", "name", "physical"),
    c("get-netipaddress", "interfacealias interfaceindex addressfamily ipaddress", ""),
    c("get-netipconfiguration", "interfacealias interfaceindex", "all detailed"),
    c("get-netroute", "destinationprefix interfacealias interfaceindex addressfamily", ""),
    c("get-nettcpconnection", "localaddress localport remoteaddress remoteport state owningprocess", ""),
    c("get-netudpendpoint", "localaddress localport owningprocess", ""),
    c("get-eventlog", "logname newest entrytype source after before instanceid", "list"),
    c("get-winevent", "logname maxevents providername listlog", "oldest force"),
    c("get-scheduledtask", "taskname taskpath", ""),
    c(
        "where-object",
        "property value filterscript",
        "eq ne gt ge lt le like notlike match notmatch contains notcontains in notin ceq cne clike cmatch",
    ),
    c("select-object", "property excludeproperty expandproperty first last skip skiplast index", "unique"),
    c("sort-object", "property culture top bottom", "descending unique casesensitive"),
    c("group-object", "property", "noelement casesensitive"),
    c("measure-object", "property", "sum average maximum minimum line word character ignorewhitespace"),
    c("compare-object", "property syncwindow", "includeequal excludedifferent passthru casesensitive"),
    c("get-member", "name membertype", "static force"),
    c("get-unique", "", "asstring ontype"),
    c("format-table", "property groupby", "autosize wrap hidetableheaders"),
    c("format-list", "property groupby", ""),
    c("format-wide", "property column", "autosize"),
    c("out-string", "width", "stream"),
    c("out-null", "", ""),
    c("out-host", "", ""),
    c("out-default", "", ""),
    c("write-output", "inputobject", "noenumerate"),
    c("write-host", "object foregroundcolor backgroundcolor separator", "nonewline"),
    c("convertto-json", "depth", "compress asarray enumsasstrings"),
    c("convertfrom-json", "depth", "ashashtable"),
    c("convertto-csv", "delimiter", "notypeinformation"),
    c("convertfrom-csv", "delimiter header", ""),
    c("start-sleep", "seconds milliseconds", ""),
];

/// These ask other hosts.
const NETWORK: &[Cmdlet] = &[
    c("test-netconnection", "computername port commontcpport informationlevel hops", "traceroute diagnoserouting"),
    c("test-connection", "computername targetname count tcpport timeoutseconds delay", "quiet ipv4 ipv6 traceroute"),
    c("resolve-dnsname", "name type server", "dnsonly nohostsfile quicktimeout"),
];

const ALIASES: &[(&str, &str)] = &[
    ("gci", "get-childitem"),
    ("dir", "get-childitem"),
    ("gc", "get-content"),
    ("type", "get-content"),
    ("sls", "select-string"),
    ("gi", "get-item"),
    ("rvpa", "resolve-path"),
    ("cd", "set-location"),
    ("chdir", "set-location"),
    ("sl", "set-location"),
    ("pwd", "get-location"),
    ("gl", "get-location"),
    ("gps", "get-process"),
    ("where", "where-object"),
    ("select", "select-object"),
    ("group", "group-object"),
    ("measure", "measure-object"),
    ("gm", "get-member"),
    ("gu", "get-unique"),
    ("ft", "format-table"),
    ("fl", "format-list"),
    ("fw", "format-wide"),
    ("oh", "out-host"),
    ("echo", "write-output"),
    ("h", "get-history"),
    ("history", "get-history"),
];
/// Elsewhere these are programs.
const ON_WINDOWS: &[(&str, &str)] = &[
    ("ls", "get-childitem"),
    ("cat", "get-content"),
    ("ps", "get-process"),
    ("sort", "sort-object"),
    ("diff", "compare-object"),
    ("compare", "compare-object"),
    ("sleep", "start-sleep"),
    ("write", "write-output"),
    ("gsv", "get-service"),
    // These do more than the programs with these names.
    ("sc", "set-content"),
    ("curl", "invoke-webrequest"),
    ("wget", "invoke-webrequest"),
    ("fc", "format-custom"),
    ("tee", "tee-object"),
    ("start", "start-process"),
];

/// The cmdlet that a word stands for.
pub fn cmdlet(word: &str, windows: bool) -> String {
    let w = word.to_lowercase();
    let more = if windows { ON_WINDOWS } else { &[] };
    ALIASES.iter().chain(more).find(|a| a.0 == w).map_or(w, |a| a.1.into())
}

/// Whether a word stands for a cmdlet that is not known here, and so not for
/// the program of that name.
pub fn stands_for_other(word: &str, windows: bool) -> bool {
    let name = cmdlet(word, windows);
    name != word.to_lowercase() && known(&name).is_none()
}

fn known(name: &str) -> Option<(&'static Cmdlet, bool)> {
    let find = |l: &'static [Cmdlet]| l.iter().find(|c| c.name == name);
    find(CMDLETS).map(|c| (c, false)).or_else(|| find(NETWORK).map(|c| (c, true)))
}

/// Whether a value leads to something that is no file, such as `Env:x`, the
/// registry or `FileSystem::x`.
fn other_drive(value: &str) -> bool {
    value.split(',').any(|v| {
        let before = v.split(['/', '\\']).next().unwrap_or("");
        v.contains("::") || before.split_once(':').is_some_and(|(d, _)| d.chars().count() > 1)
    })
}

/// `None` for what is no cmdlet that is known here. Otherwise whether it asks
/// other hosts, or what is not known to be harmless.
pub fn reads(word: &str, args: &[Word], windows: bool) -> Option<Result<bool, String>> {
    let (cmdlet, network) = known(&cmdlet(word, windows))?;
    let list = |l: &str, n: &str| l.split_whitespace().any(|x| x == n);
    // Cmdlets that are given files.
    let files = list(cmdlet.values, "path") || list(cmdlet.values, "literalpath");
    let mut it = args.iter();
    while let Some(w) = it.next() {
        let mut value = Some(w.text.as_str());
        if let Some(p) = w.text.strip_prefix('-').filter(|p| p.starts_with(|c: char| !c.is_ascii_digit())) {
            let p = p.to_lowercase();
            let (name, attached) = p.split_once(':').map_or((p.as_str(), None), |(n, v)| (n, Some(v)));
            let unknown = || Some(Err(format!("-{name} is not known to be harmless")));
            if attached == Some("") {
                return unknown();
            }
            if list(cmdlet.values, name) || matches!(name, "erroraction" | "ea" | "warningaction" | "wa") {
                value = match attached {
                    Some(_) => w.text.split_once(':').map(|v| v.1),
                    None => it.next().map(|v| v.text.as_str()),
                };
                if value.is_none_or(|v| v.starts_with('-') && !v[1..].starts_with(|c: char| c.is_ascii_digit())) {
                    return unknown();
                }
            } else if list(cmdlet.switches, name) && attached.is_none() {
                continue;
            } else {
                return unknown();
            }
        }
        if files && value.is_some_and(other_drive) {
            return Some(Err(format!("{} is no file", w.text)));
        }
    }
    Some(Ok(network))
}

/// Whether a cmdlet that shows files is given one by name.
fn has_files(name: &str, args: &[Word]) -> bool {
    let mut operands = 0;
    let mut it = args.iter();
    let values = known(name).map_or("", |c| c.0.values);
    while let Some(w) = it.next() {
        match w.text.strip_prefix('-') {
            Some(p) => {
                let p = p.to_lowercase();
                let name = p.split(':').next().unwrap_or("");
                if matches!(name, "path" | "literalpath") {
                    return true;
                }
                // Then what stands without a name is the file.
                operands += usize::from(name == "pattern");
                if !p.contains(':') && values.split_whitespace().any(|v| v == name) {
                    it.next();
                }
            }
            None => operands += 1,
        }
    }
    operands > usize::from(name == "select-string")
}

/// Whether a cmdlet that is known shows nothing of what is in its files.
pub fn names_only(name: &str) -> bool {
    known(name).is_some() && !matches!(name, "get-content" | "select-string" | "get-itemproperty" | "get-filehash")
}

const LISTS: &[&str] = &["get-childitem", "get-item"];

fn name_of(c: &[Word]) -> String {
    c.first().map_or(String::new(), |w| cmdlet(&w.text, cfg!(windows)))
}

/// Whether files are shown that another cmdlet has found.
pub fn reads_found(commands: &[Vec<Word>]) -> bool {
    let lists = commands.iter().any(|c| LISTS.contains(&name_of(c).as_str()));
    lists
        && commands.iter().any(|c| {
            let name = name_of(c);
            matches!(name.as_str(), "get-content" | "select-string") && !has_files(&name, &c[1..])
        })
}

/// Whether files are shown whose names come from something else.
pub fn reads_unknown(commands: &[Vec<Word>]) -> bool {
    let passes = |c: &Vec<Word>| {
        LISTS.contains(&name_of(c).as_str())
            || matches!(name_of(c).as_str(), "where-object" | "sort-object" | "select-object" | "set-location")
    };
    commands.iter().enumerate().any(|(i, c)| {
        name_of(c) == "get-content" && !has_files("get-content", &c[1..]) && !commands[..i].iter().all(passes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn go(line: &str, windows: bool) -> Option<bool> {
        let c = super::super::words::read_powershell(line).ok()?.remove(0);
        reads(&c[0].text, &c[1..], windows)?.ok()
    }

    #[test]
    fn only_known_cmdlets_with_known_parameters_are_harmless() {
        for s in [
            "Get-ChildItem -Path src -Recurse -Filter *.rs",
            "gci src -Depth 2",
            "Get-Content C:\\x\\y.log -Tail 20",
            "Get-Content -LiteralPath:x",
            "Get-Process -Name a,b -ErrorAction SilentlyContinue",
            "Get-Date -Format o",
            "Select-Object Name,Id -First 5",
            "Get-WinEvent -LogName System -MaxEvents 5",
        ] {
            assert_eq!(go(s, false), Some(false), "{s}");
            assert_eq!(go(s, true), Some(false), "{s}");
        }
        assert_eq!(go("Test-NetConnection host -Port 80", true), Some(true));
        for s in [
            "Get-Anything",
            "Get-Credential",
            "Get-WindowsUpdate -Install",
            "Get-Process -ComputerName x",
            "Get-Service -Comp x",
            "Get-Content -Stream x y",
            "Get-Content -Path",
            "Get-Content -Path -Raw",
            "Get-Content -Path: x",
            "Get-Content Env:TOKEN",
            "Get-ChildItem Env:",
            "Get-ItemProperty HKLM:\\Software",
            "Get-Content Microsoft.PowerShell.Core\\FileSystem::x",
            "Get-Content x,Env:y",
            "Get-Content FileSystem::x",
            "Invoke-WebRequest http://x",
            "ForEach-Object Kill",
        ] {
            assert_eq!(go(s, false), None, "{s}");
            assert_eq!(go(s, true), None, "{s}");
        }
        // On one system a cmdlet, on others a program.
        assert_eq!(go("ls -Recurse", true), Some(false));
        assert_eq!(go("ls -Recurse", false), None);
        assert_eq!(go("ls -la", true), None);
        assert_eq!(go("curl http://x", true), None);
        for s in ["curl", "sc", "SC", "tee"] {
            assert!(stands_for_other(s, true) && !stands_for_other(s, false), "{s}");
        }
        for s in ["ls", "sc.exe", "git", "gci"] {
            assert!(!stands_for_other(s, true), "{s}");
        }
        assert_eq!(go("write bob", false), None);
    }

    #[test]
    fn files_that_were_found_are_known_as_such() {
        let c = |s: &str| super::super::words::read_powershell(s).unwrap();
        for s in ["gci -Recurse | Get-Content", "Get-ChildItem x | sort-object Name | Select-String key"] {
            assert!(reads_found(&c(s)) && !reads_unknown(&c(s)), "{s}");
        }
        for s in ["Get-Content x | Select-String key", "Get-ChildItem | Get-Content -Path x", "gci; gc x"] {
            assert!(!reads_found(&c(s)) && !reads_unknown(&c(s)), "{s}");
        }
        for s in ["'x' | Get-Content", "Get-Content list | Get-Content", "Write-Output x | gc -Raw"] {
            assert!(reads_unknown(&c(s)), "{s}");
        }
    }
}
