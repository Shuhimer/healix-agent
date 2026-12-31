//! Finding files by a part of their name, while somebody types it.
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};
use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};

/// A list of names is used again for this long.
const FRESH: Duration = Duration::from_secs(5);
const MAX: usize = 100_000;
const LIMIT: Duration = Duration::from_secs(2);

struct Entry {
    name: String,
    key: String,
}

type Index = Arc<Vec<Entry>>;
type Slot = OnceLock<(Instant, Index)>;
type Lists = HashMap<PathBuf, Arc<Slot>>;
static LISTS: LazyLock<Mutex<Lists>> = LazyLock::new(Default::default);

fn list(root: &Path) -> Index {
    // Share a cold walk across concurrent keystrokes and panes. Never hold
    // the registry while waiting for a slow filesystem on another root.
    let slot = {
        let mut lists = LISTS.lock().unwrap_or_else(|e| e.into_inner());
        lists.retain(|_, slot| slot.get().is_none_or(|(t, _)| t.elapsed() < FRESH));
        if lists.len() >= 8
            && !lists.contains_key(root)
            && let Some(old) =
                lists.iter().filter_map(|(path, s)| Some((s.get()?.0, path))).min().map(|(_, p)| p.clone())
        {
            lists.remove(&old);
        }
        lists.entry(root.to_owned()).or_default().clone()
    };
    slot.get_or_init(|| {
        let files = scan(root);
        (Instant::now(), Arc::new(files))
    })
    .1
    .clone()
}

/// Git-visible names only. Never cache file contents or authorization.
fn scan(root: &Path) -> Vec<Entry> {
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
        let name = format!("{}{end}", p.replace('\\', "/"));
        let key = composed(&name).to_lowercase();
        all.push(Entry { name, key });
        if all.len() >= MAX || start.elapsed() > LIMIT {
            break;
        }
    }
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
    if limit == 0 {
        return vec![];
    }
    let query = composed(query).to_lowercase();
    let all = list(root);
    let mut hits: Vec<_> = all.iter().filter_map(|p| Some((rank(&p.key, &query)?, &p.name))).collect();
    if hits.len() > limit {
        hits.select_nth_unstable(limit);
        hits.truncate(limit);
    }
    hits.sort_unstable();
    hits.into_iter().map(|(_, p)| p.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_completions_share_one_index() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..500 {
            std::fs::write(d.path().join(format!("item{i:04}")), "").unwrap();
        }
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        list(d.path())
                    })
                })
                .collect();
            let cached = list(d.path());
            for job in jobs {
                assert!(Arc::ptr_eq(&cached, &job.join().unwrap()));
            }
        });
        assert_eq!(find(d.path(), "it", 2), ["item0000", "item0001"]);
    }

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
