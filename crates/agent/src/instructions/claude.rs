//! Conditional rules use the same persisted notices as instructions in a
//! subdirectory. The leading dot distinguishes their keys from real directories.
use super::*;
use crate::skills::front_matter;
use globset::{GlobBuilder, GlobSetBuilder};

pub(super) const PREFIX: &str = "./rules/";
pub(super) fn own() -> Option<PathBuf> {
    healix_core::foreign::Places::here().map(|p| p.claude)
}

pub(super) enum Rule<'a> {
    Initial,
    Probe(&'a [PathBuf], &'a mut Option<String>),
    Active(&'a str),
}

impl Rule<'_> {
    pub(super) fn apply(self, raw: String) -> Option<String> {
        let (fields, body) = front_matter(&raw).ok().flatten().unwrap_or((Default::default(), raw));
        let Some(paths) = fields.get("paths") else { return matches!(self, Self::Initial).then_some(body) };
        let patterns = paths.join(",");
        if patterns.len() > ONE {
            return None;
        }
        match self {
            Self::Initial => None,
            Self::Probe(files, key) => {
                if matches_any(&patterns, files) {
                    *key = Some(sha256_hex(&patterns));
                }
                None
            }
            Self::Active(hash) => (hash == sha256_hex(&patterns)).then_some(body),
        }
    }
}

fn matches_any(patterns: &str, files: &[PathBuf]) -> bool {
    let mut depth = 0usize;
    patterns
        .split(|c| {
            match c {
                '{' | '[' => depth += 1,
                '}' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
            c == ',' && depth == 0
        })
        .take(MAX_NAMES)
        .any(|p| {
            let p = p.trim().trim_matches(['\'', '"']);
            let name_only = !p.contains('/');
            let Ok(glob) =
                GlobBuilder::new(p.trim_start_matches('/')).literal_separator(true).backslash_escape(true).build()
            else {
                return false;
            };
            let Ok(matcher) = GlobSetBuilder::new().add(glob).build() else { return false };
            files.iter().any(|f| {
                if name_only { f.file_name().is_some_and(|n| matcher.is_match(n)) } else { matcher.is_match(f) }
            })
        })
}

fn real_directory(dir: &Path) -> bool {
    dir.symlink_metadata().is_ok_and(|m| m.is_dir() && !m.is_symlink())
}

// Bound directory traversal as well as the number of files actually loaded.
fn files(config: &Path) -> Vec<PathBuf> {
    if names_host(&config.to_string_lossy()) || !real_directory(config) {
        return vec![];
    }
    let mut dirs = vec![config.join("rules")];
    let mut paths = vec![];
    let mut left = MAX_NAMED;
    while let Some(dir) = dirs.pop() {
        if left == 0 || !real_directory(&dir) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.take(left).flatten() {
            left -= 1;
            let p = entry.path();
            if real_directory(&p) {
                dirs.push(p)
            } else if p.extension().is_some_and(|e| e == "md") {
                paths.push(p)
            }
        }
    }
    paths.sort();
    paths
}

impl Reader<'_> {
    pub(super) fn rules(&mut self, config: &Path, limit: Option<&Path>) {
        for p in files(config) {
            if self.full() {
                self.more += 1;
                continue;
            }
            if limit.is_none() && !normalize(&p).starts_with(normalize(config)) {
                continue;
            }
            self.inspect(&p, None, 0, limit, Some(Rule::Initial));
        }
    }
}

pub(super) fn matching(
    rt: &Runtime,
    workspace: &Path,
    root: &Path,
    ws: &Path,
    used: &[String],
    dirs: &[String],
) -> Vec<String> {
    let targets: Vec<_> = used.iter().map(|p| normalize(&crate::tool::resolve(workspace, p))).collect();
    let mut out = vec![];
    let mut scan = |config: PathBuf, base: &Path, personal: bool| {
        let names: Vec<_> = targets.iter().filter_map(|p| p.strip_prefix(base).ok().map(PathBuf::from)).collect();
        if names.is_empty() {
            return;
        }
        let mut reader = Reader::new(rt, workspace, if personal { "person" } else { "below" }, BELOW);
        let limit = (!personal).then(|| within(root, base));
        let (scope, origin) = if personal { ("own", config.as_path()) } else { ("project", root) };
        for p in files(&config) {
            if out.len() >= MAX_FILES || reader.full() {
                break;
            }
            let Some(name) = p.strip_prefix(origin).ok().and_then(usable) else { continue };
            if personal && !normalize(&p).starts_with(normalize(&config)) {
                continue;
            }
            let mut key = None;
            reader.inspect(&p, None, 0, limit.as_deref(), Some(Rule::Probe(&names, &mut key)));
            if let Some(hash) = key {
                out.push(format!("{PREFIX}{scope}/{hash}/{name}"));
            }
        }
    };
    if let Some(config) = own() {
        scan(config, ws, true)
    }
    for d in ws.ancestors().take_while(|d| d.starts_with(root)) {
        scan(d.join(".claude"), d, false);
    }
    for name in dirs {
        let d = root.join(name);
        scan(d.join(".claude"), &d, false);
    }
    out
}

pub(super) fn known(rt: &Runtime, workspace: &Path, key: &str) -> Option<(String, Vec<File>)> {
    let (scope, tail) = key.split_once('/')?;
    let (hash, name) = tail.split_once('/')?;
    if name.contains(['\\', ':']) || name.split('/').any(|p| matches!(p, "" | "." | "..")) || !name.ends_with(".md") {
        return None;
    }
    if !matches!(scope, "own" | "project") {
        return None;
    }
    let personal = scope == "own";
    let mut r = Reader::new(rt, workspace, if personal { "person" } else { "below" }, BELOW);
    let (file, limit) = if personal {
        let own = own()?;
        let p = own.join(name);
        if !name.starts_with("rules/") || !normalize(&p).starts_with(normalize(&own)) {
            return None;
        }
        (p, None)
    } else {
        let absolute = format!("/{name}");
        let (dir, _) = absolute.split_once("/.claude/rules/")?;
        let base = r.root().join(dir.trim_start_matches('/'));
        (r.root().join(name), Some(within(r.root(), &base)))
    };
    r.inspect(&file, None, 0, limit.as_deref(), Some(Rule::Active(hash)));
    Some(r.finish())
}
