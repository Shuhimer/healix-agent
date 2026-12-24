//! `/copy`, and pictures from the clipboard in the input.
use super::{Chat, Msg, Outcome};
use crate::connect::{App, Conn};
use crate::pick::{Item, Picked, choose, wait};
use crate::view::{self, dim, red, yellow};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use healix_agent::image::{MAX_BYTES, Picture};
use healix_client::Link;
use healix_core::text;
use healix_platform::clipboard::{self, Content, Problem};
use healix_platform::shell::base64;
use healix_tui::clip;
use serde_json::{Value, json};
use std::sync::Arc;

/// Bytes of the pictures of one prompt. In Base64 a request takes a little
/// more than this.
const TOGETHER: usize = 11_000_000;
/// Messages in one answer of the daemon. Results of tools may be long.
const PAGE: usize = 50;

/// Pictures that stand as a word in the input.
#[derive(Default)]
pub struct Pictures {
    list: Vec<(String, Arc<Vec<u8>>)>,
    last: usize,
    /// The word whose content is still being read.
    reading: Option<(String, tokio::task::JoinHandle<()>)>,
}

fn word(n: usize) -> String {
    format!("[Image #{n}]")
}

/// Ctrl+V, or Alt+V where the terminal keeps that for itself.
pub fn is_key(k: &KeyEvent) -> bool {
    k.code == KeyCode::Char('v') && matches!(k.modifiers, KeyModifiers::CONTROL | KeyModifiers::ALT)
}

/// Variables that programs for the clipboard do not get.
pub fn scrub(app: &App) -> Vec<String> {
    let mut s = app.config.execution.scrub_env.clone();
    s.extend(app.config.secret_env_names());
    s
}

/// Whether the prompt of this command, or of this text, takes pictures along.
fn takes_pictures(s: &str, own: impl Fn(&str) -> bool) -> bool {
    let first = s.split_whitespace().next().unwrap_or("");
    match first.strip_prefix('/').filter(|w| !w.contains('/')) {
        Some(c) => matches!(c, "queue" | "now" | "background" | "bg" | "branch" | "side") || own(c),
        None => !s.starts_with('!'),
    }
}

/// The prompt of a command that people wrote, with the pictures it was given.
/// A template can use single arguments, and such a word has a space in it.
pub fn with_words(prompt: &str, words: &[String]) -> String {
    let missing = words.iter().filter(|w| !prompt.contains(w.as_str()));
    missing.fold(prompt.to_string(), |p, w| format!("{p}\n\n{w}"))
}

impl Chat<'_> {
    // ---- pictures ----

    pub(super) fn is_reading(&self) -> bool {
        self.pictures.reading.is_some()
    }

    /// The key: read the clipboard. A word holds the place meanwhile.
    pub(super) fn read_clipboard(&mut self) {
        let open = self.question.is_some() || !self.approvals.is_empty();
        if self.is_reading() {
            return;
        }
        if open || self.mode != "interactive" {
            let m = self.t(if open { "clip.not_now" } else { "chat.need_control" });
            return self.print(yellow(&m));
        }
        let p = &mut self.pictures;
        p.last += 1;
        // Such a word may have come back from an earlier visit.
        while self.editor.buf.contains(&word(p.last)) {
            p.last += 1;
        }
        let name = word(p.last);
        self.editor.insert(&name);
        self.menu = None;
        let (tx, scrub, w) = (self.tx.clone(), scrub(self.app), name.clone());
        let work = tokio::spawn(async move {
            let _ = tx.send(Msg::Clipboard(w, clipboard::paste(MAX_BYTES, &scrub).await));
        });
        p.reading = Some((name, work));
    }

    /// The content for a word, unless that was deleted meanwhile.
    pub(super) fn clipboard_read(&mut self, name: String, r: Result<Content, Problem>) {
        if self.pictures.reading.as_ref().is_none_or(|r| r.0 != name) {
            return;
        }
        self.pictures.reading = None;
        let lang = self.app.lang;
        let problem = match r {
            Ok(Content::Text(t)) => return self.swap(&name, &t),
            Ok(Content::Picture(b)) => match Picture::new(b.clone()) {
                Ok(Some(_)) if !self.can("images") => {
                    lang.tf("update.daemon_old", &[("program", healix_core::brand::BIN_NAME)])
                }
                Ok(Some(_)) if self.weight(&self.editor.buf) + b.len() > TOGETHER => lang.t("clip.together"),
                Ok(Some(_)) => return self.pictures.list.push((name, Arc::new(b))),
                Ok(None) => clip::problem(lang, &Problem::Kind),
                Err(p) => lang.tf(&format!("image.{}", p.code()), &[("detail", p.detail())]),
            },
            Err(Problem::Large) => lang.t("image.bytes"),
            Err(p) => clip::problem(lang, &p),
        };
        self.swap(&name, "");
        self.print(yellow(&view::clean(&problem)));
    }

    /// Put a text in place of a word, as if it had been pasted there.
    fn swap(&mut self, name: &str, with: &str) {
        if let Some(at) = self.editor.buf.find(name) {
            let (cursor, end) = (self.editor.pos, at + name.len());
            self.editor.buf.replace_range(at..end, "");
            self.editor.pos = at;
            if !with.is_empty() {
                self.paste(with);
            }
            if cursor < end {
                self.editor.pos = if cursor <= at { cursor } else { self.editor.pos };
            } else {
                self.editor.pos += cursor - end;
            }
        } else if let Some(s) = &mut self.stash {
            // A request came in between and took the input.
            *s = s.replace(name, &view::clean(with));
        }
    }

    /// What is still being read is of no use to anybody any more.
    pub(super) fn stop_reading(&mut self) {
        if let Some((name, work)) = self.pictures.reading.take() {
            work.abort();
            self.swap(&name, "");
        }
    }

    /// Delete a word that stands for something as a whole.
    pub(super) fn delete_word(&mut self, k: KeyEvent) -> bool {
        if !k.modifiers.is_empty() || !matches!(k.code, KeyCode::Backspace | KeyCode::Delete) {
            return false;
        }
        let (left, right) = self.editor.buf.split_at(self.editor.pos);
        let p = &self.pictures;
        let mut words =
            (self.pastes.iter().map(|w| &w.0)).chain(p.list.iter().map(|w| &w.0)).chain(p.reading.iter().map(|w| &w.0));
        let back = k.code == KeyCode::Backspace;
        let found = words.find(|w| if back { left.ends_with(w.as_str()) } else { right.starts_with(w.as_str()) });
        let Some(name) = found.cloned() else { return false };
        let at = if back { self.editor.pos - name.len() } else { self.editor.pos };
        self.editor.buf.replace_range(at..at + name.len(), "");
        self.editor.pos = at;
        // Unless it is there a second time.
        if !self.editor.buf.contains(&name) {
            self.pictures.list.retain(|p| p.0 != name);
            if self.pictures.reading.as_ref().is_some_and(|r| r.0 == name) {
                self.stop_reading();
            }
        }
        true
    }

    fn pictures_in(&self, s: &str) -> impl Iterator<Item = &(String, Arc<Vec<u8>>)> {
        self.pictures.list.iter().filter(move |p| s.contains(&p.0))
    }
    pub(super) fn picture_words(&self, s: &str) -> Vec<String> {
        self.pictures_in(s).map(|p| p.0.clone()).collect()
    }
    fn weight(&self, s: &str) -> usize {
        self.pictures_in(s).map(|p| p.1.len()).sum()
    }

    /// Whether the pictures in a text can go where it goes, saying so if not.
    pub(super) fn may_send(&mut self, s: &str) -> bool {
        let n = self.weight(s);
        let own = |c: &str| self.commands.iter().any(|w| w.0 == c);
        let key = match () {
            _ if n == 0 => return true,
            _ if self.question.is_some() || !takes_pictures(s, own) => "clip.only_prompt",
            _ if n > TOGETHER => "clip.together",
            _ => return true,
        };
        let m = self.t(key);
        self.print(yellow(&m));
        false
    }

    /// Add the pictures that a prompt names to the request that carries it.
    pub(super) fn add_pictures(&self, p: &mut Value, prompt: &str) {
        let all: Vec<Value> =
            self.pictures_in(prompt).map(|(name, b)| json!({"name": name, "data": base64(b)})).collect();
        if !all.is_empty() {
            p["images"] = json!(all);
        }
    }

    // ---- copying ----

    /// `/copy [N]`: the last answer, or the Nth last.
    pub(super) fn copy_answer(&mut self, which: &str) {
        let n = if which.is_empty() { Some(1) } else { which.parse::<usize>().ok().filter(|n| *n > 0) };
        let Some(n) = n else {
            let m = self.t("copy.usage");
            return self.print(yellow(&m));
        };
        let (link, tx, id) = (self.link.clone(), self.tx.clone(), self.id.clone());
        let (lang, scrub) = (self.app.lang, scrub(self.app));
        tokio::spawn(async move {
            let m = match answer(&link, &id, n).await {
                Err(e) => Msg::Print(red(&view::clean(&e.message))),
                Ok(Err(0)) => Msg::Print(yellow(&lang.t("copy.none"))),
                Ok(Err(there)) => Msg::Print(yellow(&lang.tf("copy.only", &[("n", &there.to_string())]))),
                // Choosing needs the terminal.
                Ok(Ok(t)) if !blocks(&t).is_empty() => Msg::End(Outcome::Copy(t)),
                Ok(Ok(t)) => {
                    let what = lang.tf("copy.answer", &[("n", &t.lines().count().to_string())]);
                    Msg::Copied(what, clipboard::copy(&t, &scrub).await)
                }
            };
            let _ = tx.send(m);
        });
    }
}

/// The text of the Nth last answer as it was written, or how many there are.
async fn answer(link: &Link, id: &str, n: usize) -> Result<Result<String, usize>, healix_client::RpcError> {
    let mut seen = 0;
    let mut p = json!({"session": id, "limit": PAGE});
    loop {
        let v = link.get("session.history", p.clone()).await?;
        let page = v.as_array().map(Vec::as_slice).unwrap_or_default();
        for m in page.iter().rev().map(|m| &m["message"]).filter(|m| m["role"] == "assistant") {
            // Steps that only call a tool say nothing.
            let Some(t) = m["text"].as_str().filter(|t| !t.trim().is_empty()) else { continue };
            seen += 1;
            if seen == n {
                return Ok(Ok(t.into()));
            }
        }
        let first = page.first().map_or(Value::Null, |m| m["seq"].clone());
        if page.len() < PAGE || first.is_null() || first == p["before"] {
            return Ok(Err(seen));
        }
        p["before"] = first;
    }
}

/// Blocks of code between fences: language and content.
fn blocks(s: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    // The fence, its indentation, language and the lines so far.
    let mut open: Option<(&str, usize, String, Vec<&str>)> = None;
    for l in s.lines() {
        let t = l.trim_start();
        let indent = l.len() - t.len();
        let mark = t.chars().next().filter(|c| matches!(c, '`' | '~'));
        let fence = mark.map_or("", |m| &t[..t.len() - t.trim_start_matches(m).len()]);
        let rest = t[fence.len()..].trim();
        match &mut open {
            Some((f, _, _, _)) if fence.starts_with(*f) && rest.is_empty() => {
                out.extend(open.take().map(|(_, _, lang, lines)| (lang, lines.join("\n"))));
            }
            Some((_, i, _, lines)) => {
                // A block in a list is indented as a whole.
                let blank = l.len() - l.trim_start_matches([' ', '\t']).len();
                lines.push(&l[blank.min(*i)..]);
            }
            None if fence.len() >= 3 && !(mark == Some('`') && rest.contains('`')) => {
                open = Some((fence, indent, rest.split_whitespace().next().unwrap_or("").into(), vec![]));
            }
            None => {}
        }
    }
    // The answer was cut off.
    out.extend(open.map(|(_, _, lang, lines)| (lang, lines.join("\n"))));
    out.retain(|b| !b.1.trim().is_empty());
    out
}

/// Let the person choose the whole answer or one of its blocks, and copy it.
pub async fn choose_part(app: &App, _: &Conn, answer: &str) {
    if let Err(e) = part(app, answer).await {
        eprintln!("{}", red(&view::clean(&format!("{e:#}"))));
    }
}

async fn part(app: &App, answer: &str) -> Result<()> {
    let (t, blocks) = (|k: &str| app.lang.t(k), blocks(answer));
    let lines = |s: &str| app.lang.tf("copy.lines", &[("n", &s.lines().count().to_string())]);
    let mut items = vec![Item::new(t("copy.whole"), lines(answer))];
    items.extend(blocks.iter().map(|(lang, code)| {
        let first = code.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        let label = text::fit(&view::clean(first.trim()).replace('\t', " "), 60);
        let about = [view::clean(lang), lines(code)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>();
        Item::new(label, about.join(" · "))
    }));
    let Picked::These(i) = wait(|| choose(&t("copy.title"), &t("init.keys"), &mut items))? else { return Ok(()) };
    let (what, label) = match i[0] {
        0 => (answer, app.lang.tf("copy.answer", &[("n", &answer.lines().count().to_string())])),
        n => (blocks[n - 1].1.as_str(), items[n].label.clone()),
    };
    let r = clipboard::copy(what, &scrub(app)).await;
    clip::finish(&r);
    let m = clip::told(app.lang, &r, &label);
    println!("{}", if r.is_ok() { dim(&m) } else { yellow(&m) });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_found_as_they_were_written() {
        let s = "Run\n\n```sh title=x\n$ a\n\n  b \n```\nor `x` or ```y```\n1. in a list\n   ~~~\n   if x:\n     y\n z\n   ~~~\n\
                 ````md\n```rust\nfn\n```\n````\n```\n\n```\n```py\r\ncut off";
        let b = blocks(s);
        let b: Vec<(&str, &str)> = b.iter().map(|b| (b.0.as_str(), b.1.as_str())).collect();
        let want = [("sh", "$ a\n\n  b "), ("", "if x:\n  y\nz"), ("md", "```rust\nfn\n```"), ("py", "cut off")];
        assert_eq!(b, want);
        assert!(blocks("no `code` here\n``\nx\n``").is_empty());
    }

    #[test]
    fn a_template_loses_no_picture() {
        let words = [word(1), word(2)];
        assert_eq!(with_words("See [Image #2] [Image", &words), "See [Image #2] [Image\n\n[Image #1]");
        assert_eq!(with_words("", &[]), "");
    }

    #[test]
    fn pictures_go_only_with_prompts() {
        let own = |c: &str| c == "mine";
        for s in ["see [Image #1]", "/queue x", "/now x", "/mine x", "/etc/hosts is wrong"] {
            assert!(takes_pictures(s, own), "{s}");
        }
        for s in ["!ls", "/rename x", "/handoff x", "/unknown x"] {
            assert!(!takes_pictures(s, own), "{s}");
        }
    }
}
