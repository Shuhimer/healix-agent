//! Localized user-facing text. Strings live in `locales/*.toml`; code refers
//! to them by key. A missing key falls back to English, then to the key.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;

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

    pub fn t(self, key: &str) -> String {
        let table = match self {
            Lang::En => &EN,
            Lang::Ko => &KO,
        };
        table.get(key).or_else(|| EN.get(key)).cloned().unwrap_or_else(|| key.to_string())
    }

    /// Translate and substitute `{name}` placeholders.
    pub fn tf(self, key: &str, args: &[(&str, &str)]) -> String {
        args.iter().fold(self.t(key), |s, (k, v)| s.replace(&format!("{{{k}}}"), v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_have_identical_keys_and_placeholders() {
        let holes = |s: &str| {
            let mut v: Vec<_> =
                regex::Regex::new(r"\{\w+\}").unwrap().find_iter(s).map(|m| m.as_str().to_string()).collect();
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
    fn detects_language_of_mixed_input() {
        assert_eq!(Lang::detect("nginx 상태 확인해줘"), Lang::Ko);
        assert_eq!(Lang::detect("check nginx"), Lang::En);
        assert_eq!(Lang::resolve("ko-KR", "en"), Lang::Ko);
    }
}
