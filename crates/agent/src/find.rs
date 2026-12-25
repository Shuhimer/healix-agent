//! Finding files by a part of their name, while somebody types it.
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};

/// A list of names is used again for this long.
const FRESH: Duration = Duration::from_secs(5);
const MAX: usize = 100_000;
const LIMIT: Duration = Duration::from_secs(2);

type Lists = HashMap<PathBuf, (Instant, Arc<Vec<String>>)>;
static LISTS: LazyLock<Mutex<Lists>> = LazyLock::new(Default::default);

/// Everything below `root` that Git would not ignore, directories with a
/// slash at the end.
fn list(root: &Path) -> Arc<Vec<String>> {
    let lists = || LISTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, l)) = lists().get(root)
        && t.elapsed() < FRESH
    {
        return l.clone();
    }
    let start = Instant::now();
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|e| e.file_name() != ".git")
        .sort_by_file_name(std::ffi::OsStr::cmp)
        .build();
    let mut all = vec![];
    for e in walk.flatten().skip(1) {
        let Some(p) = e.path().strip_prefix(root).ok().and_then(Path::to_str) else { continue };
        let end = if e.file_type().is_some_and(|t| t.is_dir()) { "/" } else { "" };
        all.push(format!("{}{end}", p.replace('\\', "/")));
        if all.len() >= MAX || start.elapsed() > LIMIT {
            break;
        }
    }
    let all = Arc::new(all);
    let mut lists = lists();
    lists.retain(|_, (t, _)| t.elapsed() < FRESH);
    lists.insert(root.into(), (Instant::now(), all.clone()));
    all
}

/// The same name in the form that people type. A disk may hold it in parts, as
/// macOS and archives made there do: `보` as `ᄇ` and `ᅩ`.
pub fn composed(name: &str) -> Cow<'_, str> {
    if name.is_ascii() || is_nfc_quick(name.chars()) == IsNormalized::Yes {
        return Cow::Borrowed(name);
    }
    Cow::Owned(name.nfc().collect())
}

/// How well `path` fits, less is better. Both are in lower case.
fn rank(path: &str, query: &str) -> Option<(u8, usize)> {
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
    let class = if query.is_empty() {
        // What is nearest first.
        return Some((path.trim_end_matches('/').matches('/').count().min(255) as u8, 0));
    } else if name == query || path.trim_end_matches('/') == query {
        0
    } else if path.starts_with(query) {
        1
    } else if name.starts_with(query) {
        2
    } else if name.contains(query) {
        3
    } else if path.contains(query) {
        4
    } else {
        let mut rest = path.chars();
        if !query.chars().all(|q| rest.any(|c| c == q)) {
            return None;
        }
        5
    };
    Some((class, path.len()))
}

/// Names as they are on the disk, those that fit best first.
pub fn find(root: &Path, query: &str, limit: usize) -> Vec<String> {
    let query = composed(query).to_lowercase();
    let all = list(root);
    let mut hits: Vec<_> = all.iter().filter_map(|p| Some((rank(&composed(p).to_lowercase(), &query)?, p))).collect();
    hits.sort();
    hits.into_iter().take(limit).map(|(_, p)| p.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_name_comes_first() {
        let d = tempfile::tempdir().unwrap();
        for f in ["src/main.rs", "src/domain.rs", "docs/main/notes.md", "target/main.o", "README.md", ".github/ci.yml"]
        {
            let p = d.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        std::fs::write(d.path().join(".gitignore"), "target\n").unwrap();
        let f = |q: &str| find(d.path(), q, 3);
        assert_eq!(f("main"), ["docs/main/", "src/main.rs", "src/domain.rs"]);
        assert_eq!(f("SRC/ma"), ["src/main.rs", "src/domain.rs"]);
        assert_eq!(f("rdme"), ["README.md"]);
        assert_eq!(find(d.path(), "", 9)[..3], [".github/", ".gitignore", "README.md"]);
        assert!(f("target").is_empty() && f("zzz").is_empty());
    }

    #[test]
    fn a_name_in_parts_is_the_same_name() {
        let d = tempfile::tempdir().unwrap();
        let (whole, parts) = ("보고서.txt", "\u{1107}\u{1169}\u{1100}\u{1169}\u{1109}\u{1165}.txt");
        assert_eq!((composed(parts), composed(whole)), (whole.into(), whole.into()));
        std::fs::write(d.path().join(parts), "").unwrap();
        // A disk may have its own idea of the form.
        let there = std::fs::read_dir(d.path()).unwrap().next().unwrap().unwrap().file_name().into_string().unwrap();
        for q in ["보고", "보고서.txt", &parts[..12], "보txt"] {
            assert_eq!(find(d.path(), q, 3), [there.as_str()], "{q}");
        }
        assert!(find(d.path(), "보소", 3).is_empty());
    }
}
