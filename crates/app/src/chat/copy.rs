//! `/copy`, and pictures from the clipboard in the input.
use super::transcript::{say, warn};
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
use healix_tui::editor::{Attached, Text};
use serde_json::{Value, json};
use std::sync::Arc;

/// Bytes of the pictures of one prompt. In Base64 a request takes a little
/// more than this.
const TOGETHER: usize = 11_000_000;
/// Messages in one answer of the daemon. Results of tools may be long.
const PAGE: usize = 50;

/// Bytes of pictures that are kept for prompts that are taken from the history
/// again.
const KEPT: usize = 4 * TOGETHER;

/// The word for a picture, and its bytes.
pub type Given = Vec<(String, Arc<Vec<u8>>)>;

/// The content of pictures. What a word in a text means is kept with that text
/// ([`Text`]), under the beginning of the hash. Without one it is still being
/// read.
#[derive(Default)]
pub struct Pictures {
    /// Used last at the end.
    kept: Vec<(String, Arc<Vec<u8>>)>,
    /// Of what was sent last.
    out: Given,
    /// The highest number that was used in this conversation.
    last: usize,
    /// The word whose content is still being read.
    reading: Option<(String, tokio::task::JoinHandle<()>)>,
    /// Enter was the last key while it was read: send the prompt with it.
    pub(super) send: bool,
    /// The word whose picture came last.
    latest: Option<String>,
    /// What the person was told about: a word in it has no picture.
    told: String,
}

impl Pictures {
    /// Start with what the daemon knows and with the history as it is now.
    pub fn begin(&mut self, last: &Value, history: &[Text]) {
        self.seen(last.as_u64().unwrap_or(0) as usize);
        for a in history.iter().flat_map(|t| &t.with) {
            self.seen(image_numbers(&a.word).max().unwrap_or(0));
        }
    }
    /// A number that somebody has used.
    fn seen(&mut self, n: usize) {
        self.last = self.last.max(n);
    }
    /// Keep a picture, or note that it is used again.
    fn keep(&mut self, id: String, b: Arc<Vec<u8>>) {
        self.kept.retain(|k| k.0 != id);
        self.kept.push((id, b));
        while self.kept.iter().map(|k| k.1.len()).sum::<usize>() > KEPT {
            self.kept.remove(0);
        }
    }
    /// Restore the exact bytes that were in flight even if later pastes
    /// displaced them from the history cache.
    pub(super) fn recover(&mut self, images: Given) -> Vec<Attached> {
        images
            .into_iter()
            .map(|(word, b)| {
                let id = healix_core::sha256_hex(b.as_slice())[..16].to_string();
                self.keep(id.clone(), b);
                Attached { word, id }
            })
            .collect()
    }
    /// The pictures that words in this text stand for.
    fn of(&self, s: &str, with: &[Attached]) -> Given {
        let bytes = |a: &Attached| self.kept.iter().find(|k| k.0 == a.id).map(|k| (a.word.clone(), k.1.clone()));
        with.iter().filter(|a| s.contains(&a.word)).filter_map(bytes).collect()
    }
    /// A text goes to where it was meant for.
    fn done(&mut self, s: &str, with: &[Attached]) {
        self.out = self.of(s, with);
        for a in with {
            if let Some(k) = self.kept.iter().find(|k| k.0 == a.id).cloned() {
                self.keep(k.0, k.1);
            }
        }
        self.told.clear();
        self.seen(image_numbers(s).max().unwrap_or(0));
    }
}

fn weight(g: &Given) -> usize {
    g.iter().map(|p| p.1.len()).sum()
}

fn word(n: usize) -> String {
    format!("{IMAGE}{n}]")
}

/// Entered text of earlier times. For texts with pictures the file says where
/// they were written and which ones they were.
pub fn history(app: &App, session: &str) -> Vec<Text> {
    super::input_history::load(app, session).unwrap_or_default().0
}
#[cfg(test)]
fn from_line(l: &str, session: &str) -> Option<Text> {
    from_value(serde_json::from_str(l).ok()?, session)
}
pub(super) fn from_value(v: Value, session: &str) -> Option<Text> {
    let v = match v {
        Value::String(s) => return Some(s.as_str().into()),
        v => v,
    };
    let ours = v["session"] == session;
    let with = if ours { serde_json::from_value(v["images"].clone()).unwrap_or_default() } else { vec![] };
    Some(Text { with, ..v["text"].as_str()?.into() })
}
/// A line of that file.
pub fn to_line(s: &str, session: &str, with: &[Attached]) -> String {
    let with: Vec<&Attached> = with.iter().filter(|a| s.contains(&a.word)).collect();
    if with.is_empty() { json!(s) } else { json!({"text": s, "session": session, "images": with}) }.to_string()
}

/// A prompt of this conversation as it was entered, perhaps with a command.
pub fn entered(app: &App, session: &str, prompt: String) -> Text {
    let same = |t: &Text| t.text == prompt || t.text.starts_with('/') && t.text.ends_with(&prompt);
    let with = history(app, session).into_iter().rev().find(same).map(|t| t.with).unwrap_or_default();
    Text { with, ..prompt.as_str().into() }
}

/// Why a request failed.
pub fn why(lang: Lang, e: &RpcError) -> String {
    match e.code {
        code::UNSENT => lang.tf("clip.unsent", &[("mb", e.data["mb"].as_str().unwrap_or("?"))]),
        _ => view::clean(&e.text(view::screen())),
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
        Some(c) => matches!(c, "queue" | "now" | "background" | "bg" | "branch" | "side" | "plan") || own(c),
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
        self.editor.with.iter().any(|a| a.id.is_empty() && self.editor.buf.contains(&a.word))
    }
    /// Forget what no word stands for any more, and stop reading if it was that.
    pub(super) fn tidy(&mut self) {
        let text = self.unpaste(&self.editor.buf);
        self.editor.with.retain(|a| text.contains(&a.word));
        for s in self.waiting() {
            s.with.retain(|a| s.text.contains(&a.word));
        }
        let aside = self.stash.iter().chain(&self.asking_switch);
        let mut open = self.editor.with.iter().chain(aside.flat_map(|s| &s.with));
        if self.is_reading() && !open.any(|a| a.id.is_empty()) {
            self.stop_reading();
        }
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
        self.editor.with.push(Attached { word: name.clone(), id: String::new() });
        self.menu = None;
        let (tx, scrub, w) = (self.tx.clone(), scrub(self.app), name.clone());
        let work = tokio::spawn(async move {
            let _ = tx.send(Msg::Clipboard(w, clipboard::paste(MAX_BYTES, &scrub).await));
        });
        p.reading = Some((name, work));
    }

    /// Whether the prompt that was sent before its picture was there can go now.
    /// A text from the clipboard is seen first.
    pub(super) fn is_ready(&mut self) -> bool {
        let send = std::mem::take(&mut self.pictures.send);
        send && !self.choosing()
            && self.pictures.reading.is_none()
            && self.pictures.latest.take().is_some_and(|w| self.editor.buf.contains(&w))
    }

    /// The content for a word, unless that was deleted meanwhile.
    pub(super) fn clipboard_read(&mut self, name: String, r: Result<Content, Problem>) {
        if self.pictures.reading.as_ref().is_none_or(|r| r.0 != name) {
            return;
        }
        (self.pictures.reading, self.pictures.latest) = (None, None);
        let lang = self.app.lang;
        let problem = match r {
            Ok(Content::Text(t)) => return self.swap(&name, &t),
            Ok(Content::Picture(b)) => match Picture::new(b.clone()) {
                Ok(Some(_)) if !self.can("images") => {
                    lang.tf("update.daemon_old", &[("program", healix_core::brand::BIN_NAME)])
                }
                Ok(Some(_)) => {
                    let aside = self.stash.iter_mut().chain(&mut self.asking_switch).map(|s| (&s.text, &mut s.with));
                    let here = Some((&self.editor.buf, &mut self.editor.with));
                    let open = |a: &Attached| a.word == name && a.id.is_empty();
                    let place = here.into_iter().chain(aside).find(|p| p.1.iter().any(open));
                    let Some((text, with)) = place else { return };
                    if weight(&self.pictures.of(text, with)) + b.len() <= TOGETHER {
                        let id = healix_core::sha256_hex(&b)[..16].to_string();
                        with.iter_mut().filter(|a| open(a)).for_each(|a| a.id = id.clone());
                        self.pictures.latest = Some(name);
                        return self.pictures.keep(id, Arc::new(b));
                    }
                    lang.t("clip.together")
                }
                Ok(None) => clip::problem(lang, &Problem::Kind),
                Err(p) => lang.tf(&format!("image.{}", p.code()), &[("detail", p.detail())]),
            },
            Err(Problem::Large) => lang.t("image.bytes"),
            Err(p) => clip::problem(lang, &p),
        };
        self.swap(&name, "");
        self.print(yellow(&view::clean(&problem)));
    }

    /// Put a text in place of the word that is being read for, as if it had been
    /// pasted there.
    fn swap(&mut self, name: &str, with: &str) {
        let open = |a: &Attached| a.word == name && a.id.is_empty();
        if self.editor.with.iter().any(open) {
            self.editor.with.retain(|a| !open(a));
            let Some(at) = self.editor.buf.find(name) else { return };
            let (cursor, end) = (self.editor.pos, at + name.len());
            self.editor.cut(at, end);
            if !with.is_empty() {
                self.paste(with);
            }
            if cursor < end {
                self.editor.pos = if cursor <= at { cursor } else { self.editor.pos };
            } else {
                self.editor.pos += cursor - end;
            }
            return;
        }
        // A request came in between and took the input, or the history is shown.
        for t in self.stash.iter_mut().chain(&mut self.asking_switch).chain(self.editor.kept()) {
            if t.with.iter().any(open) {
                t.with.retain(|a| !open(a));
                (t.text, t.typed) = (t.text.replace(name, &view::clean(with)), Default::default());
            }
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
        let mut words = self.pastes.iter().map(|w| &w.0).chain(self.editor.with.iter().map(|a| &a.word));
        let back = k.code == KeyCode::Backspace;
        let found = words.find(|w| if back { left.ends_with(w.as_str()) } else { right.starts_with(w.as_str()) });
        let Some(name) = found.cloned() else { return false };
        let at = if back { self.editor.pos - name.len() } else { self.editor.pos };
        self.editor.cut(at, at + name.len());
        true
    }

    pub(super) fn done_with(&mut self, s: &str, with: &[Attached]) {
        self.pictures.done(s, with);
    }
    pub(super) fn others_wrote(&mut self, s: &str) {
        self.pictures.seen(image_numbers(s).max().unwrap_or(0));
    }

    /// Pictures of the command that is being sent, for the prompt that it
    /// stands for.
    pub(super) fn given(&self) -> Given {
        self.pictures.out.clone()
    }
    pub(super) fn give(&mut self, g: Given) {
        self.pictures.out = g;
    }
    /// Whether the pictures in a text can go where it goes, saying so if not.
    pub(super) fn may_send(&mut self, s: &str, with: &[Attached]) -> bool {
        let given = self.pictures.of(s, with);
        let n = weight(&given);
        let own = |c: &str| self.commands.iter().any(|w| w.0 == c);
        let key = match () {
            _ if self.question.is_none() && takes_pictures(s, own) && self.pictures.told != s => {
                match image_numbers(s).map(word).find(|w| given.iter().all(|p| p.0 != *w)) {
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
                Err(e) => Msg::Print(red(&view::clean(&e.text(view::screen())))),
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
        warn(red(&view::clean(&view::error(&e))));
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
    let Picked::These(i) = wait(|| choose("", &t("copy.title"), &t("init.keys"), &mut items))? else { return Ok(()) };
    let (what, label) = match i[0] {
        0 => (answer, app.lang.tf("copy.answer", &[("n", &answer.lines().count().to_string())])),
        n => (blocks[n - 1].1.as_str(), items[n].label.clone()),
    };
    let r = clipboard::copy(what, &scrub(app)).await;
    clip::finish(&r);
    let m = clip::told(app.lang, &r, &label);
    say(if r.is_ok() { dim(&m) } else { yellow(&m) });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input_fixture() -> (tempfile::TempDir, App, std::fs::File) {
        let dir = tempfile::tempdir().unwrap();
        let app = App {
            global: Default::default(),
            config: Default::default(),
            lang: Lang::En,
            paths: healix_core::Paths::under(dir.path()),
        };
        let file = healix_platform::sys::private_log(&app.paths.data_dir, "history.txt".as_ref(), true).unwrap();
        (dir, app, file)
    }

    #[test]
    fn input_history_keeps_a_bounded_tail() {
        use std::io::Write;
        let (_dir, app, mut file) = input_fixture();
        for i in 0..1020 {
            writeln!(file, "{}", json!(i.to_string())).unwrap();
        }
        let got = history(&app, "a");
        assert_eq!(got.len(), 1000);
        assert_eq!(got[0].text, "20");
    }

    #[test]
    fn input_history_bad_bytes_do_not_hide_neighbors_or_recall_an_unfinished_write() {
        use std::io::Write;
        let (_dir, app, mut file) = input_fixture();
        file.write_all(
            br#""before"
"#,
        )
        .unwrap();
        file.write_all(b"\xff\n{\n").unwrap();
        file.write_all(
            br#""after"
"unfinished""#,
        )
        .unwrap();
        let got = history(&app, "a");
        assert_eq!(got.iter().map(|t| &*t.text).collect::<Vec<_>>(), ["before", "after"]);
    }

    #[test]
    fn input_history_scope_prefix_and_off_apply_to_reads_and_writes() {
        use super::super::input_history::{load, save};
        use healix_core::config::HistoryScope;
        let (_dir, mut app, file) = input_fixture();
        drop(file);
        save(&app, "a", "shared", &[]).unwrap();
        Arc::make_mut(&mut app.config).execution.input_history =
            serde_json::from_value(json!({"scope":"session","exclude_prefixes":["private "]})).unwrap();
        save(&app, "a", "private word", &[]).unwrap();
        save(&app, "a", "one", &[]).unwrap();
        assert_eq!(history(&app, "a"), ["one".into()]);
        assert!(history(&app, "b").is_empty());
        let c = &mut Arc::make_mut(&mut app.config).execution.input_history;
        c.scope = HistoryScope::Shared;
        c.exclude_prefixes.push("shared".into());
        assert!(history(&app, "b").is_empty());
        assert_eq!(load(&app, "a").unwrap().0, ["one".into()]);
        Arc::make_mut(&mut app.config).execution.input_history.scope = HistoryScope::Off;
        save(&app, "a", "never", &[]).unwrap();
        assert!(history(&app, "a").is_empty());
        let data = std::fs::read_to_string(app.paths.history()).unwrap();
        assert!(!data.contains("private word") && !data.contains("never"));
    }

    #[test]
    fn input_history_concurrent_appends_and_replacements_keep_complete_rows() {
        use super::super::input_history::{load, save};
        for retain in [None, Some(8)] {
            let (_dir, mut app, file) = input_fixture();
            drop(file);
            Arc::make_mut(&mut app.config).execution.input_history.retain_entries = retain;
            std::thread::scope(|scope| {
                for i in 0..8 {
                    let app = &app;
                    scope.spawn(move || save(app, "a", &format!("row {i}"), &[]).unwrap());
                }
            });
            let (rows, bad) = load(&app, "a").unwrap();
            assert_eq!(bad, 0);
            for i in 0..8 {
                assert!(rows.iter().any(|t| t.text == format!("row {i}")));
            }
            save(&app, "a", "latest", &[]).unwrap();
            let data = std::fs::read_to_string(app.paths.history()).unwrap();
            assert_eq!(data.lines().count(), retain.unwrap_or(9));
            assert_eq!(history(&app, "a").last().unwrap().text, "latest");
        }
    }

    #[test]
    fn input_history_byte_cap_and_torn_tail_are_independent() {
        use super::super::input_history::{load, save};
        use std::io::Write;
        let (_dir, app, mut file) = input_fixture();
        writeln!(file, "{}", json!("x".repeat(4 * 1024 * 1024))).unwrap();
        file.write_all(b"\"recent\"\n\"partial\"").unwrap();
        drop(file);
        save(&app, "a", "latest", &[]).unwrap();
        let (rows, bad) = load(&app, "a").unwrap();
        assert_eq!(bad, 1);
        assert_eq!(rows, ["recent".into(), "latest".into()]);
    }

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
        for s in ["see [Image #1]", "/queue x", "/now x", "/plan x", "/mine x", "/etc/hosts is wrong"] {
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
        let with = |n: usize, id: &str| Attached { word: word(n), id: id.into() };
        let line = to_line("see [Image #2]", "s", &[with(2, "a"), with(3, "b")]);
        assert_eq!(from_line(&line, "s").unwrap(), Text { with: vec![with(2, "a")], .."see [Image #2]".into() });
        assert_eq!(from_line(&line, "other").unwrap(), "see [Image #2]".into());
        assert_eq!(to_line("b [Image #1]", "s", &[]), "\"b [Image #1]\"");

        let mut p = Pictures::default();
        p.begin(&json!(1), &["see [Image #7]".into(), from_line(&line, "s").unwrap()]);
        assert_eq!(p.last, 2, "numbers of other conversations do not count");
        let words = |g: &Given| g.iter().map(|g| g.0.clone()).collect::<Vec<_>>();
        p.keep("a".into(), Arc::new(vec![1]));
        assert_eq!(words(&p.of("see [Image #2]", &[with(2, "a")])), [word(2)]);
        // Another terminal has used the number, too.
        assert!(p.of("see [Image #2]", &[with(2, "c")]).is_empty());
        // Not without end, and the one that is used again stays.
        for n in 0..5 {
            p.keep(n.to_string(), Arc::new(vec![0; TOGETHER - 1]));
            p.done("[Image #2]", &[with(2, "a")]);
        }
        let ids: Vec<&str> = p.kept.iter().map(|k| k.0.as_str()).collect();
        assert_eq!(ids, ["1", "2", "3", "4", "a"]);
    }
}
