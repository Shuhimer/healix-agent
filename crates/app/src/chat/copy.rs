//! `/copy`, and pictures from the clipboard in the input.
use super::{Chat, Msg, Outcome};
use crate::connect::{App, Conn};
use crate::pick::{Item, Picked, choose, wait};
use crate::view::{self, dim, red, yellow};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use healix_agent::image::{MAX_BYTES, Picture};
use healix_agent::runtime::CUT;
use healix_client::proto::{IMAGE, code, image_numbers};
use healix_client::{Link, RpcError};
use healix_core::Lang;
use healix_core::text;
use healix_platform::clipboard::{self, Content, Problem};
use healix_platform::shell::base64;
use healix_providers::Message;
use healix_tui::clip;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Bytes of the pictures of one prompt. In Base64 a request takes a little
/// more than this.
const TOGETHER: usize = 11_000_000;
/// Messages in one answer of the daemon. Results of tools may be long.
const PAGE: usize = 50;

/// Bytes of pictures that were sent and are kept for prompts that are taken
/// from the history again.
const KEPT: usize = 4 * TOGETHER;

/// The word for a picture, and its bytes.
pub type Given = Vec<(String, Arc<Vec<u8>>)>;

/// Pictures that stand as a word in the input. A word belongs to the text that
/// it was put into: the same word can stand in a prompt of another
/// conversation, where it means another picture. Within a conversation no
/// number is used twice.
#[derive(Default)]
pub struct Pictures {
    /// Of the text that is in the input.
    list: Given,
    /// Of what was being written before the history was looked at.
    draft: Given,
    /// An entry of the history is in the input.
    away: bool,
    /// Of what was sent last.
    out: Given,
    /// Of all that was written here before, the latest at the end.
    sent: Given,
    /// The words for pictures in entries of the history that were written in
    /// this conversation. A word without one is not among them.
    ours: HashMap<usize, Vec<String>>,
    last: usize,
    /// The word whose content is still being read.
    reading: Option<(String, tokio::task::JoinHandle<()>)>,
    /// What the person was told about: a word in it has no picture.
    told: String,
}

impl Pictures {
    /// Start with what the daemon knows and with the history as it is now.
    pub fn begin(&mut self, last: &Value, history: &[Entry]) {
        self.seen(last.as_u64().unwrap_or(0) as usize);
        self.ours.clear();
        for (i, (_, words)) in history.iter().enumerate().filter(|(_, e)| !e.1.is_empty()) {
            self.seen(words.iter().flat_map(|w| image_numbers(w)).max().unwrap_or(0));
            self.ours.insert(i, words.clone());
        }
    }
    /// A number that somebody has used.
    fn seen(&mut self, n: usize) {
        self.last = self.last.max(n);
    }
    /// The input has this text now, which was written before.
    /// These words in it had a picture.
    pub fn recall(&mut self, words: &[String]) {
        self.list = self.sent.iter().filter(|p| words.contains(&p.0)).cloned().collect();
    }
    /// The text in the input is done with, and is an entry of the history.
    fn done(&mut self, s: &str, entry: usize) {
        self.out = self.list.iter().filter(|p| s.contains(&p.0)).cloned().collect();
        self.sent.retain(|p| self.list.iter().all(|l| l.0 != p.0));
        self.sent.append(&mut self.list);
        while self.sent.iter().map(|p| p.1.len()).sum::<usize>() > KEPT {
            self.sent.remove(0);
        }
        self.draft.clear();
        self.away = false;
        self.told.clear();
        self.ours.insert(entry, self.out.iter().map(|p| p.0.clone()).collect());
        self.seen(image_numbers(s).max().unwrap_or(0));
    }
}

fn word(n: usize) -> String {
    format!("{IMAGE}{n}]")
}

/// Entered text of earlier times, with the words in it that stand for a picture
/// of this conversation.
pub type Entry = (String, Vec<String>);

/// Only for texts with pictures the file says where they were written.
pub fn history(app: &App, session: &str) -> Vec<Entry> {
    let all = std::fs::read_to_string(app.paths.history()).unwrap_or_default();
    let entry = |l: &str| match serde_json::from_str(l).ok()? {
        Value::String(s) => Some((s, vec![])),
        v => {
            let words = Some(&v["images"]).filter(|_| v["session"] == session);
            let words = words.and_then(|w| serde_json::from_value(w.clone()).ok());
            Some((v["text"].as_str()?.to_string(), words.unwrap_or_default()))
        }
    };
    all.lines().filter_map(entry).collect()
}

/// The words for pictures in a prompt of this conversation, which may have been
/// sent with a command.
pub fn words_of(app: &App, session: &str, prompt: &str) -> Vec<String> {
    let same = |e: &Entry| e.0 == prompt || e.0.starts_with('/') && e.0.ends_with(prompt);
    history(app, session).into_iter().rev().find(same).map(|e| e.1).unwrap_or_default()
}

/// A line of that file.
fn history_line(s: &str, session: &str, words: &[String]) -> String {
    if words.is_empty() { json!(s) } else { json!({"text": s, "session": session, "images": words}) }.to_string()
}

/// Why a request failed.
pub fn why(lang: Lang, e: &RpcError) -> String {
    match e.code {
        code::UNSENT => lang.tf("clip.unsent", &[("mb", e.data["mb"].as_str().unwrap_or("?"))]),
        _ => view::clean(&e.message),
    }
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
pub fn with_words(prompt: &str, given: &Given) -> String {
    let missing = given.iter().map(|g| &g.0).filter(|w| !prompt.contains(w.as_str()));
    missing.fold(prompt.to_string(), |p, w| format!("{p}\n\n{w}"))
}

impl Chat<'_> {
    // ---- pictures ----

    pub(super) fn is_reading(&self) -> bool {
        self.pictures.reading.is_some()
    }
    /// The text in the input waits for the clipboard.
    pub(super) fn is_incomplete(&self) -> bool {
        self.pictures.reading.as_ref().is_some_and(|r| self.editor.buf.contains(&r.0))
    }
    /// Stop if the word for it is gone from the input.
    pub(super) fn read_only_for_a_word(&mut self) {
        let Some((w, _)) = &self.pictures.reading else { return };
        if !self.is_incomplete() && !self.stash.as_ref().is_some_and(|s| s.contains(w)) {
            self.stop_reading();
        }
    }

    /// The history may have put another text into the input, which had its
    /// entry `before`.
    pub(super) fn turned_page(&mut self, before: usize) {
        let at = self.editor.at();
        if at == before {
            return;
        }
        let was_away = std::mem::replace(&mut self.pictures.away, self.editor.draft().is_some());
        let Some(draft) = self.editor.draft() else {
            self.pictures.list = std::mem::take(&mut self.pictures.draft);
            return;
        };
        if !was_away {
            if let Some((w, work)) = self.pictures.reading.take() {
                work.abort();
                *draft = draft.replace(&w, "");
            }
            self.pictures.draft = std::mem::take(&mut self.pictures.list);
        }
        let words = self.pictures.ours.get(&at).cloned().unwrap_or_default();
        self.pictures.recall(&words);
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
        // The text may be from another conversation, with words of its own.
        let there = image_numbers(&self.unpaste(&self.editor.buf)).max().unwrap_or(0);
        let p = &mut self.pictures;
        p.seen(there);
        p.last += 1;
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

    /// The text in the input goes to where it was meant for, or was cleared.
    /// The history has it as its last entry.
    pub(super) fn done_with(&mut self, s: &str) {
        let entry = self.editor.at().saturating_sub(1);
        self.pictures.done(s, entry);
    }
    /// What was just sent, for the file.
    pub(super) fn line(&self, s: &str) -> String {
        let words: Vec<String> = self.pictures.out.iter().map(|p| p.0.clone()).collect();
        history_line(s, &self.id, &words)
    }
    pub(super) fn others_wrote(&mut self, s: &str) {
        self.pictures.seen(image_numbers(s).max().unwrap_or(0));
    }

    fn pictures_in(&self, s: &str) -> impl Iterator<Item = &(String, Arc<Vec<u8>>)> {
        self.pictures.list.iter().filter(move |p| s.contains(&p.0))
    }
    /// Pictures of the command that is being sent, for the prompt that it
    /// stands for.
    pub(super) fn given(&self) -> Given {
        self.pictures.out.clone()
    }
    pub(super) fn give(&mut self, g: Given) {
        self.pictures.out = g;
    }
    fn weight(&self, s: &str) -> usize {
        self.pictures_in(s).map(|p| p.1.len()).sum()
    }

    /// Whether the pictures in a text can go where it goes, saying so if not.
    pub(super) fn may_send(&mut self, s: &str) -> bool {
        let n = self.weight(s);
        let own = |c: &str| self.commands.iter().any(|w| w.0 == c);
        let key = match () {
            _ if self.question.is_none() && takes_pictures(s, own) && self.pictures.told != s => {
                match image_numbers(s).map(word).find(|w| self.pictures.list.iter().all(|p| p.0 != *w)) {
                    Some(w) => {
                        self.pictures.told = s.into();
                        let m = self.app.lang.tf("clip.unattached", &[("picture", &w)]);
                        self.print(yellow(&m));
                        return false;
                    }
                    None if n > TOGETHER => "clip.together",
                    None => return true,
                }
            }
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
        let given = self.pictures.out.iter().filter(|p| prompt.contains(&p.0));
        let all: Vec<Value> = given.map(|(name, b)| json!({"name": name, "data": base64(b)})).collect();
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
        let (lang, scrub, running) = (self.app.lang, scrub(self.app), self.running.is_some());
        tokio::spawn(async move {
            let m = match answer(&link, &id, n, running).await {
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

/// The answers of a conversation, from the last to the first. What the agent
/// says before it calls a tool is a remark on the way. Parts of an answer that
/// the output limit has cut belong together.
struct Answers {
    /// The answer whose beginning may still come, and whether it is one.
    open: Option<(String, bool)>,
    /// The output limit has cut what comes next.
    cut: bool,
    /// The work goes on, so a cut answer at the end is not complete.
    running: bool,
}
impl Answers {
    fn new(running: bool) -> Self {
        Self { open: None, cut: false, running }
    }
    /// Take the message before those that were seen. An answer, if that shows
    /// that it is complete.
    fn before(&mut self, m: &Message) -> Option<String> {
        match m {
            Message::Assistant { text, tool_calls, .. } => {
                if std::mem::take(&mut self.cut) {
                    let (later, whole) = self.open.take().unwrap_or((String::new(), !self.running));
                    self.running = false;
                    self.open = Some((format!("{text}{later}"), whole));
                    return None;
                }
                let done = self.rest();
                self.running = false;
                self.open = Some((text.clone(), tool_calls.is_empty()));
                done
            }
            m if m.is_notice() => {
                self.cut |= *m == Message::notice(CUT);
                None
            }
            // What came before belongs to something else.
            _ => {
                self.cut = false;
                self.running = false;
                self.rest()
            }
        }
    }
    fn rest(&mut self) -> Option<String> {
        self.open.take().filter(|(t, whole)| *whole && !t.trim().is_empty()).map(|o| o.0)
    }
}

/// The text of the Nth last answer as it was written, or how many there are.
async fn answer(link: &Link, id: &str, n: usize, running: bool) -> Result<Result<String, usize>, RpcError> {
    let (mut answers, mut seen) = (Answers::new(running), 0);
    let mut p = json!({"session": id, "limit": PAGE});
    loop {
        let v = link.get("session.history", p.clone()).await?;
        let page = v.as_array().map(Vec::as_slice).unwrap_or_default();
        let first = page.first().map_or(Value::Null, |m| m["seq"].clone());
        let last = page.len() < PAGE || first.is_null() || first == p["before"];
        let messages = page.iter().rev().filter_map(|m| serde_json::from_value(m["message"].clone()).ok());
        let mut found: Vec<String> = messages.filter_map(|m| answers.before(&m)).collect();
        if last {
            found.extend(answers.rest());
        }
        if n <= seen + found.len() {
            return Ok(Ok(found.swap_remove(n - seen - 1)));
        }
        seen += found.len();
        if last {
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
        let words = vec![(word(1), Arc::default()), (word(2), Arc::default())];
        assert_eq!(with_words("See [Image #2] [Image", &words), "See [Image #2] [Image\n\n[Image #1]");
        assert_eq!(with_words("", &vec![]), "");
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

    #[test]
    fn answers_are_what_ends_a_turn() {
        let call = |t: &str| {
            let v = json!({"role": "assistant", "text": t, "tool_calls": [{"id": "1", "name": "x", "arguments": {}}]});
            serde_json::from_value::<Message>(v).unwrap()
        };
        let result =
            || serde_json::from_value(json!({"role": "tool", "call_id": "1", "name": "x", "content": ""})).unwrap();
        let (say, ask, cut) = (Message::assistant, Message::user, || Message::notice(CUT));
        let all = |running: bool, m: Vec<Message>| {
            let mut a = Answers::new(running);
            let mut v: Vec<String> = m.iter().rev().filter_map(|m| a.before(m)).collect();
            v.extend(a.rest());
            v
        };
        let mut m = vec![ask("a"), say("one"), ask("b"), call("I look."), result(), say("two")];
        assert_eq!(all(false, m.clone()), ["two", "one"]);
        // While the work goes on, only what is complete.
        m.extend([ask("c"), call("Again."), result()]);
        assert_eq!(all(true, m.clone()), ["two", "one"]);
        m.extend([say("thr"), cut()]);
        assert_eq!(all(true, m.clone()), ["two", "one"]);
        assert_eq!(all(false, m.clone()), ["thr", "two", "one"], "stopped there");
        // A picture may be put in between, and one part may be empty.
        m.extend([Message::notice("a picture"), cut(), say("ee"), cut(), say(" and more")]);
        assert_eq!(all(false, m.clone()), ["three and more", "two", "one"]);
        // What was cut turns out to be a remark.
        m.extend([ask("d"), say("I wri"), cut(), call("te."), result(), say("four")]);
        assert_eq!(all(false, m), ["four", "three and more", "two", "one"]);
        assert_eq!(all(false, vec![say("x"), cut(), ask("e"), say("y")]), ["y", "x"], "another prompt");
    }

    #[test]
    fn a_word_means_the_picture_it_was_written_with() {
        let mut p = Pictures::default();
        let history = [("see [Image #7]".to_string(), vec![]), ("see [Image #2]".into(), vec![word(2)])];
        p.begin(&json!(1), &history);
        assert_eq!(p.last, 2, "numbers of other conversations do not count");
        p.list = vec![(word(3), Arc::new(vec![3])), (word(4), Arc::new(vec![4]))];
        p.done("see [Image #3]", 2);
        let words = |g: &Given| g.iter().map(|g| g.0.clone()).collect::<Vec<_>>();
        assert_eq!((words(&p.out), words(&p.list)), (vec![word(3)], vec![]));
        p.recall(&[word(3)]);
        assert_eq!(words(&p.list), [word(3)]);
        // The same text from another conversation, sent as it was.
        p.list.clear();
        p.done("see [Image #3]", 3);
        assert_eq!((&p.ours[&2], &p.ours[&3]), (&vec![word(3)], &vec![]));
        // Not without end.
        for n in 5..12 {
            p.list = vec![(word(n), Arc::new(vec![0; TOGETHER]))];
            p.done("", n);
        }
        assert_eq!(words(&p.sent), [word(8), word(9), word(10), word(11)]);
        let l = history_line("a [Image #1]", "s", &[word(1)]);
        assert_eq!(l, json!({"text": "a [Image #1]", "session": "s", "images": [word(1)]}).to_string());
        assert_eq!(history_line("b [Image #1]", "s", &[]), "\"b [Image #1]\"");
    }
}
