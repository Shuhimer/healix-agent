//! What fits the word before the cursor: commands, files, sessions.
use super::menu::{self, Item, Menu};
use super::slash::HELP;
use super::{Chat, Msg};
use crate::connect::Kind;
use crate::view;
use healix_agent::find::composed;
use serde_json::{Value, json};
use std::time::Duration;

/// How long a pasted path is looked at. After that it is text.
const LOOK: Duration = Duration::from_millis(300);

impl Chat<'_> {
    /// All commands with what they do.
    fn all_commands(&self) -> Vec<Item> {
        let mut out: Vec<Item> = vec![];
        for (usage, key) in HELP.iter().filter(|h| h.0.starts_with('/')) {
            // `/resume, /history` are two names, `[X]` can be left out.
            let (names, rest) = usage.split_once(' ').filter(|u| !u.0.ends_with(',')).unwrap_or((usage, ""));
            for n in names.split(", ") {
                if !out.iter().any(|i| i.insert.trim_end() == n) {
                    // Leaving needs the whole name, or a second Enter.
                    let run = optional(rest) && !matches!(n, "/exit" | "/quit");
                    out.push(Item { insert: format!("{n} "), detail: self.t(key), run });
                }
            }
        }
        for (name, about, hint) in &self.commands {
            let insert = format!("/{name} ");
            if !out.iter().any(|i| i.insert == insert) {
                out.push(Item { insert, detail: about.clone(), run: optional(hint) });
            }
        }
        for &(name, _, key) in super::slash::LOOKUPS {
            if !self.commands.iter().any(|c| c.0 == name) {
                out.push(Item { insert: format!("/{name} "), detail: self.t(key), run: true });
            }
        }
        out
    }

    /// Show what fits the word before the cursor.
    pub(super) fn suggest(&mut self) {
        let word = self.editor.word().to_string();
        if word.is_empty() {
            self.quiet = false;
        }
        if self.quiet || self.asking_switch.is_some() {
            self.menu = None;
            return;
        }
        if word.len() == self.editor.pos && word.strip_prefix('/').is_some_and(|w| !w.contains('/')) {
            let mut matches = menu::matching(self.all_commands(), &word);
            if word == "/" && !self.recent_commands.is_empty() {
                matches.sort_by_key(|item| {
                    self.recent_commands.iter().position(|name| *name == item.insert.trim_end()).unwrap_or(usize::MAX)
                });
            }
            self.menu = Menu::new(word, matches);
        } else if let Some(part) = word.strip_prefix('@') {
            let outside = part.starts_with(['/', '~', '.']) && part.contains('/');
            if outside || !self.can("files") {
                if part.contains('/') || !part.is_empty() {
                    self.paths(word);
                }
                return;
            }
            let (link, tx) = (self.link.clone(), self.tx.clone());
            let p = json!({"session": self.id, "query": part.trim_start_matches('"')});
            tokio::spawn(async move {
                let v = link.get("file.find", p).await.unwrap_or_default();
                let files = v["files"].as_array().into_iter().flatten().filter_map(Value::as_str);
                let items = files.map(|f| Item { insert: mention(f), detail: String::new(), run: false }).collect();
                let _ = tx.send(Msg::Menu(word, items));
            });
        } else {
            self.menu = None;
        }
    }

    /// Put the chosen item in place of the word. Returns whether to send it.
    pub(super) fn take(&mut self) -> bool {
        let Some(m) = self.menu.take() else { return false };
        let item = m.current().clone();
        self.editor.replace_word(&item.insert);
        // Inside a directory the search goes on.
        if item.insert.ends_with('/') {
            self.suggest();
        }
        item.run
    }

    /// Tab without a list.
    pub(super) fn complete(&mut self) {
        let word = self.editor.word().to_string();
        let first = self.editor.buf.split_whitespace().next().unwrap_or("").to_string();
        if word.starts_with('/') && first == word || word.starts_with('@') {
            self.quiet = false;
            self.suggest();
        } else if self.asking_switch.is_some()
            || matches!(first.as_str(), "/switch" | "/attach" | "/session" | "/resume")
        {
            let (link, tx) = (self.link.clone(), self.tx.clone());
            tokio::spawn(async move {
                let query = crate::sessions::Query { search: Some(word.clone()), ..Default::default() };
                let v = query.list(&link).await.unwrap_or_default();
                let all = v.iter().filter_map(|s| Some((s["name"].as_str()?, &s["title"])));
                let items = all
                    .filter(|(n, _)| n.starts_with(&word))
                    .map(|(n, t)| Item { insert: format!("{n} "), detail: view::cell(t), run: false })
                    .collect();
                let _ = tx.send(Msg::Complete(word, items));
            });
        } else if !word.is_empty() {
            self.paths(word);
        }
    }

    /// Paths as in a shell. Only for this computer.
    fn paths(&self, word: String) {
        if matches!(self.kind, Kind::Remote(_)) {
            return;
        }
        let root = std::path::PathBuf::from(self.info["workspace"].as_str().unwrap_or("."));
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let (at, path) = word.strip_prefix('@').map_or(("", word.as_str()), |w| ("@", w));
            let part = path.rsplit('/').next().unwrap_or("");
            let typed = composed(part);
            let keep = &path[..path.len() - part.len()];
            let dir = root.join(healix_core::settings::expand_home(if keep.is_empty() { "." } else { keep }));
            let mut v: Vec<String> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .take(5000)
                .filter_map(|e| {
                    let n = e.file_name().into_string().ok().filter(|n| composed(n).starts_with(&*typed))?;
                    Some(format!("{at}{keep}{n}{}", if e.path().is_dir() { "/" } else { " " }))
                })
                .collect();
            v.sort();
            let items = v.into_iter().map(|insert| Item { insert, detail: String::new(), run: false }).collect();
            let _ = tx.send(if at.is_empty() { Msg::Complete(word, items) } else { Msg::Menu(word, items) });
        });
    }

    /// The answer to Tab: a single one is taken at once.
    pub(super) fn offer(&mut self, word: String, items: Vec<Item>) {
        if word != self.editor.word() {
            return;
        }
        self.menu = Menu::new(word, items);
        if self.menu.as_ref().is_some_and(|m| m.items.len() == 1) {
            self.take();
        }
    }
}

/// Whether a command does something without what may follow it.
fn optional(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with('[') && rest.ends_with(']')
}

/// A file in a prompt. A name with spaces needs quotes to be read as one.
fn mention(f: &str) -> String {
    let end = if f.ends_with('/') { "" } else { " " };
    if f.contains(char::is_whitespace) { format!("@\"{f}\"{end}") } else { format!("@{f}{end}") }
}

/// The mention of an image if this is the path of one, as terminals write it:
/// plain, in quotes or with backslashes before special characters.
/// `look` says whether a file is an image.
pub(super) fn dropped(s: &str, look: fn(&std::path::Path) -> bool) -> Option<String> {
    let s = s.trim();
    let bare = ['\'', '"'].iter().find_map(|q| s.strip_prefix(*q)?.strip_suffix(*q)).unwrap_or(s);
    let mut plain = String::new();
    let mut chars = bare.chars();
    while let Some(c) = chars.next() {
        plain.push(if c == '\\' { chars.next()? } else { c });
    }
    let fits = |p: &String| {
        p.len() < 4096
            && !healix_platform::sys::names_host(p)
            && std::path::Path::new(p).is_absolute()
            && !p.contains(['"', '\n'])
    };
    let paths: Vec<String> = [bare.into(), plain].into_iter().filter(fits).collect();
    if paths.is_empty() {
        return None;
    }
    // A thread of its own, as a drive that does not answer may hold it for good.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(paths.into_iter().find(|p| look(std::path::Path::new(p)))));
    rx.recv_timeout(LOOK).ok().flatten().map(|p| mention(&p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn pasting_neither_contacts_a_host_nor_waits() {
        let here = if cfg!(windows) { r"C:\shot.png" } else { "/shot.png" };
        assert_eq!(dropped(here, |_| true), Some(mention(here)));
        assert_eq!(dropped(here, |_| false), None);
        for p in ["//host/share/a.png", r"\\host\share\a.png", r"'\\host\share\a.png'", r"\\\\host\\share\\a.png"] {
            assert_eq!(dropped(p, |_| true), None, "{p}");
        }
        let t = Instant::now();
        let dead = |_: &std::path::Path| {
            std::thread::sleep(Duration::from_secs(20));
            true
        };
        assert_eq!(dropped(here, dead), None);
        assert!(t.elapsed() < Duration::from_secs(10));
    }
}
