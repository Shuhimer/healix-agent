//! What a monitor looks at.
use anyhow::{Context, Result, bail};
use futures::{SinkExt, StreamExt};
use healix_agent::Runtime;
use healix_agent::sandbox::Origin;
use healix_core::i18n::Said;
use healix_core::text;
use healix_platform::ExecSpec;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Check {
    /// Fails if it does not exit with 0, or if a line matches `filter`.
    Command {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        command: Vec<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        shell: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        cwd: String,
    },
    /// Every line of output is an event.
    Stream {
        command: Vec<String>,
        /// No output for this long is a failure of the monitor.
        #[serde(default)]
        silent_secs: u64,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        cwd: String,
    },
    /// Fails unless a process with this name or command line exists.
    Process {
        process: String,
        #[serde(default = "one")]
        min: usize,
    },
    /// Every change of a file or directory is an event.
    File {
        path: PathBuf,
    },
    /// Every new line is an event.
    Log {
        path: PathBuf,
    },
    Http {
        url: String,
        /// Expected status; any 2xx or 3xx if absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contains: Option<String>,
        /// Values may be secret references.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
    Tcp {
        address: String,
    },
    Websocket {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contains: Option<String>,
        /// Stay connected and take every text message as an event.
        #[serde(default)]
        stream: bool,
    },
    /// Percentages above which this host is in trouble.
    Resources {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cpu: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memory: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disk: Option<f64>,
    },
    /// Ask the agent. The only check that needs a model.
    Agent {
        prompt: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        cwd: String,
    },
}
fn one() -> usize {
    1
}

/// Result of one look.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Healthy(String),
    /// What is watched has a problem.
    Problem(String),
    /// The check itself does not work, which says nothing about its subject.
    Broken(String),
    /// Something happened, or nothing if empty.
    Lines(Vec<String>),
}

impl Check {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Command { .. } => "command",
            Self::Stream { .. } => "stream",
            Self::Process { .. } => "process",
            Self::File { .. } => "file",
            Self::Log { .. } => "log",
            Self::Http { .. } => "http",
            Self::Tcp { .. } => "tcp",
            Self::Websocket { .. } => "websocket",
            Self::Resources { .. } => "resources",
            Self::Agent { .. } => "agent",
        }
    }
    /// Stays connected instead of being repeated.
    pub fn continuous(&self) -> bool {
        matches!(self, Self::Stream { .. } | Self::Websocket { stream: true, .. })
    }
    /// Reports events rather than a condition that begins and ends.
    pub fn eventful(&self) -> bool {
        self.continuous() || matches!(self, Self::File { .. } | Self::Log { .. })
    }
    pub fn default_interval(&self) -> u64 {
        match self {
            Self::Log { .. } => 1,
            Self::File { .. } => 5,
            Self::Agent { .. } => 3600,
            _ => 60,
        }
    }
    pub fn target(&self) -> String {
        match self {
            Self::Command { command, shell, .. } => {
                if command.is_empty() {
                    shell.clone()
                } else {
                    command.join(" ")
                }
            }
            Self::Stream { command, .. } => command.join(" "),
            Self::Process { process, .. } => process.clone(),
            Self::File { path } | Self::Log { path } => path.display().to_string(),
            Self::Http { url, .. } | Self::Websocket { url, .. } => url.clone(),
            Self::Tcp { address } => address.clone(),
            Self::Resources { cpu, memory, disk } => [("cpu", cpu), ("memory", memory), ("disk", disk)]
                .iter()
                .filter_map(|(k, v)| v.map(|v| format!("{k}>{v}%")))
                .collect::<Vec<_>>()
                .join(" "),
            Self::Agent { prompt, .. } => prompt.clone(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Command { command, shell, .. } if command.is_empty() == shell.is_empty() => {
                bail!(Said::new("e.give_either_command_or_shell"))
            }
            Self::Stream { command, .. } if command.is_empty() => bail!(Said::new("e.command_is_empty")),
            Self::Process { process, .. } if process.trim().is_empty() => bail!(Said::new("e.process_is_empty")),
            Self::File { path } | Self::Log { path } if !path.is_absolute() => {
                bail!(Said::new("e.the_path_must_be_absolute").with("path", path.display()))
            }
            Self::Http { url, .. } => {
                let u = reqwest::Url::parse(url).with_context(|| format!("invalid URL {url:?}"))?;
                if !matches!(u.scheme(), "http" | "https") {
                    bail!(Said::new("e.only_http_and_https_urls_are_supported"));
                }
            }
            Self::Websocket { url, .. } if !url.starts_with("ws://") && !url.starts_with("wss://") => {
                bail!(Said::new("e.a_websocket_url_starts_with_ws_or"))
            }
            Self::Tcp { address } if address.rsplit_once(':').is_none_or(|(_, p)| p.parse::<u16>().is_err()) => {
                bail!(Said::new("e.the_address_must_be_host_port"))
            }
            Self::Resources { cpu: None, memory: None, disk: None } => {
                bail!(Said::new("e.give_at_least_one_limit_cpu_memory"))
            }
            Self::Agent { prompt, .. } if prompt.trim().is_empty() => bail!(Said::new("e.prompt_is_empty")),
            _ => {}
        }
        Ok(())
    }

    /// Look once. `state` carries what must be remembered between looks.
    /// `origin` applies the network rules and the sandbox of the agent. A
    /// command without a directory of its own runs in `dir`.
    pub async fn look(
        &self,
        rt: &Runtime,
        state: &mut Value,
        limit: Duration,
        origin: Option<&Origin>,
        dir: &Path,
        cancel: &CancellationToken,
    ) -> Outcome {
        let work = self.look_inner(rt, state, limit, origin, dir, cancel);
        match tokio::time::timeout(limit + Duration::from_secs(5), work).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => Outcome::Broken(format!("{e:#}")),
            Err(_) => Outcome::Problem(format!("no answer within {}s", limit.as_secs())),
        }
    }

    async fn look_inner(
        &self,
        rt: &Runtime,
        state: &mut Value,
        limit: Duration,
        origin: Option<&Origin>,
        dir: &Path,
        cancel: &CancellationToken,
    ) -> Result<Outcome> {
        use Outcome::*;
        Ok(match self {
            Self::Command { command, shell, cwd } => {
                let mut spec = if command.is_empty() {
                    rt.shell.as_ref().context("no shell is installed")?.command(shell)
                } else {
                    ExecSpec::from_argv(command)?
                };
                let dir = if cwd.is_empty() { dir.to_path_buf() } else { PathBuf::from(cwd) };
                spec = rt.limit(spec, &dir, Some(limit.as_secs().max(1)));
                if let Some(o) = origin {
                    spec = rt.confine_later(spec, o)?;
                }
                let o = spec.run(cancel).await?;
                let all = text::strip_ansi(&format!("{}\n{}", o.stdout, o.stderr));
                let last = all.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("").to_string();
                state["output"] = json!(text::truncate_middle(all.trim(), 8000).0);
                let status = if o.timed_out {
                    format!("timed out after {}s", limit.as_secs())
                } else {
                    format!("exit {}", o.exit_code.map_or_else(|| "by signal".into(), |c| c.to_string()))
                };
                match o.exit_code {
                    Some(0) if !o.timed_out => Healthy(last),
                    // What shells and launchers answer when there is nothing to run.
                    Some(126 | 127) => Broken(format!("{status}: {last}")),
                    _ => Problem(if last.is_empty() { status } else { format!("{status}: {last}") }),
                }
            }
            Self::Process { process, min } => {
                let p = process.clone();
                let own = std::process::id();
                let found = tokio::task::spawn_blocking(move || {
                    let mut s = healix_platform::host::Sampler::new()?;
                    let mut v = s.processes(&p);
                    v.retain(|p| p.pid != own);
                    anyhow::Ok(v)
                })
                .await??;
                if found.len() >= *min {
                    let mb: u64 = found.iter().map(|p| p.memory_mb).sum();
                    Healthy(format!("{} running, {mb} MiB", found.len()))
                } else {
                    Problem(format!("{} of {min} processes matching {process:?}", found.len()))
                }
            }
            Self::File { path } => {
                let p = path.clone();
                let new = tokio::task::spawn_blocking(move || listing(&p)).await??;
                let old = std::mem::replace(&mut state["files"], json!(new));
                let old: BTreeMap<String, String> = match old {
                    Value::Object(_) => serde_json::from_value(old)?,
                    _ => return Ok(Lines(vec![])),
                };
                let mut out = vec![];
                for (f, s) in &new {
                    match old.get(f) {
                        None => out.push(format!("created {f}")),
                        Some(o) if o != s => out.push(format!("changed {f}")),
                        _ => {}
                    }
                }
                out.extend(old.keys().filter(|f| !new.contains_key(*f)).map(|f| format!("deleted {f}")));
                Lines(out)
            }
            Self::Log { path } => {
                // The old position stays if this does not work: whatever is
                // written meanwhile has not been seen yet.
                let (p, mut s) = (path.clone(), state["log"].clone());
                let (lines, s) = tokio::task::spawn_blocking(move || tail(&p, &mut s).map(|l| (l, s))).await??;
                state["log"] = s;
                Lines(lines)
            }
            Self::Http { url, status, contains, headers } => {
                let url = reqwest::Url::parse(url)?;
                let client = if origin.is_some() {
                    healix_agent::tools::checked_client(&rt.config, &url).await?
                } else {
                    healix_providers::http_client().redirect(reqwest::redirect::Policy::limited(5)).build()?
                };
                let mut r = client.get(url).timeout(limit);
                for (k, v) in headers {
                    r = r.header(k, healix_core::secret::resolve(v)?);
                }
                let start = std::time::Instant::now();
                let mut resp = match r.send().await {
                    Ok(r) => r,
                    Err(e) if e.is_builder() => bail!("{}", e.without_url()),
                    Err(e) => return Ok(Problem(format!("{:#}", anyhow::Error::from(e.without_url())))),
                };
                let s = resp.status();
                let good = status.map_or(s.is_success() || s.is_redirection(), |w| s.as_u16() == w);
                if !good {
                    return Ok(Problem(format!("HTTP {s}")));
                }
                if let Some(want) = contains {
                    let mut body = vec![];
                    while let Ok(Some(c)) = resp.chunk().await {
                        body.extend_from_slice(&c);
                        if body.len() > 1024 * 1024 {
                            break;
                        }
                    }
                    if !String::from_utf8_lossy(&body).contains(want.as_str()) {
                        return Ok(Problem(format!("HTTP {s}, but the answer does not contain {want:?}")));
                    }
                }
                Healthy(format!("HTTP {s} in {} ms", start.elapsed().as_millis()))
            }
            Self::Tcp { address } => {
                let start = std::time::Instant::now();
                let connect = async {
                    match origin {
                        Some(_) => connect_checked(rt, address).await,
                        None => Ok(tokio::net::TcpStream::connect(address).await?),
                    }
                };
                match tokio::time::timeout(limit, connect).await {
                    Ok(Ok(_)) => Healthy(format!("connected in {} ms", start.elapsed().as_millis())),
                    Ok(Err(e)) => Problem(format!("{e:#}")),
                    Err(_) => Problem(format!("no connection within {}s", limit.as_secs())),
                }
            }
            Self::Websocket { url, send, contains, .. } => {
                let answer = async {
                    let mut ws = websocket(url, send.as_deref(), origin.map(|_| rt)).await?;
                    let Some(want) = contains else { return anyhow::Ok("connected".to_string()) };
                    while let Some(m) = ws.next().await {
                        if m?.to_text().is_ok_and(|t| t.contains(want.as_str())) {
                            return Ok(format!("received {want:?}"));
                        }
                    }
                    bail!("closed without sending {want:?}")
                };
                match tokio::time::timeout(limit, answer).await {
                    Ok(Ok(m)) => Healthy(m),
                    Ok(Err(e)) => Problem(format!("{e:#}")),
                    Err(_) => Problem(format!("no answer within {}s", limit.as_secs())),
                }
            }
            Self::Resources { cpu, memory, disk } => {
                let u = tokio::task::spawn_blocking(|| {
                    let mut s = healix_platform::host::Sampler::new()?;
                    std::thread::sleep(Duration::from_millis(400));
                    anyhow::Ok(s.usage())
                })
                .await??;
                let all = format!(
                    "cpu {:.0}%, memory {:.0}%, disk {} {:.0}%",
                    u.cpu_percent, u.memory_percent, u.disk, u.disk_percent
                );
                let over =
                    [("cpu", cpu, u.cpu_percent), ("memory", memory, u.memory_percent), ("disk", disk, u.disk_percent)]
                        .iter()
                        .filter_map(|(k, max, v)| {
                            max.filter(|m| v > m).map(|m| format!("{k} {v:.0}% is above {m:.0}%"))
                        })
                        .collect::<Vec<_>>();
                if over.is_empty() { Healthy(all) } else { Problem(over.join(", ")) }
            }
            // Handled where the agent can be reached.
            Self::Stream { .. } | Self::Agent { .. } => bail!("not a check that can be repeated"),
        })
    }
}

pub type WebSocket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Connect only to an address that the policy allows, and to the same one that
/// was looked at.
async fn connect_checked(rt: &Runtime, address: &str) -> Result<tokio::net::TcpStream> {
    let (host, port) = address.rsplit_once(':').context(Said::new("e.the_address_must_be_host_port"))?;
    let host = host.trim_matches(['[', ']']);
    let addrs = healix_agent::tools::checked_addrs(&rt.config, host, port.parse()?).await?;
    let addrs = addrs.with_context(|| format!("cannot resolve {host}"))?;
    Ok(tokio::net::TcpStream::connect(&addrs[..]).await?)
}

/// `rules`: those for the network apply, because an agent chose the address.
pub async fn websocket(url: &str, send: Option<&str>, rules: Option<&Runtime>) -> Result<WebSocket> {
    healix_providers::ensure_tls();
    let (mut ws, _) = match rules {
        None => tokio_tungstenite::connect_async(url).await?,
        Some(rt) => {
            let u = reqwest::Url::parse(url)?;
            let host = u.host_str().with_context(|| format!("{url}: no host"))?;
            let tcp = connect_checked(rt, &format!("{host}:{}", u.port_or_known_default().unwrap_or(80))).await?;
            tokio_tungstenite::client_async_tls(url, tcp).await?
        }
    };
    if let Some(s) = send {
        ws.send(tokio_tungstenite::tungstenite::Message::text(s)).await?;
    }
    Ok(ws)
}

/// Size and time of a file, or of everything in a directory.
fn listing(p: &Path) -> Result<BTreeMap<String, String>> {
    const MAX: usize = 20_000;
    let mark = |m: &std::fs::Metadata| {
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
        format!("{}:{}", m.len(), t.as_nanos())
    };
    let mut out = BTreeMap::new();
    let m = match std::fs::metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e).with_context(|| p.display().to_string()),
    };
    if !m.is_dir() {
        out.insert(p.display().to_string(), mark(&m));
        return Ok(out);
    }
    let mut dirs = vec![p.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = std::fs::symlink_metadata(e.path()) else { continue };
            if m.is_dir() {
                dirs.push(e.path());
            } else {
                out.insert(e.path().display().to_string(), mark(&m));
            }
            if out.len() > MAX {
                bail!("{} holds more than {MAX} files; watch a smaller directory", p.display());
            }
        }
    }
    Ok(out)
}

/// Lines added since the last call. The position survives restarts, and a
/// rotated or truncated file is read from its beginning.
fn tail(p: &Path, state: &mut Value) -> Result<Vec<String>> {
    const MAX_READ: u64 = 1024 * 1024;
    let mut f = match std::fs::File::open(p) {
        Ok(f) => f,
        // It may appear later, and then everything in it is new.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            *state = json!({"pos": 0, "id": ""});
            return Ok(vec![]);
        }
        Err(e) => return Err(e).with_context(|| p.display().to_string()),
    };
    let len = f.metadata()?.len();
    let id = identity(&f, p);
    let Some(mut pos) = state["pos"].as_u64() else {
        *state = json!({"pos": len, "id": id});
        return Ok(vec![]);
    };
    let mut lines = vec![];
    if len < pos || state["id"].as_str().is_some_and(|o| !o.is_empty() && o != id) {
        pos = 0;
    }
    if len - pos > MAX_READ {
        lines.push(format!("[{} bytes skipped]", len - pos - MAX_READ));
        pos = len - MAX_READ;
    }
    f.seek(SeekFrom::Start(pos))?;
    let mut buf = vec![];
    f.take(MAX_READ).read_to_end(&mut buf)?;
    // An unfinished line waits for its end.
    let end = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let whole = if end == 0 && buf.len() as u64 == MAX_READ { buf.len() } else { end };
    let t = text::decode(&buf[..whole], "auto", healix_platform::sys::legacy_encoding_label().and_then(text::encoding));
    lines.extend(t.lines().map(String::from));
    *state = json!({"pos": pos + whole as u64, "id": id});
    Ok(lines)
}

#[cfg(unix)]
fn identity(f: &std::fs::File, _: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    f.metadata().map(|m| format!("{}:{}", m.dev(), m.ino())).unwrap_or_default()
}
#[cfg(not(unix))]
fn identity(f: &std::fs::File, _: &Path) -> String {
    // A new file has a new creation time.
    f.metadata()
        .and_then(|m| m.created())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|t| t.as_nanos().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_tail_survives_rotation_partial_lines_and_restarts() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("앱.log");
        std::fs::write(&p, "old\n").unwrap();
        let mut s = Value::Null;
        assert!(tail(&p, &mut s).unwrap().is_empty(), "existing lines are history");
        let add = |t: &str| {
            use std::io::Write;
            std::fs::OpenOptions::new().append(true).create(true).open(&p).unwrap().write_all(t.as_bytes()).unwrap();
        };
        add("하나\n둘");
        assert_eq!(tail(&p, &mut s).unwrap(), ["하나"]);
        // As after a restart of the daemon.
        let mut s: Value = serde_json::from_str(&s.to_string()).unwrap();
        add(" 끝\n");
        assert_eq!(tail(&p, &mut s).unwrap(), ["둘 끝"]);
        std::fs::rename(&p, d.path().join("앱.log.1")).unwrap();
        assert!(tail(&p, &mut s).unwrap().is_empty());
        add("first line of a new file\n");
        assert_eq!(tail(&p, &mut s).unwrap(), ["first line of a new file"]);
        std::fs::write(&p, "x\n").unwrap();
        assert_eq!(tail(&p, &mut s).unwrap(), ["x"]);
    }
}
