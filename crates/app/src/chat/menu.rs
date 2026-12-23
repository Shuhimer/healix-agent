//! The list under the input while a command or a file name is typed.
use crate::view::{cyan, dim};
use healix_core::text;

/// Rows that are shown at once.
const ROWS: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// What replaces the word.
    pub insert: String,
    pub detail: String,
    /// Enter sends it right away.
    pub run: bool,
}

#[derive(Debug, PartialEq)]
pub struct Menu {
    /// The word that the list belongs to.
    pub word: String,
    pub items: Vec<Item>,
    pub at: usize,
}

impl Menu {
    pub fn new(word: String, items: Vec<Item>) -> Option<Self> {
        (!items.is_empty()).then_some(Self { word, items, at: 0 })
    }
    pub fn step(&mut self, down: bool) {
        let n = self.items.len();
        self.at = if down { (self.at + 1) % n } else { (self.at + n - 1) % n };
    }
    pub fn current(&self) -> &Item {
        &self.items[self.at]
    }
    pub fn text(&self, keys: &str, width: usize, height: usize) -> String {
        let rows = ROWS.min(height.saturating_sub(4)).max(1);
        let from = (self.at + 1).saturating_sub(rows);
        let shown = || self.items.iter().enumerate().skip(from).take(rows);
        let label = |i: &Item| crate::view::clean(i.insert.trim_end());
        let wide = shown().map(|(_, i)| text::width(&label(i))).max().unwrap_or(0).min(width * 2 / 3);
        let mut lines: Vec<String> = shown()
            .map(|(n, i)| {
                let l = text::fit(&label(i), wide.max(1));
                let gap = " ".repeat(wide.saturating_sub(text::width(&l)));
                let mark = if n == self.at { "›" } else { " " };
                let l = text::fit(&format!("{mark} {l}{gap}  {}", crate::view::clean(&i.detail)), width);
                if n == self.at { cyan(&l) } else { l }
            })
            .collect();
        let more =
            if self.items.len() > rows { format!("{}/{} · ", self.at + 1, self.items.len()) } else { String::new() };
        lines.push(dim(&text::fit(&format!("  {more}{keys}"), width)));
        lines.join("\n")
    }
}

/// Order for what was typed: the name itself, names that start so, names that
/// contain it.
pub fn matching(mut all: Vec<Item>, typed: &str) -> Vec<Item> {
    let typed = typed.to_lowercase();
    let rank = |i: &Item| {
        let n = i.insert.trim_end().to_lowercase();
        let bare = typed.trim_start_matches('/');
        match () {
            _ if n == typed => Some(0),
            _ if n.starts_with(&typed) => Some(1),
            _ if n.contains(bare) => Some(2),
            _ => None,
        }
    };
    all.retain(|i| rank(i).is_some());
    all.sort_by_key(rank);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_what_fits_and_keeps_the_choice_visible() {
        let item = |s: &str| Item { insert: s.into(), detail: "파일".into(), run: true };
        let all: Vec<Item> = ["/resume", "/model", "/mcp", "/remotes", "/undo"].map(item).into();
        let names = |t: &str| matching(all.clone(), t).into_iter().map(|i| i.insert).collect::<Vec<_>>();
        assert_eq!(names("/m"), ["/model", "/mcp", "/resume", "/remotes"]);
        assert_eq!(names("/mcp"), ["/mcp"]);
        assert!(names("/zz").is_empty());
        let mut m = Menu::new("/".into(), (0..30).map(|i| item(&format!("/c{i}"))).collect()).unwrap();
        m.step(false);
        let t = m.text("keys", 30, 24);
        assert!(t.contains("› /c29") && t.contains("30/30") && t.lines().count() == ROWS + 1, "{t}");
        m.step(true);
        assert_eq!(m.at, 0);
        assert!(m.text("keys", 1, 1).lines().count() == 2);
    }
}
