//! `web_search`: ask the service that the person has configured. What it
//! answers is data from outside, and its key goes nowhere else.
use super::net::{Request, Rules, html_to_text, request};
use crate::policy::{Assessment, PolicyEngine, Risk};
use crate::tool::{Tool, ToolOutput, s, strings};
use anyhow::{Context, Result, bail};
use healix_core::config::{Config, SearchConfig, SearchKind};
use healix_core::i18n::Said;
use healix_core::{secret, text};
use regex::RegexBuilder;
use reqwest::Url;
use serde_json::{Value, json};
use std::path::Path;
use tokio_util::sync::CancellationToken;

/// Both services with a key give at most 20 results for one request.
const MOST: usize = 20;
const USUAL: usize = 8;
/// Brave takes no longer query, with what is added for the domains.
const MAX_QUERY: usize = 400;
const BRAVE_WORDS: usize = 50;
const MAX_TITLE: usize = 200;
const MAX_ADDRESS: usize = 1000;
const MAX_EXCERPT: usize = 600;
/// All results together, below the usual `agent.max_result_bytes`.
const MAX_TEXT: usize = 20_000;

pub struct Query<'a> {
    pub text: &'a str,
    pub count: usize,
    /// Only results from these domains and what is below them.
    pub domains: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Found {
    pub results: Vec<Hit>,
    /// Results of other domains than those asked for, and unusable ones.
    pub left_out: usize,
    /// Engines behind the service that did not answer.
    pub silent: usize,
}

#[derive(Debug)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub excerpt: String,
}

fn host(c: &SearchConfig) -> String {
    Url::parse(c.address()).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default()
}

/// Whether a rule forbids to contact this host for a search. The service is a
/// host like others, so what is said about `WebFetch` counts too.
pub fn host_denied(p: &PolicyEngine, host: &str, workspace: &Path) -> bool {
    ["web_search", "web_fetch"].iter().any(|t| p.host_denied(t, host, workspace))
}

/// A name of a domain and nothing else, so that it cannot carry operators of
/// the search into the query.
fn domain(d: &str) -> Result<String> {
    let d = d.trim().trim_start_matches("*.").trim_end_matches('.');
    let plain = !d.is_empty() && d.len() <= 253 && d.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '.'));
    let name = plain.then(|| Url::parse(&format!("http://{d}/")).ok()).flatten();
    name.and_then(|u| u.domain().map(String::from)).with_context(|| format!("{d:?} is not the name of a domain"))
}

fn within(url: &Url, domains: &[String]) -> bool {
    let h = url.host_str().unwrap_or("").trim_end_matches('.');
    domains.is_empty() || domains.iter().any(|d| h == d || h.strip_suffix(d.as_str()).is_some_and(|r| r.ends_with('.')))
}

/// Text of a result on one line, without the key if the service repeats it.
fn line(raw: &str, key: &str, max: usize) -> String {
    let t: String = text::strip_ansi(raw).chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let t = hide(&t.split_whitespace().collect::<Vec<_>>().join(" "), key);
    if t.chars().count() <= max {
        return t;
    }
    t.chars().take(max - 1).collect::<String>() + "…"
}

/// Redaction knows only keys that are long enough not to be a common word.
fn hide(s: &str, key: &str) -> String {
    if key.is_empty() {
        return s.into();
    }
    match RegexBuilder::new(&regex::escape(key)).case_insensitive(true).build() {
        Ok(r) => r.replace_all(s, "[REDACTED]").into_owned(),
        Err(_) => String::new(),
    }
}

pub async fn search(
    config: &Config,
    denied: &(dyn Fn(&str) -> bool + Send + Sync),
    cancel: &CancellationToken,
    q: Query<'_>,
) -> Result<Found> {
    // Looking up a name or a key may take long, too.
    tokio::select! {
        biased;
        _ = cancel.cancelled() => bail!("cancelled"),
        r = ask(config, denied, cancel, q) => r,
    }
}

async fn ask(
    config: &Config,
    denied: &(dyn Fn(&str) -> bool + Send + Sync),
    cancel: &CancellationToken,
    q: Query<'_>,
) -> Result<Found> {
    let c = &config.search;
    let kind = c.kind.context("no search service is configured")?;
    let host = host(c);
    // Before the key is looked up: a program may have to be started for it.
    if denied(&host) {
        bail!(Said::new("e.search_forbidden").with("host", &host));
    }
    let query = q.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let domains = q.domains.iter().map(|d| domain(d)).collect::<Result<Vec<_>>>()?;
    let sites = domains.iter().map(|d| format!("site:{d}")).collect::<Vec<_>>().join(" OR ");
    let limited = format!("{query} {sites}").trim().to_string();
    if query.is_empty() {
        bail!("the query is empty");
    }
    if limited.chars().count() > MAX_QUERY {
        bail!("the query is longer than {MAX_QUERY} characters, counting the domains; make it shorter");
    }
    if kind == SearchKind::Brave && limited.split(' ').count() > BRAVE_WORDS {
        bail!("the query has more than {BRAVE_WORDS} words, counting the domains; make it shorter");
    }
    let count = q.count.clamp(1, MOST);
    // What does not belong to the domains is left out here, so ask for more.
    let wanted = if domains.is_empty() { count } else { MOST };

    let key = match c.api_key.clone().filter(|_| kind != SearchKind::Searxng) {
        Some(k) => {
            // A program that asks for a password may wait for ever. A thread of
            // its own does not hold up the end of this process.
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || tx.send(secret::resolve_key(&k)));
            rx.await??
        }
        None => String::new(),
    };
    let base = c.address().trim_end_matches('/');
    let mut headers = json!({"Accept": "application/json"});
    let (mut method, mut body) = ("GET", None);
    let (url, secret) = match kind {
        SearchKind::Searxng => {
            (Url::parse_with_params(&format!("{base}/search"), [("q", limited.as_str()), ("format", "json")])?, None)
        }
        SearchKind::Brave => {
            let n = wanted.to_string();
            let p =
                [("q", limited.as_str()), ("count", &n), ("text_decorations", "false"), ("extra_snippets", "false")];
            let url = Url::parse_with_params(&format!("{base}/web/search"), p)?;
            (url, Some(("X-Subscription-Token", key.clone())))
        }
        SearchKind::Tavily => {
            let mut b = json!({"query": query, "max_results": wanted, "search_depth": "basic"});
            if !domains.is_empty() {
                b["include_domains"] = json!(domains);
            }
            headers["Content-Type"] = json!("application/json");
            (method, body) = ("POST", Some(b.to_string()));
            (Url::parse(&format!("{base}/search"))?, Some(("Authorization", format!("Bearer {key}"))))
        }
    };
    let rules = Rules { config, denied, cancel };
    let r = Request { method, url: url.as_str(), headers: &headers, body, secs: 30, secret, stay: true };
    let r = request(&rules, r).await?;

    // Nothing of what a refusal says is passed on: it may repeat the key.
    let said = |key| Said::new(key).with("host", &host);
    match r.status {
        200 => {}
        300..=399 => {
            let to = r.headers.iter().find(|(k, _)| k == "location").and_then(|(_, l)| url.join(l).ok());
            let Some(to) = to.map(|u| u.origin().ascii_serialization()) else { bail!(said("e.search_broken")) };
            bail!(said("e.search_moved").with("to", line(&to, &key, 300)));
        }
        403 if kind == SearchKind::Searxng => bail!(said("e.search_no_json")),
        401 | 403 => bail!(said("e.search_key").with("status", r.status)),
        429 | 432 | 433 => bail!(said("e.search_limit").with("status", r.status)),
        n => bail!(said("e.search_failed").with("status", n)),
    }
    let v: Value = match serde_json::from_str(&r.body) {
        Ok(v) if !r.cut => v,
        _ => bail!(said("e.search_broken")),
    };
    let all = match kind {
        // Without a result Brave leaves the whole part out.
        SearchKind::Brave if v["query"].is_object() && v["web"].is_null() => &vec![],
        SearchKind::Brave => v["web"]["results"].as_array().with_context(|| said("e.search_broken"))?,
        _ => v["results"].as_array().with_context(|| said("e.search_broken"))?,
    };

    let mut out = Found { silent: v["unresponsive_engines"].as_array().map_or(0, Vec::len), ..Default::default() };
    for r in all {
        if out.results.len() == count {
            break;
        }
        let address = r["url"].as_str().unwrap_or("").trim();
        let ok = Url::parse(address).ok().filter(|u| {
            matches!(u.scheme(), "http" | "https") && u.as_str().len() <= MAX_ADDRESS && within(u, &domains)
        });
        let Some(address) = ok else {
            out.left_out += 1;
            continue;
        };
        // Brave escapes what it quotes from a page, the others give plain text.
        let plain = |s: &str| if kind == SearchKind::Brave { html_to_text(s) } else { s.into() };
        let field = |k: &str, max| line(&plain(r[k].as_str().unwrap_or("")), &key, max);
        out.results.push(Hit {
            title: field("title", MAX_TITLE),
            url: hide(address.as_str(), &key),
            excerpt: field(if kind == SearchKind::Brave { "description" } else { "content" }, MAX_EXCERPT),
        });
    }
    Ok(out)
}

fn show(f: &Found) -> String {
    let (mut out, mut shown) = (String::new(), 0);
    for (i, h) in f.results.iter().enumerate() {
        let one = format!("{}. {}\n   {}\n   {}\n\n", i + 1, h.title, h.url, h.excerpt);
        if out.len() + one.len() > MAX_TEXT {
            break;
        }
        out.push_str(&one);
        shown += 1;
    }
    if shown == 0 {
        out.push_str("No results.\n");
    }
    for (n, what) in [
        (f.results.len() - shown, "more results did not fit"),
        (f.left_out, "results were left out: another domain, or no usable address"),
        (f.silent, "engines behind the service did not answer"),
    ] {
        if n > 0 {
            out.push_str(&format!("[{n} {what}]\n"));
        }
    }
    out.trim_end().into()
}

/// The tool, if a service is configured.
pub(super) fn tool(config: &Config) -> Option<Tool> {
    config.search.kind?;
    let t = Tool::new(
        "network",
        "web_search",
        "Search the web. Returns title, address and an excerpt of each result; read a page with web_fetch. The query goes to a search service, so put nothing confidential into it.",
        json!({"query": {"type": "string", "minLength": 1, "maxLength": MAX_QUERY},
               "count?": {"type": "integer", "minimum": 1, "maximum": MOST, "description": format!("Results, default {USUAL}")},
               "domains?": {"type": "array", "items": {"type": "string"}, "maxItems": 10, "description": "Only results from these domains, e.g. docs.rs"}}),
    );
    // Like a GET request: the query leaves this machine and changes nothing.
    // It reaches less than one, because the person has chosen the host.
    let t = t.risk(Risk::R1).output("title, address and excerpt of each result").assess(|a, c| {
        let host = host(&c.rt.config.search);
        let only = strings(a, "domains").iter().map(|d| format!(" site:{d}")).collect::<String>();
        Assessment::new(Risk::R1, format!("web_search {host}: {}{only}", s(a, "query")))
            .because("the query goes to a search service")
            .target(host)
    });
    Some(t.run(|a, c| async move {
        let q = Query {
            text: s(&a, "query"),
            count: a["count"].as_u64().map_or(USUAL, |n| n as usize),
            domains: strings(&a, "domains"),
        };
        let denied = |host: &str| host_denied(&c.rt.policy, host, &c.session.workspace);
        Ok(ToolOutput::external(show(&search(&c.rt.config, &denied, &c.cancel, q).await?)))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_is_only_a_name() {
        assert_eq!(domain("*.Docs.RS.").unwrap(), "docs.rs");
        assert!(domain("한글.kr").unwrap().starts_with("xn--"));
        for bad in ["", "a b", "docs.rs OR site:x", "https://docs.rs", "docs.rs/x", "u@h", "h:1", "127.0.0.1"] {
            assert!(domain(bad).is_err(), "{bad}");
        }
        let at = |u: &str| within(&Url::parse(u).unwrap(), &["docs.rs".into()]);
        assert!(at("https://docs.rs/x") && at("https://a.docs.rs/"));
        assert!(!at("https://evildocs.rs/") && !at("https://docs.rs.evil.example/") && !at("https://x/docs.rs"));
    }

    #[test]
    fn what_a_service_writes_stays_on_its_line_and_without_the_key() {
        assert_eq!(line("a\n2. b\u{1b}[31m\r\n\tc\u{7}", "", 50), "a 2. b c");
        assert_eq!(line("x SeCrEt y", "secret", 50), "x [REDACTED] y");
        // The key is taken out before the text is cut, or its start would stay.
        assert_eq!(line("12345 secret", "secret", 9), "12345 [R…");
    }

    #[test]
    fn all_results_together_are_limited() {
        let hit = || Hit { title: "제".repeat(200), url: "https://e.x/".into(), excerpt: "내".repeat(600) };
        let f = Found { results: (0..20).map(|_| hit()).collect(), ..Default::default() };
        let t = show(&f);
        assert!(t.len() < MAX_TEXT + 200 && t.contains("[12 more results did not fit]"), "{} {t}", t.len());
        assert_eq!(show(&Found::default()), "No results.");
    }
}
