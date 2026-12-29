//! `/context`: what takes the room of the model.
use crate::view::{self, bold, dim, paint};
use healix_core::{Lang, text};
use healix_tui::model::amount;
use serde_json::Value;

/// Colours of the parts. The names stand next to them, so nothing depends on
/// seeing them.
const PARTS: &[(&str, &str)] = &[
    ("system", "36"),
    ("instructions", "34"),
    ("skills", "35"),
    ("agents", "95"),
    ("tools", "33"),
    ("mcp", "93"),
    ("summary", "92"),
    ("messages", "32"),
    ("results", "96"),
    ("images", "91"),
];

pub fn show(lang: Lang, cols: usize, v: &Value) -> String {
    let n = |v: &Value, k: &str| v[k].as_u64().unwrap_or(0) as usize;
    let short = |n: usize| amount(n as f64);
    let u = &v["usage"];
    let cost = format!("{}  {}", lang.t("dash.col.cost"), healix_core::cost::display(&v["cost"], lang));
    let (total, window) = (n(u, "total"), n(u, "window"));
    if window == 0 {
        // An older daemon, or no model is set up.
        let label = |k: &str| lang.t(&format!("context.{k}"));
        let labels = ["count", "shortened", "estimate", "last", "window", "in", "cached", "out"].map(label);
        let keys = [
            "messages",
            "compacted",
            "estimated_tokens",
            "last_request_tokens",
            "context_window",
            "input_tokens",
            "cached_tokens",
            "output_tokens",
        ];
        let mut out = view::fields(v, &keys.iter().zip(&labels).map(|(k, l)| (*k, l.as_str())).collect::<Vec<_>>());
        if v["cost"].is_object() {
            out += &format!("\n{cost}");
        }
        if v["instructions"].as_array().is_some_and(|f| !f.is_empty()) {
            out += &format!("\n{}", crate::ops::files(lang, &v["instructions"]));
        }
        return out;
    }
    let share = |n: usize| match n * 100 / window {
        0 if n > 0 => "<1%".to_string(),
        p => format!("{p}%"),
    };
    let color = |part: &str| PARTS.iter().find(|p| p.0 == part).map_or("37", |p| p.1);
    let free = window.saturating_sub(total);

    // A label, an amount and a share per line, below each other.
    let mut rows: Vec<(String, String, String, String)> = vec![];
    let parts: Vec<_> = u["parts"].as_array().into_iter().flatten().collect();
    for p in &parts {
        let part = p["part"].as_str().unwrap_or("");
        // A newer daemon may know parts that this program does not.
        let known = PARTS.iter().any(|x| x.0 == part);
        let label = if known { lang.t(&format!("context.part.{part}")) } else { view::clean(part) };
        rows.push((paint(color(part), "█"), label, short(n(p, "tokens")), share(n(p, "tokens"))));
        if part == "mcp" {
            for s in u["mcp"].as_array().into_iter().flatten() {
                let name = text::fit(&view::clean(s["server"].as_str().unwrap_or("")), 24);
                let label = lang.tf("context.server", &[("name", &name), ("n", &n(s, "tools").to_string())]);
                rows.push((" ".into(), format!("  {label}"), short(n(s, "tokens")), String::new()));
            }
        }
    }
    rows.push((dim("░"), lang.t("context.part.free"), short(free), share(free)));
    let label = rows.iter().map(|r| text::width(&r.1)).max().unwrap_or(0);
    let size = rows.iter().map(|r| r.2.len()).max().unwrap_or(0);

    let head = [("percent", share(total)), ("used", short(total)), ("window", short(window))];
    let head = lang.tf("context.head", &head.each_ref().map(|(k, s)| (*k, s.as_str())));
    let mut out = vec![bold(&head)];
    let width = cols.saturating_sub(2).clamp(10, 50);
    let mut left = width;
    let mut bar = String::new();
    for p in &parts {
        // What is there can be seen, however little it is.
        let cells = (n(p, "tokens") * width).div_ceil(window).min(left);
        left -= cells;
        bar.push_str(&paint(color(p["part"].as_str().unwrap_or("")), &"█".repeat(cells)));
    }
    out.push(bar + &dim(&"░".repeat(left)));
    for (mark, l, s, p) in rows {
        let pad = " ".repeat(label - text::width(&l));
        out.push(format!("{mark} {l}{pad}  {s:>size$}  {p:>4}").trim_end().to_string());
    }
    let at = short(n(u, "shorten_at"));
    out.push(dim(&lang.tf("context.shorten", &[("at", &at), ("reserved", &short(n(u, "reserved")))])));
    let sums = ["input_tokens", "cached_tokens", "output_tokens"].map(|k| short(n(v, k)));
    let mut last = lang.tf("context.sums", &[("in", &sums[0]), ("cached", &sums[1]), ("out", &sums[2])]);
    if let Some(l) = v["last_request_tokens"].as_u64() {
        last = format!("{} · {last}", last_request(lang, l as usize, n(v, "last_request_cached")));
    }
    out.push(dim(&last));
    if v["cost"].is_object() {
        out.push(dim(&cost));
    }
    if v["instructions"].as_array().is_some_and(|f| !f.is_empty()) {
        out.push(crate::ops::files(lang, &v["instructions"]));
    }
    out.join("\n")
}

fn last_request(lang: Lang, all: usize, cached: usize) -> String {
    let n = amount(all as f64);
    // Many services do not tell. Then nothing is claimed.
    if cached == 0 || all == 0 {
        return lang.tf("context.last_request", &[("n", &n)]);
    }
    let p = (cached * 100 / all).min(100).to_string();
    lang.tf("context.last_cached", &[("n", &n), ("cached", &amount(cached as f64)), ("p", &p)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parts_are_shown_with_their_share() {
        let v = json!({"input_tokens": 20_000, "cached_tokens": 15_000, "output_tokens": 300, "last_request_tokens": 49_000, "last_request_cached": 45_000,
            "usage": {"total": 50_000, "window": 100_000, "reserved": 8000, "shorten_at": 69_000,
                "parts": [{"part": "system", "tokens": 100}, {"part": "mcp", "tokens": 9900},
                    {"part": "messages", "tokens": 40_000}, {"part": "new\u{1b}[2J", "tokens": 0}],
                "mcp": [{"server": "gith\u{1b}[31mub", "tools": 12, "tokens": 9900}]}});
        let s = show(Lang::En, 80, &v);
        let line = |l: &str| s.lines().find(|x| x.contains(l)).unwrap_or_else(|| panic!("{l} in\n{s}")).to_string();
        assert!(line("50k of 100k").contains("50%"), "{s}");
        assert!(line("System prompt").ends_with("<1%") && line("Free").ends_with("50%"), "{s}");
        assert!(line("github").contains("12") && line("github").contains("9900"), "{s}");
        assert!(line("69k").contains("/compact"), "{s}");
        assert!(line("Last request: 49k").contains("45k from the cache, 91%"), "{s}");
        let bar = s.lines().nth(1).unwrap();
        assert_eq!((bar.matches('█').count(), bar.matches('░').count()), (26, 24), "{s}");
        assert!(!s.contains('\u{1b}') || view::color(), "{s:?}");
        // Columns stand below each other in both languages, also when narrow.
        for (lang, cols) in [(Lang::En, 20), (Lang::Ko, 80)] {
            let s = show(lang, cols, &v);
            let w: Vec<_> = s.lines().filter(|l| l.ends_with('%') && !l.contains("100k")).map(text::width).collect();
            assert!(w.len() >= 4 && w.iter().all(|x| *x == w[0]), "{w:?}\n{s}");
        }
    }

    #[test]
    fn a_bill_and_an_estimate_are_told_apart() {
        let show = |lang, cost: Value| {
            let s = show(lang, 80, &json!({"usage": {"total": 1, "window": 10, "parts": []}, "cost": cost}));
            s.lines().last().unwrap().to_string()
        };
        let cost = |all: f64, estimated: Value| json!({"amounts": {"USD": all}, "unknown": 0, "unpriced": 0, "reported": 1, "estimated": estimated});
        let s = show(Lang::En, cost(6.72e-6, json!({})));
        assert!(s.contains("Cost  USD 0.00000672") && !s.contains("estimate"), "{s}");
        let s = show(Lang::Ko, cost(1.5, json!({"USD": 1.0})));
        assert!(s.contains("비용  USD 1.500000 (예상 USD 1.000000 포함)"), "{s}");
        // A daemon before 0.1.7.
        let s = show(Lang::Ko, json!({"amounts": {"USD": 1.0}, "unknown": 0, "unpriced": 0}));
        assert!(s.contains("비용  USD 1.000000 (예상)"), "{s}");
    }

    #[test]
    fn an_older_daemon_and_a_full_window_are_shown_too() {
        let old = json!({"messages": 2, "compacted": false, "estimated_tokens": 25, "context_window": 128_000});
        let s = show(Lang::Ko, 80, &old);
        assert!(s.contains("128000") && s.contains("메시지"), "{s}");
        let parts = json!([{"part": "messages", "tokens": 900}, {"part": "results", "tokens": 900}]);
        let full = json!({"usage": {"total": 1800, "window": 1000, "parts": parts}});
        let s = show(Lang::En, 80, &full);
        assert_eq!(s.lines().nth(1).unwrap().chars().filter(|c| *c == '█').count(), 50, "{s}");
        assert!(s.contains("180%"), "{s}");
    }
}
