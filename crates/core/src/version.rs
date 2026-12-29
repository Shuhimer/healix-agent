//! Versions of the program, compared as npm does.

/// A part of `rc.1`. Numbers come before words.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub enum Part<'a> {
    Number(u64),
    Word(&'a str),
}

/// `1.2.3` or `1.2.3-rc.1`.
pub fn parse(v: &str) -> Option<([u64; 3], bool, Vec<Part<'_>>)> {
    let (n, pre) = v.trim().split_once('-').unwrap_or((v.trim(), ""));
    let mut it = n.split('.').map(|p| p.parse().ok());
    let n = [it.next()??, it.next()??, it.next()??];
    let part = |p| str::parse(p).map_or(Part::Word(p), Part::Number);
    // A finished version is newer than its candidates.
    it.next().is_none().then(|| (n, pre.is_empty(), pre.split('.').map(part).collect()))
}

/// False if one of them is no version.
pub fn newer(a: &str, than: &str) -> bool {
    matches!((parse(a), parse(than)), (Some(a), Some(b)) if a > b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_as_numbers() {
        for (a, b) in [
            ("0.10.0", "0.9.9"),
            ("1.0.0", "1.0.0-rc.2"),
            ("1.0.1-rc.1", "1.0.0"),
            ("2.0.0", "1.9.9"),
            ("1.0.0-rc.10", "1.0.0-rc.2"),
            ("1.0.0-rc.1", "1.0.0-rc"),
        ] {
            assert!(newer(a, b) && !newer(b, a), "{a} {b}");
        }
        assert!(!newer("1.0.0", "1.0.0"));
        for bad in ["", "1.0", "1.0.0.0", "latest", "1.0.x", "--registry=http://x"] {
            assert!(!newer(bad, "0.0.1"), "{bad}");
        }
    }
}
