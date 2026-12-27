//! The text of a file, and how it is stored: encoding, byte order mark and line
//! ends. A change of the text keeps all three, or does not happen.
use anyhow::{Context, Result, bail};
use healix_core::redact::MASK;
use healix_core::sha256_hex;
use healix_core::text::{self, Encoding};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Larger files are for programs that do not take all of them in.
const MAX_READ: u64 = 32 * 1024 * 1024;

fn legacy() -> Option<&'static Encoding> {
    healix_platform::sys::legacy_encoding_label().or(Some("euc-kr")).and_then(text::encoding)
}

/// Decode a file, refusing binary content.
pub(crate) fn decode(b: &[u8], p: &Path) -> Result<String> {
    if Encoding::for_bom(b).is_none() && b.iter().take(8000).any(|b| *b == 0) {
        bail!("{} is a binary file ({} bytes)", p.display(), b.len());
    }
    Ok(text::decode(b, "auto", legacy()))
}

fn bytes(p: &Path) -> Result<Vec<u8>> {
    let m = p.metadata().with_context(|| p.display().to_string())?;
    if m.is_dir() {
        bail!("{} is a directory; use list_directory", p.display());
    }
    if m.len() > MAX_READ {
        bail!("{} is {} MiB; use grep, or exec with head/tail", p.display(), m.len() / 1024 / 1024);
    }
    std::fs::read(p).with_context(|| p.display().to_string())
}

/// Only the text, for those that do not change it.
pub(crate) fn load(p: &Path) -> Result<String> {
    decode(&bytes(p)?, p)
}

#[derive(Clone, Copy)]
struct Form {
    encoding: &'static Encoding,
    bom: bool,
}

pub(crate) struct Body {
    pub text: String,
    /// `None` if the text does not say all that the bytes do.
    form: Option<Form>,
}
impl Body {
    pub fn load(p: &Path) -> Result<Self> {
        let b = bytes(p)?;
        let text = decode(&b, p)?;
        let form = match Encoding::for_bom(&b) {
            Some((encoding, _)) => Some(Form { encoding, bom: true }),
            None if std::str::from_utf8(&b).is_ok() => {
                text::encoding("utf-8").map(|e| Form { encoding: e, bom: false })
            }
            None => legacy().map(|encoding| Form { encoding, bom: false }),
        };
        Ok(Self { form: form.filter(|f| f.encode(&text).is_ok_and(|e| e == b)), text })
    }

    /// The new content as it is stored, or why it cannot be.
    pub fn encode(&self, new: &str, p: &Path) -> Result<Vec<u8>> {
        let Some(form) = self.form else {
            bail!(
                "{} holds bytes that are no text in an encoding known here, so changing it as text would damage it. \
                 It was not changed. Use a program that keeps such bytes, or ask the person which encoding it has.",
                p.display()
            );
        };
        let name = form.encoding.name();
        let out = form.encode(new).map_err(|c| {
            anyhow::anyhow!(
                "{} is stored as {name}, which does not have the character {c:?}. It was not changed. Do without \
                 that character, or ask the person whether the file may become UTF-8.",
                p.display()
            )
        })?;
        // Few characters can look like another encoding.
        if decode(&out, p).ok().as_deref() != Some(new) {
            bail!("{} would not be recognized as {name} any more with this content. It was not changed.", p.display());
        }
        Ok(out)
    }

    /// What is unusual about how it is stored, for the model.
    pub fn about(&self) -> String {
        let Some(f) = self.form else {
            return "some bytes are no text in an encoding known here, so write and edit refuse this file".into();
        };
        match (f.encoding.name(), f.bom) {
            ("UTF-8", false) => String::new(),
            (n, _) => format!(
                "stored as {n}{}, which write and edit keep",
                if f.bom { " with a byte order mark" } else { "" }
            ),
        }
    }

    /// Whether most lines end in CRLF.
    fn crlf(&self) -> bool {
        self.text.matches("\r\n").count() * 2 > self.text.matches('\n').count()
    }

    /// Whole new content with the line ends of this file. Models write LF;
    /// whoever writes CRLF means it.
    pub fn fit(&self, new: &str) -> String {
        if self.crlf() && !new.contains("\r\n") { new.replace('\n', "\r\n") } else { new.into() }
    }

    /// `old` and `new` of an edit as they fit this file.
    pub fn line_ends(&self, old: &str, new: &str) -> (String, String) {
        let as_is = (old.to_string(), new.to_string());
        if self.text.contains(old) {
            // The place itself says how its lines end, or else the file.
            return if old.contains('\n') { as_is } else { (as_is.0, self.fit(new)) };
        }
        let crlf = |s: &str| if s.contains("\r\n") { s.to_string() } else { s.replace('\n', "\r\n") };
        let lf = |s: &str| s.replace("\r\n", "\n");
        [(crlf(old), crlf(new)), (lf(old), lf(new))].into_iter().find(|(o, _)| self.text.contains(o)).unwrap_or(as_is)
    }
}

impl Form {
    /// The bytes, or the first character that this encoding does not have.
    fn encode(self, s: &str) -> Result<Vec<u8>, char> {
        let name = self.encoding.name();
        let mark: &[u8] = match name {
            _ if !self.bom => &[],
            "UTF-8" => b"\xef\xbb\xbf",
            "UTF-16LE" => b"\xff\xfe",
            "UTF-16BE" => b"\xfe\xff",
            _ => &[],
        };
        // The library writes UTF-8 instead of UTF-16.
        let body = match name {
            "UTF-8" => s.as_bytes().to_vec(),
            "UTF-16LE" => s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            "UTF-16BE" => s.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            _ => {
                let (b, _, missing) = self.encoding.encode(s);
                if missing {
                    let lacks = |c: &char| self.encoding.encode(c.encode_utf8(&mut [0; 4])).2;
                    return Err(s.chars().find(lacks).unwrap_or('?'));
                }
                b.into_owned()
            }
        };
        Ok([mark, &body].concat())
    }
}

/// The mark for hidden text in a result is not what the file holds. Refuse to
/// write one that was not there.
pub(crate) fn keeps_secrets(old: &str, new: &str) -> Result<()> {
    // By line, as another line of the file may well have the mark.
    let had: std::collections::HashSet<&str> = old.lines().filter(|l| l.contains(MASK)).map(str::trim).collect();
    if new.lines().any(|l| l.contains(MASK) && !had.contains(l.trim())) {
        bail!(
            "Nothing was written: the new text has {MASK} where the file has something else. That mark stands for a \
             value that was hidden from you, so writing it would destroy the value. Change only the text around \
             such lines with edit, and leave them out of `old` and `new`."
        );
    }
    Ok(())
}

/// What the model has seen of a file in one state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Seen {
    /// Of the text.
    hash: String,
    /// First and last line of what was shown, in order and apart.
    parts: Vec<(usize, usize)>,
    total: usize,
    /// When, in milliseconds.
    #[serde(default)]
    at: u64,
}
impl Seen {
    pub fn whole(hash: String) -> Self {
        Self { hash, at: millis(), ..Default::default() }
    }
    /// Of a file that has other lines now than those that were shown.
    pub fn partly(hash: String, total: usize) -> Self {
        Self { hash, parts: vec![], total, at: millis() }
    }
    pub fn is(&self, text: &str) -> bool {
        self.hash == sha256_hex(text)
    }
    /// The lines that were not shown.
    pub fn missing(&self) -> Vec<(usize, usize)> {
        let mut at = 1;
        let mut out = vec![];
        for &(a, b) in self.parts.iter().chain([&(self.total + 1, self.total)]) {
            if a > at {
                out.push((at, a - 1));
            }
            at = b + 1;
        }
        out
    }
    fn add(&mut self, part: (usize, usize)) {
        self.at = millis();
        self.parts.push(part);
        self.parts.sort_unstable();
        let mut out: Vec<(usize, usize)> = vec![];
        for &(a, b) in &self.parts {
            match out.last_mut() {
                Some(l) if a <= l.1 + 1 => l.1 = l.1.max(b),
                _ => out.push((a, b)),
            }
        }
        self.parts = out;
    }
}

fn millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// More files are not kept over a restart. It is stored with every step.
const MAX_KEPT: usize = 500;
/// Of a file that was read in more pieces nothing is kept.
const MAX_PARTS: usize = 50;

/// What a session has seen, for the process that continues it. The content is
/// compared again then, so nothing that changed meanwhile is overwritten.
pub(crate) fn stored(seen: &HashMap<PathBuf, Seen>) -> Value {
    let some = seen.iter().filter(|(_, s)| s.parts.len() <= MAX_PARTS);
    let mut all: Vec<_> = some.filter_map(|(p, s)| Some((p.to_str()?, s))).collect();
    all.sort_unstable_by_key(|(p, s)| (std::cmp::Reverse(s.at), *p));
    all.truncate(MAX_KEPT);
    json!(all.into_iter().collect::<BTreeMap<_, _>>())
}

/// Lines of a file as a result shows them. How many of them there is room for
/// is only known when the result is stored.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub path: std::path::PathBuf,
    pub hash: String,
    pub total: usize,
    /// The first and the last line asked for.
    pub lines: (usize, usize),
    /// Lines of which the middle is left out.
    pub cut: Vec<usize>,
    pub about: String,
}
impl Page {
    /// As much of `text` as fits, up to the end of a line.
    pub fn fit(&self, text: &str, max: usize) -> String {
        let end = text::floor_boundary(text, max);
        match text[..end].rfind('\n') {
            Some(i) => text[..=i].into(),
            None => text::truncate_middle(text.lines().next().unwrap_or(""), max).0 + "\n",
        }
    }

    /// The part that `text` shows and a remark how to go on. `all`: nothing was
    /// left out to make it fit.
    pub fn note(&self, text: &str, all: bool) -> ((usize, usize), String) {
        let number = |l: &str| l.split_once('\t')?.0.trim().parse::<usize>().ok();
        let (first, asked) = self.lines;
        let last = if all { asked } else { text.lines().rev().find_map(number).unwrap_or(first).min(asked) };
        let mut out = String::new();
        if last < self.total {
            out = format!("[lines {first}-{last} of {}; continue with offset={}]", self.total, last + 1);
        }
        let cut: Vec<String> = self.cut.iter().filter(|n| **n <= last).take(5).map(|n| format!("line {n}")).collect();
        if !cut.is_empty() {
            out.push_str(&format!("[the middle of {} is left out, as they are long]", cut.join(", ")));
        }
        if !self.about.is_empty() {
            out.push_str(&format!("[{}]", self.about));
        }
        ((first, last), out)
    }

    /// Remember what was shown, together with earlier parts of the same state.
    pub fn seen(&self, before: Option<&Seen>, (first, last): (usize, usize)) -> Seen {
        let new = || Seen::partly(self.hash.clone(), self.total);
        let mut s = before.filter(|s| s.hash == self.hash).cloned().unwrap_or_else(new);
        let mut from = first;
        for &n in self.cut.iter().filter(|n| (first..=last).contains(*n)) {
            if n > from {
                s.add((from, n - 1));
            }
            from = n + 1;
        }
        if last >= from {
            s.add((from, last));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_files_are_kept() {
        let at = |at| Seen { at, ..Seen::whole("h".into()) };
        let mut seen: HashMap<_, _> = (0..600).map(|n| (PathBuf::from(format!("/{n:03}")), at(n))).collect();
        let parts = (0..60).map(|n| (n * 2 + 1, n * 2 + 1)).collect();
        seen.insert("/pieces".into(), Seen { parts, ..at(1000) });
        let kept = stored(&seen);
        assert_eq!(kept.as_object().unwrap().len(), MAX_KEPT);
        assert!(kept["/599"].is_object() && kept["/099"].is_null() && kept["/pieces"].is_null());
    }
}
