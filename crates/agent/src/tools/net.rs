use crate::policy::{Assessment, Risk};
use crate::tool::{Tool, ToolCtx, ToolOutput, opt, s};
use anyhow::{Context, Result, bail};
use futures::StreamExt;
use globset::Glob;
use regex::Regex;
use reqwest::header::HeaderValue;
use serde_json::{Value, json};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const MAX_BODY: usize = 4 * 1024 * 1024;

/// Cloud metadata services live on link-local addresses and hand out
/// credentials, so those are never reachable.
pub fn forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            // Alibaba Cloud and Azure answer their machines there.
            let host = matches!(v.octets(), [100, 100, 100, 200] | [168, 63, 129, 16]);
            host || v.octets()[0] == 0 || v.is_link_local() || v.is_broadcast() || v.is_multicast()
        }
        IpAddr::V6(v) => {
            embedded(v).into_iter().any(|v| forbidden(v.into())) && !v.is_loopback()
                || v.is_unicast_link_local()
                || v.is_multicast()
                || v.is_unspecified()
                // Metadata endpoint of EC2 over IPv6.
                || v.segments()[..2] == [0xfd00, 0x0ec2]
        }
    }
}

/// The IPv4 addresses that a gateway may take out of this one.
fn embedded(v: Ipv6Addr) -> Vec<Ipv4Addr> {
    let s = v.segments();
    let v4 = |a: u16, b: u16| Ipv4Addr::from(u32::from(a) << 16 | u32::from(b));
    match s {
        // Mapped, translated and compatible.
        [0, 0, 0, 0, 0, 0xffff | 0, a, b] | [0, 0, 0, 0, 0xffff, 0, a, b] => vec![v4(a, b)],
        // NAT64, also with a prefix for local use.
        [0x64, 0xff9b, 0, 0, 0, 0, a, b] => vec![v4(a, b)],
        [0x64, 0xff9b, 1, ..] => {
            let b = v.octets();
            vec![v4(s[6], s[7]), Ipv4Addr::new(b[6], b[7], b[9], b[10])]
        }
        // 6to4.
        [0x2002, a, b, ..] => vec![v4(a, b)],
        // Teredo: the server, and the client with all bits turned.
        [0x2001, 0, a, b, _, _, x, y] => vec![v4(a, b), v4(!x, !y)],
        _ => vec![],
    }
}

/// Names under which such a service answers.
pub fn forbidden_name(host: &str) -> bool {
    const NAMES: &[&str] = &[
        "metadata",
        "metadata.google.internal",
        "metadata.goog",
        "instance-data",
        "instance-data.ec2.internal",
        "metadata.azure.internal",
        "metadata.tencentyun.com",
    ];
    let host = host.trim_matches(['[', ']']).trim_end_matches('.').to_lowercase();
    // Such as `x.metadata.goog`.
    NAMES.iter().any(|n| host.strip_suffix(n).is_some_and(|b| b.is_empty() || b.ends_with('.')))
}

fn private(ip: IpAddr) -> bool {
    match ip {
        // The last is for providers and for private networks such as Tailscale.
        IpAddr::V4(v) => {
            v.is_loopback() || v.is_private() || v.octets()[0] == 100 && (64..128).contains(&v.octets()[1])
        }
        IpAddr::V6(v) => v.is_loopback() || v.is_unique_local() || embedded(v).into_iter().any(|v| private(v.into())),
    }
}

/// How near an address is to this machine, the nearest last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Near {
    Public,
    Private,
    Loopback,
}

pub(crate) fn near(ip: IpAddr) -> Near {
    let inner = match ip {
        IpAddr::V6(v) if !v.is_loopback() => embedded(v),
        _ => vec![],
    };
    if ip.is_loopback() || inner.iter().any(Ipv4Addr::is_loopback) {
        Near::Loopback
    } else if private(ip) || forbidden(ip) {
        Near::Private
    } else {
        Near::Public
    }
}

/// The addresses of a host if the policy allows each of them. `None`: only a
/// proxy may know the name.
pub async fn checked_addrs(
    config: &healix_core::Config,
    host: &str,
    port: u16,
) -> Result<Option<Vec<std::net::SocketAddr>>> {
    let p = &config.policy;
    // Also where only a proxy knows where it leads.
    if forbidden_name(host) {
        bail!("{host} is an address that the policy does not allow");
    }
    if !p.allow_hosts.is_empty()
        && !p.allow_hosts.iter().any(|g| Glob::new(g).is_ok_and(|g| g.compile_matcher().is_match(host)))
    {
        bail!("{host} is not in policy.allow_hosts");
    }
    let proxied = ["https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some());
    match tokio::net::lookup_host((host, port)).await {
        Ok(addrs) => {
            let addrs: Vec<_> = addrs.collect();
            for a in &addrs {
                if forbidden(a.ip()) || (!p.allow_private_hosts && private(a.ip())) {
                    bail!("{host} resolves to {}, which the policy does not allow", a.ip());
                }
            }
            Ok(Some(addrs))
        }
        // Behind a proxy, names may only resolve there.
        Err(_) if proxied => Ok(None),
        Err(e) => bail!("cannot resolve {host}: {e}"),
    }
}

/// Check a URL and pin the addresses that were checked, so that a second DNS
/// answer cannot redirect the connection.
pub async fn checked_client(config: &healix_core::Config, url: &reqwest::Url) -> Result<reqwest::Client> {
    if !matches!(url.scheme(), "http" | "https") {
        bail!("only http and https URLs are supported");
    }
    let host = url.host_str().context("the URL has no host")?.trim_matches(['[', ']']).to_string();
    let port = url.port_or_known_default().unwrap_or(80);
    let mut b = healix_providers::http_client().redirect(reqwest::redirect::Policy::none());
    if let Some(addrs) = checked_addrs(config, &host, port).await? {
        b = b.resolve_to_addrs(&host, &addrs);
    }
    Ok(b.build()?)
}

fn host(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default()
}

pub(super) struct Reply {
    pub status: u16,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub ctype: String,
    pub body: String,
    pub cut: bool,
}

pub(super) struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a Value,
    pub body: Option<String>,
    pub secs: u64,
    /// A header with a key. It is not printed, not even by a library.
    pub secret: Option<(&'static str, String)>,
    /// Follow redirects only to the same scheme, host and port. Another one is
    /// given back as the answer.
    pub stay: bool,
}

/// What decides about a request besides its address.
pub(super) struct Rules<'a> {
    pub config: &'a healix_core::Config,
    /// Whether a permission rule forbids this host.
    pub denied: &'a (dyn Fn(&str) -> bool + Send + Sync),
    pub cancel: &'a CancellationToken,
}

async fn send(c: &ToolCtx, method: &str, url: &str, headers: &Value, body: Option<String>, secs: u64) -> Result<Reply> {
    let denied = |host: &str| c.rt.policy.host_denied("web_fetch", host, &c.session.workspace);
    let rules = Rules { config: &c.rt.config, denied: &denied, cancel: &c.cancel };
    request(&rules, Request { method, url, headers, body, secs, secret: None, stay: false }).await
}

pub(super) async fn request(c: &Rules<'_>, q: Request<'_>) -> Result<Reply> {
    let mut url = reqwest::Url::parse(q.url)?;
    let method = reqwest::Method::from_bytes(q.method.as_bytes())?;
    let (headers, body) = (q.headers, q.body);
    let secret = match q.secret {
        Some((name, key)) => {
            let mut v = HeaderValue::from_str(&key).ok().context("the key cannot be sent in a header")?;
            v.set_sensitive(true);
            Some((name, v))
        }
        None => None,
    };
    for _ in 0..6 {
        let host = url.host_str().unwrap_or("");
        if (c.denied)(host) {
            bail!("a permission rule forbids {host}");
        }
        let mut r = checked_client(c.config, &url)
            .await?
            .request(method.clone(), url.clone())
            .timeout(Duration::from_secs(q.secs));
        if let Some((k, v)) = &secret {
            r = r.header(*k, v.clone());
        }
        for (k, v) in headers.as_object().into_iter().flatten() {
            r = r.header(k, v.as_str().unwrap_or(""));
        }
        if let Some(b) = &body {
            r = r.body(b.clone());
        }
        let resp = tokio::select! {
            r = r.send() => r.map_err(|e| anyhow::anyhow!("{:#}", anyhow::Error::from(e.without_url())))?,
            _ = c.cancel.cancelled() => bail!("cancelled"),
        };
        // Every redirect target is checked like the original URL.
        if resp.status().is_redirection()
            // These two mean the same request again, body included. Only what stays
            // with one origin repeats a body.
            && (matches!(method, reqwest::Method::GET | reqwest::Method::HEAD)
                || q.stay && matches!(resp.status().as_u16(), 307 | 308))
            && let Some(l) = resp.headers().get("location").and_then(|l| l.to_str().ok())
        {
            let next = url.join(l)?;
            let origin =
                |u: &reqwest::Url| (u.scheme().to_string(), u.host_str().map(String::from), u.port_or_known_default());
            let leaves = q.stay && origin(&next) != origin(&url);
            // The usual step from http to https stays with the same server.
            let default = |u: &reqwest::Url, s: &str| u.scheme() == s && u.port().is_none();
            let same = origin(&next) == origin(&url)
                || next.host_str() == url.host_str() && default(&url, "http") && default(&next, "https");
            if !leaves && !same && headers.as_object().is_some_and(|h| !h.is_empty()) {
                bail!("not following a redirect to another server ({next}) with custom headers");
            }
            if !leaves {
                url = next;
                continue;
            }
        }
        let h = |k: &str| resp.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let ctype = h("content-type");
        let hs = resp
            .headers()
            .iter()
            .filter(|(k, _)| *k != "set-cookie")
            .take(40)
            .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect();
        let status = resp.status().as_u16();
        let (mut buf, mut cut) = (vec![], false);
        let mut stream = resp.bytes_stream();
        while let Some(chunk) =
            tokio::select! { n = stream.next() => n, _ = c.cancel.cancelled() => bail!("cancelled") }
        {
            buf.extend_from_slice(&chunk?);
            if buf.len() > MAX_BODY {
                buf.truncate(MAX_BODY);
                cut = true;
                break;
            }
        }
        let label = ctype.split("charset=").nth(1).map_or("auto", |c| c.trim_matches(['"', ' ', ';']));
        let body = healix_core::text::decode(&buf, label, None);
        return Ok(Reply { status, url: url.to_string(), headers: hs, ctype, body, cut });
    }
    bail!("too many redirects")
}

/// Reduce HTML to readable text.
pub(super) fn html_to_text(html: &str) -> String {
    static RULES: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        [
            (r"(?is)<(script|style|noscript|svg|head)\b.*?</(script|style|noscript|svg|head)>", " "),
            (r"(?s)<!--.*?-->", " "),
            (r"(?i)<h([1-6])[^>]*>", "\n\n# "),
            (r"(?i)<li[^>]*>", "\n- "),
            (r#"(?is)<a\s[^>]*href="(https?://[^"]+)"[^>]*>(.*?)</a>"#, "$2 ($1)"),
            (r"(?i)<(br|/p|/div|/tr|/h[1-6]|/section|/article|/pre)[^>]*>", "\n"),
            (r"(?i)</t[dh]>", " | "),
            (r"(?s)<[^>]+>", ""),
            (r"[ \t]+", " "),
            (r"\n\s*\n\s*", "\n\n"),
        ]
        .into_iter()
        .map(|(p, r)| (Regex::new(p).expect("static"), r))
        .collect()
    });
    let mut t = html.to_string();
    for (re, r) in RULES.iter() {
        t = re.replace_all(&t, *r).into_owned();
    }
    for (e, c) in [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&apos;", "'"),
        ("&amp;", "&"),
    ] {
        t = t.replace(e, c);
    }
    t.trim().to_string()
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "network", "http_request", "Send an HTTP request, e.g. to check a health endpoint or call an API.",
            json!({"url": {"type": "string"}, "method?": {"type": "string", "enum": ["GET", "HEAD", "OPTIONS", "POST", "PUT", "PATCH", "DELETE"]},
                   "headers?": {"type": "object", "additionalProperties": {"type": "string"}}, "body?": {"type": "string"},
                   "timeout_secs?": {"type": "integer", "minimum": 1, "maximum": 300}}),
        )
        .core()
        .output("status, headers and body")
        .timeout(330)
        .assess(|a, _| {
            let m = opt(a, "method").unwrap_or("GET");
            let safe = matches!(m, "GET" | "HEAD" | "OPTIONS") && opt(a, "body").is_none();
            let (r, why) = if safe { (Risk::R1, "read-only request") } else { (Risk::R3, "sends data to another system") };
            Assessment::new(r, format!("{m} {}", s(a, "url"))).because(why).target(host(s(a, "url")))
        })
        .run(|a, c| async move {
            let secs = a["timeout_secs"].as_u64().unwrap_or(30);
            let t = std::time::Instant::now();
            let r = send(&c, opt(&a, "method").unwrap_or("GET"), s(&a, "url"), &a["headers"], opt(&a, "body").map(String::from), secs).await?;
            let head: String = r.headers.iter().map(|(k, v)| format!("{k}: {v}\n")).collect();
            let note = if r.cut { "\n[body cut at 4 MiB]" } else { "" };
            let text = format!("HTTP {} in {} ms\n{head}\n{}{note}", r.status, t.elapsed().as_millis(), r.body);
            Ok(ToolOutput::external(text).error(r.status >= 400))
        }),
        Tool::new("network", "web_fetch", "Fetch a web page or document and return readable text.", json!({"url": {"type": "string"}}))
            .risk(Risk::R1)
            .output("page text")
            .assess(|a, _| Assessment::new(Risk::R1, s(a, "url")).target(host(s(a, "url"))))
            .run(|a, c| async move {
                let r = send(&c, "GET", s(&a, "url"), &Value::Null, None, 60).await?;
                let html = r.ctype.contains("html") || r.body.trim_start().to_lowercase().starts_with("<!doctype html");
                let body = if html { html_to_text(&r.body) } else { r.body };
                Ok(ToolOutput::external(format!("{} (HTTP {})\n\n{body}", r.url, r.status)).error(r.status >= 400))
            }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_addresses_are_forbidden() {
        for a in [
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "fe80::1",
            "0.0.0.0",
            "0.1.2.3",
            "fd00:ec2::254",
            "100.100.100.200",
            "168.63.129.16",
            // The same in other addresses.
            "::ffff:100.100.100.200",
            "::169.254.169.254",
            "::ffff:0:169.254.169.254",
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::169.254.169.254",
            "64:ff9b:1:a9fe:a9:fe00::",
            "2002:a9fe:a9fe::1",
            "2001:0:a9fe:a9fe::1",
            "2001:0:808:808:0:0:5601:5601",
        ] {
            assert!(forbidden(a.parse().unwrap()), "{a}");
        }
        for h in ["metadata.goog", "METADATA.google.internal.", "metadata", "x.metadata.goog", "instance-data"] {
            assert!(forbidden_name(h), "{h}");
        }
        for h in ["example.com", "mymetadata.goog", "metadata.example.com", "goog"] {
            assert!(!forbidden_name(h), "{h}");
        }
        for a in ["127.0.0.1", "10.0.0.1", "8.8.8.8", "::1", "100.64.0.1", "64:ff9b::8.8.8.8", "2606::1"] {
            assert!(!forbidden(a.parse().unwrap()), "{a}");
        }
        assert!(
            private("192.168.0.1".parse().unwrap())
                && private("100.64.0.1".parse().unwrap())
                && !private("8.8.8.8".parse().unwrap())
        );
    }

    #[test]
    fn html_becomes_text() {
        let t = html_to_text(
            "<html><head><title>x</title></head><h1>제목</h1><p>a &amp; b</p><script>bad()</script><ul><li>하나<li>둘</ul>",
        );
        assert!(t.contains("# 제목") && t.contains("a & b") && t.contains("- 하나") && !t.contains("bad"));
    }
}
