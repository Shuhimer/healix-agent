//! A short index by default. All help and search share completion's local catalog.
use super::{Chat, keys_text, slash::HELP, transcript::Source};
use crate::view::{bold, cyan, dim};
use healix_core::{Lang, text};

pub(super) const COMMON: &[&str] =
    &["/status", "/model", "/effort", "/permissions", "/resume", "/diff", "/review", "/undo", "/context", "/usage"];
const GROUPS: &[&str] = &["sessions", "settings", "files", "work", "ops", "tools"];

fn name(usage: &str) -> &str {
    usage.split([' ', ',']).next().unwrap_or_default()
}

fn group(command: &str) -> &'static str {
    match command {
        "/model" | "/effort" | "/permissions" | "/config" | "/login" | "/init" | "/statusline" | "/title"
        | "/theme" | "/update" | "/doctor" | "/approvals" | "/grants" => "settings",
        "/workspace" | "/diff" | "/undo" | "/redo" | "/rewind" | "/review" | "/export" | "/copy" | "/memory"
        | "!COMMAND" => "files",
        "/plan" | "/agents" | "/steps" | "/jobs" | "/task" | "/tasks" | "/activity" | "/logs" | "/foreground"
        | "/now" | "/queue" | "/side" | "/branch" | "/background" | "/cancel" | "/pause" => "work",
        "/monitor" | "/schedule" | "/incidents" | "/report" | "/dashboard" | "/remotes" | "/connect"
        | "/disconnect" => "ops",
        "/skills" | "/commands" | "/mcp" | "/hooks" | "/tools" | "/a2a" => "tools",
        _ => "sessions",
    }
}

fn guide(lang: Lang, query: &str) -> String {
    let query = query.trim().trim_start_matches('/').to_lowercase();
    let index = query.is_empty();
    let all = query == "all";
    let named_group = GROUPS.contains(&query.as_str());
    let mut out = vec![];
    if index {
        out.push(bold(&lang.t("chat.guide.common")));
    } else if !all && !named_group {
        out.push(bold(&lang.t("chat.guide.results")));
    }
    let width = if index { 12 } else { HELP.iter().map(|(c, _)| text::width(c)).max().unwrap_or(0) };
    let or = format!(" {} ", lang.t("said.or"));
    let row =
        |usage: &str, key: &str| format!("{}  {}", cyan(&text::pad(&usage.replace(" or ", &or), width)), lang.t(key));
    if index {
        for &cmd in COMMON {
            if let Some((_, key)) = HELP.iter().find(|(usage, _)| name(usage) == cmd) {
                out.push(row(cmd, key));
            }
        }
        out.push(String::new());
    }
    for &category in GROUPS {
        let label = lang.t(&format!("chat.guide.{category}"));
        if index {
            out.push(format!("{}  {label}", cyan(&text::pad(&format!("/help {category}"), 16))));
            continue;
        }
        let mut heading = false;
        for &(usage, key) in HELP {
            if group(name(usage)) != category {
                continue;
            }
            if !all
                && query != category
                && (named_group
                    || !(usage.to_lowercase().contains(&query)
                        || lang.t(key).to_lowercase().contains(&query)
                        || label.to_lowercase().contains(&query)))
            {
                continue;
            }
            if !heading {
                out.push(bold(&label));
                heading = true;
            }
            out.push(row(usage, key));
        }
    }
    if out.len() == 1 {
        out.push(lang.t("chat.guide.none"));
    }
    if !all {
        out.push(dim(&lang.t("chat.guide.more")));
    }
    out.join("\n")
}

impl Chat<'_> {
    pub(super) fn guide(&mut self, query: &str) {
        let lang = self.app.lang;
        let t = if query == "keys" { String::new() } else { guide(lang, query) };
        if !matches!(query, "keys" | "all") {
            self.print(t);
            return;
        }
        let bindings = self
            .app
            .config
            .ui
            .shortcuts
            .iter()
            .map(|(k, action)| format!("  {k}  {}", lang.t(&format!("chat.help.{action}"))))
            .collect::<Vec<_>>()
            .join("\n");
        self.print(Source::laid(t.len() + bindings.len(), move |w| {
            [t.clone(), keys_text(lang, w), bindings.clone()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n")
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn index_is_short_and_the_full_catalog_is_searchable_in_both_languages() {
        for lang in [Lang::En, Lang::Ko] {
            let index = guide(lang, "");
            assert!(index.contains("/help all") && index.lines().count() <= 20);
            let all = guide(lang, "all");
            for &(usage, key) in HELP {
                assert!(all.contains(&lang.t(key)), "{usage}");
            }
        }
        assert!(guide(Lang::Ko, "모델").contains("/model"));
        assert!(guide(Lang::En, "files").contains("/review"));
    }
}
