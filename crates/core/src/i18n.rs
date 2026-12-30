//! Localized user-facing text. Strings live in `locales/*.toml`; code refers
//! to them by key. A missing key falls back to English, then to the key.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    En,
    Ko,
}

type Table = HashMap<String, String>;
static EN: LazyLock<Table> = LazyLock::new(|| load(include_str!("../locales/en.toml")));
static KO: LazyLock<Table> = LazyLock::new(|| load(include_str!("../locales/ko.toml")));

fn load(src: &str) -> Table {
    toml::from_str(src).expect("embedded locale file is valid (covered by tests)")
}

impl Lang {
    pub fn provider_retry(self, p: &serde_json::Value) -> String {
        let number = |k: &str| p[k].as_u64().map_or_else(|| "?".into(), |n| n.to_string());
        self.tf(
            "progress.retry",
            &[("attempt", &number("attempt")), ("max", &number("max")), ("ms", &number("delay_ms"))],
        )
    }

    pub fn activity(self, name: &str) -> String {
        let key = format!("chat.doing.{name}");
        let label = self.t(&key);
        if label == key { name.into() } else { label }
    }

    /// Local observations, independent of the lifetime session cost.
    pub fn attempt_counts(self, s: &serde_json::Value) -> String {
        let mut labels = Vec::new();
        if let Some(n) = s["tools_running"].as_u64().filter(|n| *n > 0) {
            labels.push(self.tf("progress.tools", &[("n", &n.to_string())]));
        }
        if let Some(n) = s["changed_files"].as_u64().filter(|n| *n > 0) {
            let count = if n >= 1000 { "1000+".into() } else { n.to_string() };
            labels.push(self.tf("progress.files", &[("n", &count)]));
        }
        labels.join(" · ")
    }

    /// Summarize confirmed permissions and preview options without inferring
    /// that the current foreground task owns an older daemon's consent.
    pub fn auto_scope(self, options: &serde_json::Value) -> String {
        let mut labels = vec![self.t("auto.files")];
        if options["cargo"] == true {
            labels.push("cargo check / build / test / clippy".into());
        }
        if options["node"] == true {
            labels.push("npm test / npm run build".into());
        }
        if let Some(bound) = options["bound"].as_bool() {
            labels.push(self.t(if bound { "browser.autoBound" } else { "browser.autoWaiting" }));
        }
        labels.push(match options["remaining_secs"].as_u64().filter(|_| options["minutes"] != 0) {
            Some(s) => self.tf("auto.remaining", &[("s", &s.to_string())]),
            None if options["minutes"] == 30 || options["minutes"] == 60 => {
                self.tf("auto.minutes", &[("n", &options["minutes"].to_string())])
            }
            _ if options["bound"] == true => self.t("browser.autoTask"),
            _ => self.t("auto.next"),
        });
        labels.push(self.t(if options["reject"] == true { "auto.reject" } else { "auto.ask" }));
        labels.join(" · ")
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Ko => "ko",
        }
    }

    pub fn parse(s: &str) -> Option<Lang> {
        let s = s.to_ascii_lowercase();
        if s.starts_with("ko") {
            Some(Lang::Ko)
        } else if s.starts_with("en") {
            Some(Lang::En)
        } else {
            None
        }
    }

    /// Korean if any Hangul is present: mixed input from a Korean speaker is
    /// usually mostly ASCII identifiers.
    pub fn detect(text: &str) -> Lang {
        let hangul = |c: char| matches!(c, '\u{ac00}'..='\u{d7a3}' | '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}');
        if text.chars().any(hangul) { Lang::Ko } else { Lang::En }
    }

    /// Resolve a configured value. `auto` uses the OS locale, then `fallback`.
    pub fn resolve(setting: &str, fallback: &str) -> Lang {
        if setting != "auto" {
            return Lang::parse(setting).or_else(|| Lang::parse(fallback)).unwrap_or_default();
        }
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|v| std::env::var(v).ok())
            .find(|v| !v.is_empty())
            .and_then(|v| Lang::parse(&v))
            .or_else(|| Lang::parse(fallback))
            .unwrap_or_default()
    }

    /// A stable stop code, also when the daemon speaks a different language.
    pub fn task_limit(self, kind: &str) -> Option<String> {
        Some(self.t(match kind {
            "steps" => "task.limit.steps",
            "tokens" => "task.limit.tokens",
            "time" => "task.limit.time",
            "loop" => "task.limit.loop",
            "timeout" => "task.limit.timeout",
            _ => return None,
        }))
    }

    /// What work that has ended leaves open: steps, and requests that nobody
    /// has decided. Nothing if there is none, or if an older daemon says nothing.
    pub fn left_over(self, task: &serde_json::Value) -> Option<String> {
        let part = |field: &str, key: &str| {
            let n = task[field].as_i64().filter(|n| *n > 0)?;
            Some(self.tf(key, &[("n", &n.to_string())]))
        };
        let parts = [part("unfinished_steps", "task.left.steps"), part("open_approvals", "task.left.approvals")];
        let what = parts.into_iter().flatten().collect::<Vec<_>>();
        (!what.is_empty()).then(|| self.tf("task.left", &[("what", &what.join(", "))]))
    }

    pub fn t(self, key: &str) -> String {
        let table = match self {
            Lang::En => &EN,
            Lang::Ko => &KO,
        };
        table.get(key).or_else(|| EN.get(key)).cloned().unwrap_or_else(|| key.to_string())
    }

    /// A state, activity or kind of the protocol, for people. English shows
    /// the word of the protocol, as does a word that has no text.
    pub fn word(self, group: &str, word: &str) -> String {
        if self == Lang::En {
            return word.into();
        }
        let key = format!("{group}.{word}");
        Some(self.t(&key)).filter(|t| *t != key).unwrap_or_else(|| word.into())
    }

    /// Why something needs approval, for display. The daemon says it in
    /// English and stores it so; a reason that is not known here, from another
    /// version or from a hook, stays as it is.
    pub fn reason(self, reason: &str) -> String {
        match self {
            Lang::En => reason.into(),
            _ => self.known_reason(reason).unwrap_or_else(|| reason.into()),
        }
    }

    fn known_reason(self, reason: &str) -> Option<String> {
        const FIRST: &str = "elevated privileges; ";
        // Once: another host may send it over and over, and this calls itself.
        if let Some(rest) = reason.strip_prefix(FIRST).filter(|r| !r.starts_with(FIRST)) {
            return Some(format!("{}; {}", self.t("reason.elevated_privileges"), self.reason(rest)));
        }
        // The names in a reason are the choice of the model. They must not make
        // a warning look like something else, so the fixed end counts first.
        self.fixed(reason)
            // `python3: not known to be read-only`
            .or_else(|| {
                let (n, r) = reason.rsplit_once(": ")?;
                let r = self.fixed(r)?;
                // Other reasons may stand before the name.
                Some(match n.rsplit_once("; ").filter(|(a, _)| !a.starts_with("read-only")) {
                    Some((a, name)) => format!("{}; {name}: {r}", self.parts(a)),
                    None => format!("{n}: {r}"),
                })
            })
            // Several reasons of the program itself, or also the words of a hook, which stay.
            .or_else(|| {
                let (a, b) = reason.split_once("; ").filter(|(a, _)| !a.starts_with("read-only"))?;
                Some(format!("{}; {}", self.known_reason(a)?, self.parts(b)))
            })
            // After that: what varies could be all that stands before.
            .or_else(|| self.varying(reason))
            .or_else(|| reason.split_once(": ").and_then(|(n, r)| Some(format!("{n}: {}", self.varying(r)?))))
    }

    /// Each reason of several, those that are not known as they are.
    fn parts(self, all: &str) -> String {
        // Our own are few. More comes from somebody who wants to keep us busy.
        const MOST: usize = 6;
        if all.split("; ").nth(MOST).is_some() {
            return all.into();
        }
        let one = |s: &str| {
            let named = |(n, r): (&str, &str)| Some(format!("{n}: {}", self.fixed(r)?));
            // The fixed end counts first here too.
            let known = self.fixed(s).or_else(|| named(s.rsplit_once(": ")?)).or_else(|| self.varying(s));
            let varies = || s.split_once(": ").and_then(|(n, r)| Some(format!("{n}: {}", self.varying(r)?)));
            known.or_else(varies).unwrap_or_else(|| s.into())
        };
        all.split("; ").map(one).collect::<Vec<_>>().join("; ")
    }

    fn fixed(self, s: &str) -> Option<String> {
        let mut key = String::from("reason.");
        for c in s.chars() {
            if c.is_ascii_alphanumeric() {
                key.push(c.to_ascii_lowercase());
            } else if !key.ends_with(['_', '.']) {
                key.push('_');
            }
        }
        let key = key.trim_end_matches('_');
        EN.get(key).filter(|v| *v == s).map(|_| self.t(key))
    }

    /// A phrase with a part that varies, if there is no doubt which one it is.
    fn varying(self, s: &str) -> Option<String> {
        let mut all = EN.iter().filter(|(k, _)| k.starts_with("reason.")).filter_map(|(k, v)| {
            let (before, rest) = v.split_once('{')?;
            let (name, after) = rest.split_once('}')?;
            let value = s.strip_prefix(before)?.strip_suffix(after).filter(|v| !v.is_empty())?;
            Some(self.tf(k, &[(name, value)]))
        });
        all.next().filter(|_| all.next().is_none())
    }

    /// The short result that the daemon gives of a call, such as `10 lines`.
    pub fn result(self, brief: &str) -> String {
        let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let words: Vec<&str> = brief.split(' ').collect();
        match words.as_slice() {
            _ if self == Lang::En => brief.into(),
            [n, what @ ("lines" | "files" | "matches")] if number(n) => self.tf(&format!("result.{what}"), &[("n", n)]),
            ["lines", range, "of", total] if number(total) => match range.split_once('-') {
                Some((from, to)) if number(from) && number(to) => {
                    self.tf("result.range", &[("from", from), ("to", to), ("total", total)])
                }
                _ => brief.into(),
            },
            _ => brief.into(),
        }
    }

    /// Translate and substitute `{name}` placeholders.
    pub fn tf(self, key: &str, args: &[(&str, &str)]) -> String {
        let text = self.t(key);
        let (mut out, mut rest) = (String::new(), text.as_str());
        // In one pass: a value may itself contain braces.
        while let Some((before, after)) = rest.split_once('{') {
            out.push_str(before);
            let hole = after.split_once('}').and_then(|(k, r)| Some((args.iter().find(|a| a.0 == k)?.1, r)));
            match hole {
                Some((v, r)) => {
                    out.push_str(v);
                    rest = r;
                }
                None => {
                    out.push('{');
                    rest = after;
                }
            }
        }
        out + rest
    }
}

/// The language of this process, for what is printed far from the settings.
/// Only the program that a person runs sets it; the daemon stays English.
static SCREEN: AtomicU8 = AtomicU8::new(0);

pub fn set_screen(lang: Lang) {
    SCREEN.store(u8::from(lang == Lang::Ko), Ordering::Relaxed);
}
pub fn screen() -> Lang {
    if SCREEN.load(Ordering::Relaxed) == 0 { Lang::En } else { Lang::Ko }
}

/// An error for a person: English as it is, and the key and values from which
/// a client can say it in another language.
#[derive(Debug, Clone)]
pub struct Said {
    pub key: &'static str,
    pub args: Vec<(&'static str, String)>,
}
impl Said {
    pub fn new(key: &'static str) -> Self {
        Self { key, args: vec![] }
    }
    pub fn with(mut self, name: &'static str, value: impl ToString) -> Self {
        self.args.push((name, value.to_string()));
        self
    }
    /// The first thing that was put into it.
    pub fn arg(&self) -> String {
        self.args.first().map(|a| a.1.clone()).unwrap_or_default()
    }
    /// What goes with the English text to a client: the name and the values.
    pub fn data(&self) -> serde_json::Value {
        let args: serde_json::Map<String, serde_json::Value> =
            self.args.iter().map(|(k, v)| (k.to_string(), v.clone().into())).collect();
        serde_json::json!({"say": self.key, "args": args})
    }
    pub fn text(&self, lang: Lang) -> String {
        let args: Vec<(&str, &str)> = self.args.iter().map(|(k, v)| (*k, v.as_str())).collect();
        lang.tf(self.key, &args)
    }
}
impl std::fmt::Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text(Lang::En))
    }
}
impl std::error::Error for Said {}

/// A line of a list of what is wrong: English as it is, and what a client
/// needs to say the part of it that is a sentence of this program.
#[derive(Debug, Clone, Default)]
pub struct Problem {
    pub text: String,
    pub said: Option<Said>,
}
impl Problem {
    pub fn of(text: String, e: &anyhow::Error) -> Self {
        Self { text, said: e.downcast_ref::<Said>().cloned() }
    }
    /// For the client; null if there is no sentence to translate.
    pub fn say(&self) -> serde_json::Value {
        self.said.as_ref().map_or(serde_json::Value::Null, Said::data)
    }
    /// The texts, and beside them what [`Self::say`] gives for each.
    pub fn listed(all: &[Self]) -> (Vec<&str>, Vec<serde_json::Value>) {
        all.iter().map(|p| (p.text.as_str(), p.say())).unzip()
    }
}
impl From<Said> for Problem {
    fn from(said: Said) -> Self {
        Self { text: said.to_string(), said: Some(said) }
    }
}
impl From<String> for Problem {
    fn from(text: String) -> Self {
        Self { text, said: None }
    }
}
impl std::ops::Deref for Problem {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}
impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reason may come from the daemon of another host.
    #[test]
    fn a_reason_that_repeats_itself_does_no_harm() {
        let long = "elevated privileges; ".repeat(100_000);
        assert!(Lang::Ko.reason(&long).ends_with(&long[21..]));
        assert!(Lang::Ko.reason(&format!("rm: {long}")).len() > 1_000_000);
    }

    #[test]
    fn locales_have_identical_keys_and_placeholders() {
        let hole = regex::Regex::new(r"\{\w+\}").unwrap();
        let holes = |s: &str| {
            let mut v: Vec<_> = hole.find_iter(s).map(|m| m.as_str().to_string()).collect();
            v.sort();
            v
        };
        for (k, v) in EN.iter() {
            let ko = KO.get(k).unwrap_or_else(|| panic!("ko.toml lacks {k}"));
            assert_eq!(holes(v), holes(ko), "placeholders differ in {k}");
        }
        assert_eq!(EN.len(), KO.len());
    }

    #[test]
    fn reasons_and_results_are_translated_only_for_display() {
        let ko = |s: &str| Lang::Ko.reason(s);
        for (s, has) in [
            ("changes a file", "파일"),
            ("python3: not known to be read-only", "python3: "),
            ("find: -exec acts on files", "find: -exec"),
            ("systemctl enable: high impact", "systemctl enable: "),
            ("elevated privileges; rm: high impact", "; rm: "),
            ("/etc/a: b is outside the workspace", "/etc/a: b"),
            ("the rule shell(echo a: b) asks for approval", "shell(echo a: b)"),
            ("classified R3 by configuration", "R3"),
            ("another agent may act on it; classified R4 by configuration", "R4"),
            ("changes a file; said by a hook", "; said by a hook"),
        ] {
            let t = ko(s);
            assert!(t != s && t.contains(has) && Lang::detect(&t) == Lang::Ko, "{s}: {t}");
            assert_eq!(Lang::En.reason(s), s);
        }
        // Names that a model could choose do not hide the warning.
        let odd = "operator rule for ls/x is not in a system directory";
        assert_eq!(ko(odd), odd);
        let unknown = ko("not known to be read-only");
        for s in ["operator rule for curl", "read-only; a: b"] {
            assert_eq!(ko(&format!("{s}: not known to be read-only")), format!("{s}: {unknown}"));
        }
        assert_eq!(ko("read-only; something new"), "read-only; something new");
        let two = Lang::En.tf("chat.note.rewound", &[("prompt", "use {n} here"), ("n", "3")]);
        assert!(two.contains("use {n} here"), "{two}");
        for s in ["", "a reason of a newer daemon", "tool: something new; and more", "changes a file now"] {
            assert_eq!(ko(s), s);
        }
        assert_eq!(Lang::Ko.result("10 lines"), "10줄");
        assert_eq!(Lang::Ko.result("lines 1-9 of 20"), "20줄 중 1-9줄");
        for s in ["+1 -2", "image/png, 2x2", "many lines"] {
            assert_eq!(Lang::Ko.result(s), s);
        }
        assert_eq!(Lang::En.result("10 lines"), "10 lines");
        assert_eq!(Lang::En.word("chat.doing", "waiting_for_model"), "waiting_for_model");
        assert_eq!(Lang::Ko.word("chat.doing", "waiting_for_model"), "모델 응답 대기 중");
        assert_eq!(Lang::Ko.word("chat.doing", "thinking"), "생각 중");
        assert_eq!(Lang::Ko.word("chat.doing", "responding"), "응답 중");
        assert_eq!(Lang::Ko.word("chat.doing", "shell"), "shell");
    }

    #[test]
    fn a_reason_of_several_parts_is_translated_whole() {
        let ko = |s: &str| Lang::Ko.reason(s);
        let [high, unknown, env, file] =
            ["high impact", "not known to be read-only", "sets environment variables", "changes a file"].map(ko);
        for (s, t) in [
            (
                "rm: high impact; python3: not known to be read-only; sets environment variables",
                format!("rm: {high}; python3: {unknown}; {env}"),
            ),
            (
                "rm: high impact; sets environment variables; python3: not known to be read-only",
                format!("rm: {high}; {env}; python3: {unknown}"),
            ),
            ("rm: high impact; python3: not known to be read-only", format!("rm: {high}; python3: {unknown}")),
            (
                "rm: high impact; sets environment variables; said by a hook",
                format!("rm: {high}; {env}; said by a hook"),
            ),
            (
                "elevated privileges; rm: high impact; sets environment variables; changes a file",
                format!("{}; rm: {high}; {env}; {file}", ko("elevated privileges")),
            ),
        ] {
            assert_eq!(ko(s), t, "{s}");
        }
        let varied = ko("rm: high impact; find: -exec acts on files; $X is not known before it runs");
        let [exec, word] = ["find: -exec acts on files", "$X is not known before it runs"].map(ko);
        assert_eq!(varied, format!("rm: {high}; {exec}; {word}"));
        // What is not ours stays, and does not hide what is.
        assert_eq!(ko("x; y: not known to be read-only"), format!("x; y: {unknown}"));
    }

    #[test]
    fn detects_language_of_mixed_input() {
        assert_eq!(Lang::detect("nginx 상태 확인해줘"), Lang::Ko);
        assert_eq!(Lang::detect("check nginx"), Lang::En);
        assert_eq!(Lang::resolve("ko-KR", "en"), Lang::Ko);
    }
}
