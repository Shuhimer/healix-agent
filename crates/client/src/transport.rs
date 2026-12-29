//! Ways to reach a session server. Each yields the same byte stream.
use crate::proto::RpcError;
use async_trait::async_trait;
use healix_core::config::{RemoteConfig, RemoteTransport};
use healix_core::i18n::{Lang, Said};
use healix_core::{Paths, brand, text};
use healix_platform::exec::Tree;
use healix_platform::ipc::{self, Stream};
use serde_json::Value;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// Field of the line a bridge prints when it is connected.
pub const BRIDGE_READY: &str = "healix-bridge";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// Nothing is listening, or the host cannot be reached. Worth retrying.
    Unavailable,
    /// Credentials were refused.
    Unauthorized,
    /// Different protocol, or no usable program on the other side.
    Incompatible,
    /// The other side is not the daemon that was expected.
    Identity,
    /// The profile cannot work as written.
    Config,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ConnectError {
    pub kind: ErrorKind,
    pub message: String,
    /// What a sentence of ours is made of, as in [`RpcError::data`].
    pub data: serde_json::Value,
}
impl ConnectError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), data: serde_json::Value::Null }
    }
    pub fn said(kind: ErrorKind, said: Said) -> Self {
        let e = RpcError::said(0, said);
        Self { kind, message: e.message, data: e.data }
    }
    pub fn text(&self, lang: Lang) -> String {
        RpcError { code: 0, message: self.message.clone(), data: self.data.clone() }.text(lang)
    }
    /// Whether trying again without a change can help.
    pub fn transient(&self) -> bool {
        self.kind == ErrorKind::Unavailable
    }
}

#[async_trait]
pub trait Connector: Send + Sync {
    async fn open(&self) -> Result<Stream, ConnectError>;
    /// `local`, `ssh`, `kubernetes`, `command` or `memory`.
    fn transport(&self) -> &'static str;
    /// Where it leads, without anything secret.
    fn endpoint(&self) -> String;
    /// Remarks about the target since the last call, e.g. a replaced pod.
    fn notice(&self) -> Option<String> {
        None
    }
}

/// The daemon of this machine and user.
pub struct Local {
    pub address: String,
    own: bool,
}
impl Local {
    pub fn new(paths: &Paths) -> Self {
        Self { address: ipc::address(paths), own: false }
    }
    /// Only if the system says that it is a program of this account.
    pub fn own(paths: &Paths) -> Self {
        Self { address: ipc::address(paths), own: true }
    }
}
#[async_trait]
impl Connector for Local {
    async fn open(&self) -> Result<Stream, ConnectError> {
        let open = if self.own { ipc::connect_own(&self.address).await } else { ipc::connect(&self.address).await };
        open.map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => ConnectError::said(
                ErrorKind::Unauthorized,
                Said::new("e.daemon_of_another_user").with("address", self.address.clone()),
            ),
            _ => ConnectError::said(ErrorKind::Unavailable, Said::new("e.daemon_not_running")),
        })
    }
    fn transport(&self) -> &'static str {
        "local"
    }
    fn endpoint(&self) -> String {
        self.address.clone()
    }
}

/// A server in this process, used by standalone mode and tests.
pub struct Memory(pub Box<dyn Fn() -> Stream + Send + Sync>);
#[async_trait]
impl Connector for Memory {
    async fn open(&self) -> Result<Stream, ConnectError> {
        Ok((self.0)())
    }
    fn transport(&self) -> &'static str {
        "memory"
    }
    fn endpoint(&self) -> String {
        "this process".into()
    }
}

/// A configured remote daemon, reached through a program that carries the
/// protocol on its standard streams: `ssh`, `kubectl` or a custom command.
pub struct Remote {
    pub name: String,
    pub config: RemoteConfig,
    /// Allow the transport program to ask the person at the terminal.
    pub interactive: bool,
    pod: Mutex<PodState>,
}
#[derive(Default)]
struct PodState {
    /// Name, UID and restart count of the pod last connected to.
    last: Option<(String, String, u64)>,
    notice: Option<String>,
}

impl Remote {
    pub fn new(name: &str, config: RemoteConfig, interactive: bool) -> Self {
        Self { name: name.into(), config, interactive, pod: Default::default() }
    }

    /// Accept `user@host[:port]` or an SSH alias as an unconfigured target.
    pub fn parse_ssh(spec: &str) -> Option<RemoteConfig> {
        let (user, rest) = spec.split_once('@')?;
        let (host, port) = match rest.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h, Some(p.parse().ok()?)),
            _ => (rest, None),
        };
        let c = RemoteConfig { host: host.into(), user: user.into(), port, ..Default::default() };
        c.problems().is_empty().then_some(c)
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(self.config.connect_timeout_secs.unwrap_or(20).clamp(1, 600))
    }

    /// Arguments of the bridge on the other side.
    fn bridge(&self) -> Vec<String> {
        let mut v = vec!["bridge".to_string(), "--stdio".into()];
        if self.config.start_daemon {
            v.push("--start-daemon".into());
        }
        if !self.config.remote_home.is_empty() {
            v.extend(["--home".into(), self.config.remote_home.clone()]);
        }
        v
    }

    pub fn ssh_argv(&self) -> Vec<String> {
        let c = &self.config;
        let mut v: Vec<String> = vec!["ssh".into(), "-T".into()];
        let mut opt = |s: String| v.extend(["-o".to_string(), s]);
        opt(format!("ConnectTimeout={}", self.timeout().as_secs()));
        opt("ServerAliveInterval=15".into());
        opt("ServerAliveCountMax=3".into());
        opt("ClearAllForwardings=yes".into());
        opt(format!("ForwardAgent={}", if c.forward_agent { "yes" } else { "no" }));
        if !self.interactive {
            // Never prompt where nobody could answer. Host keys are always verified.
            opt("BatchMode=yes".into());
        }
        if let Some(p) = c.port {
            v.extend(["-p".into(), p.to_string()]);
        }
        if !c.identity_file.is_empty() {
            v.extend(["-i".into(), expand(&c.identity_file)]);
        }
        if !c.jump_host.is_empty() {
            v.extend(["-J".into(), c.jump_host.clone()]);
        }
        if !c.user.is_empty() {
            v.extend(["-l".into(), c.user.clone()]);
        }
        v.extend(["--".into(), c.host.clone(), self.ssh_command()]);
        v
    }

    /// The remote login shell parses this string, so everything is quoted.
    fn ssh_command(&self) -> String {
        let c = &self.config;
        if c.platform == "windows" {
            // Double quotes work in both cmd.exe and PowerShell for these values.
            let q = |s: &str| {
                if s.chars().all(|c| c.is_alphanumeric() || "-_./\\:".contains(c)) {
                    s.into()
                } else {
                    format!("\"{s}\"")
                }
            };
            let exe = if c.executable.is_empty() { brand::BIN_NAME.to_string() } else { c.executable.clone() };
            let args: Vec<String> = self.bridge().iter().map(|a| q(a)).collect();
            return format!("{} {}", q(&exe), args.join(" "));
        }
        let args: Vec<String> = self.bridge().iter().map(|a| sh(a)).collect();
        let args = args.join(" ");
        if !c.executable.is_empty() {
            // A leading `~/` must stay outside the quotes to be expanded.
            let exe = match c.executable.strip_prefix("~/") {
                Some(rest) => format!("\"$HOME\"/{}", sh(rest)),
                None => sh(&c.executable),
            };
            return format!("exec {exe} {args}");
        }
        // Non-interactive shells often lack user directories in PATH.
        let b = brand::BIN_NAME;
        let script = format!(
            "PATH=\"$PATH:$HOME/.local/bin:$HOME/.cargo/bin:/usr/local/bin:/opt/{b}/bin\"; export PATH; \
             command -v {b} >/dev/null 2>&1 || {{ echo '{b} is not installed on this host' >&2; exit 127; }}; exec {b} {args}"
        );
        format!("exec sh -c {}", sh(&script))
    }

    fn kubectl(&self) -> Vec<String> {
        let c = &self.config;
        let mut v = vec!["kubectl".to_string()];
        for (k, x) in [
            ("--kubeconfig", expand(&c.kubeconfig)),
            ("--context", c.context.clone()),
            ("--namespace", c.namespace.clone()),
        ] {
            if !x.is_empty() {
                v.push(format!("{k}={x}"));
            }
        }
        v.push(format!("--request-timeout={}s", self.timeout().as_secs()));
        v
    }

    /// Find the one pod this profile means and check that it is ready.
    async fn pod(&self) -> Result<String, ConnectError> {
        let c = &self.config;
        let mut argv = self.kubectl();
        argv.extend(["get".into(), "pods".into(), "-o".into(), "json".into()]);
        if c.selector.is_empty() {
            argv.push(format!("--field-selector=metadata.name={}", c.pod));
        } else {
            argv.push(format!("--selector={}", c.selector));
        }
        let fail = |m: String| ConnectError::new(classify(&m), m);
        let out = Command::new(&argv[0]).args(&argv[1..]).stdin(Stdio::null()).kill_on_drop(true).output();
        let out = tokio::time::timeout(self.timeout() + Duration::from_secs(5), out)
            .await
            .map_err(|_| ConnectError::said(ErrorKind::Unavailable, Said::new("e.kubectl_timeout")))?
            .map_err(|e| {
                ConnectError::said(
                    ErrorKind::Config,
                    Said::new("e.cannot_run").with("program", "kubectl").with("error", e.to_string()),
                )
            })?;
        if !out.status.success() {
            return Err(fail(String::from_utf8_lossy(&out.stderr).trim().to_string()));
        }
        let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| {
            ConnectError::said(ErrorKind::Incompatible, Said::new("e.unexpected_kubectl_output").with("error", e))
        })?;
        let running: Vec<&Value> = v["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["status"]["phase"] == "Running" && p["metadata"]["deletionTimestamp"].is_null())
            .collect();
        let what = if c.selector.is_empty() { format!("pod {}", c.pod) } else { format!("selector {}", c.selector) };
        let p = match running[..] {
            [p] => p,
            [] => {
                return Err(ConnectError::said(
                    ErrorKind::Unavailable,
                    Said::new("e.no_running_pod").with("what", what.clone()),
                ));
            }
            _ => {
                let names: Vec<&str> = running.iter().filter_map(|p| p["metadata"]["name"].as_str()).collect();
                let m = Said::new("e.several_pods").with("what", what.clone()).with("names", names.join(", "));
                return Err(ConnectError::said(ErrorKind::Config, m));
            }
        };
        let name = p["metadata"]["name"].as_str().unwrap_or_default().to_string();
        let uid = p["metadata"]["uid"].as_str().unwrap_or_default().to_string();
        let restarts = p["status"]["containerStatuses"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| c.container.is_empty() || s["name"] == c.container.as_str())
            .filter_map(|s| s["restartCount"].as_u64())
            .sum();
        let mut st = self.pod.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((n, u, r)) = &st.last {
            if *u != uid {
                st.notice = Some(format!("pod {n} was replaced by {name}"));
            } else if *r != restarts {
                st.notice = Some(format!("the container in pod {name} was restarted"));
            }
        }
        st.last = Some((name.clone(), uid, restarts));
        Ok(name)
    }

    pub async fn argv(&self) -> Result<Vec<String>, ConnectError> {
        let c = &self.config;
        if let Some(p) = c.problems().first() {
            return Err(ConnectError::new(ErrorKind::Config, p.clone()));
        }
        Ok(match c.transport {
            RemoteTransport::Ssh => self.ssh_argv(),
            RemoteTransport::Command => c.command.clone(),
            RemoteTransport::Kubernetes => {
                let pod = self.pod().await?;
                let mut v = self.kubectl();
                // The request timeout would end the stream.
                v.retain(|a| !a.starts_with("--request-timeout"));
                v.extend(["exec".into(), "-i".into(), pod]);
                if !c.container.is_empty() {
                    v.push(format!("--container={}", c.container));
                }
                v.push("--".into());
                v.push(if c.executable.is_empty() { brand::BIN_NAME.into() } else { c.executable.clone() });
                v.extend(self.bridge());
                v
            }
        })
    }
}

#[async_trait]
impl Connector for Remote {
    async fn open(&self) -> Result<Stream, ConnectError> {
        // The pod lookup has its own deadline.
        let argv = self.argv().await?;
        // A person may need time to answer a prompt.
        let limit = if self.interactive { Duration::from_secs(180) } else { self.timeout() + Duration::from_secs(10) };
        spawn_bridge(&argv, limit).await
    }
    fn transport(&self) -> &'static str {
        match self.config.transport {
            RemoteTransport::Ssh => "ssh",
            RemoteTransport::Kubernetes => "kubernetes",
            RemoteTransport::Command => "command",
        }
    }
    fn endpoint(&self) -> String {
        let c = &self.config;
        match c.transport {
            RemoteTransport::Ssh => {
                let user = if c.user.is_empty() { String::new() } else { format!("{}@", c.user) };
                let port = c.port.map(|p| format!(":{p}")).unwrap_or_default();
                format!("{user}{}{port}", c.host)
            }
            RemoteTransport::Kubernetes => {
                let part = |s: &str| if s.is_empty() { "default".to_string() } else { s.to_string() };
                let pod = if c.selector.is_empty() { c.pod.clone() } else { format!("[{}]", c.selector) };
                format!("{}/{}/{pod}", part(&c.context), part(&c.namespace))
            }
            RemoteTransport::Command => c.command.first().cloned().unwrap_or_default(),
        }
    }
    fn notice(&self) -> Option<String> {
        self.pod.lock().unwrap_or_else(|e| e.into_inner()).notice.take()
    }
}

fn sh(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c)) {
        return s.into();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn expand(p: &str) -> String {
    match p.strip_prefix("~/").zip(std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok()) {
        Some((rest, home)) => format!("{home}/{rest}"),
        None => p.into(),
    }
}

/// What a transport program's error message means.
fn classify(m: &str) -> ErrorKind {
    let l = m.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| l.contains(w));
    if has(&["host key verification failed", "remote host identification has changed"]) {
        ErrorKind::Identity
    } else if has(&["permission denied", "unauthorized", "forbidden", "authentication failed", "must be logged in"]) {
        ErrorKind::Unauthorized
    } else if has(&[
        "not installed on this host",
        "executable file not found",
        "command not found",
        "is not recognized",
    ]) {
        ErrorKind::Incompatible
    } else if has(&["context was not found", "does not exist", "invalid configuration"]) {
        ErrorKind::Config
    } else {
        ErrorKind::Unavailable
    }
}

/// The child's streams; the process tree ends with the value.
struct ProcessStream {
    out: BufReader<ChildStdout>,
    input: ChildStdin,
    tree: Tree,
    _child: Child,
}
impl Drop for ProcessStream {
    fn drop(&mut self) {
        self.tree.kill();
    }
}
impl AsyncRead for ProcessStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.out).poll_read(cx, buf)
    }
}
impl AsyncWrite for ProcessStream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.input).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.input).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.input).poll_shutdown(cx)
    }
}

/// Start a transport program and wait until the bridge at its far end is ready.
pub async fn spawn_bridge(argv: &[String], limit: Duration) -> Result<Stream, ConnectError> {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x200); // CREATE_NEW_PROCESS_GROUP: our Ctrl+C is not for the transport.
    let mut child = cmd.spawn().map_err(|e| {
        ConnectError::said(
            ErrorKind::Config,
            Said::new("e.cannot_run").with("program", argv[0].clone()).with("error", e.to_string()),
        )
    })?;
    let tree = Tree::attach(&child);
    let errors = Arc::new(Mutex::new(String::new()));
    let (Some(out), Some(input), Some(mut err)) = (child.stdout.take(), child.stdin.take(), child.stderr.take()) else {
        return Err(ConnectError::said(
            ErrorKind::Config,
            Said::new("e.the_transport_program_has_no_standard_streams"),
        ));
    };
    let sink = errors.clone();
    let reader = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = err.read(&mut buf).await {
            let t = String::from_utf8_lossy(&buf[..n]).into_owned();
            tracing::debug!("transport: {}", t.trim_end());
            let mut s = sink.lock().unwrap_or_else(|e| e.into_inner());
            if s.len() < 16 * 1024 {
                s.push_str(&t);
            }
        }
    });
    let mut stream = ProcessStream { out: BufReader::new(out), input, tree, _child: child };
    let wait = async {
        // Login scripts may print text before the bridge starts.
        for _ in 0..200 {
            let mut line = String::new();
            if (&mut stream.out).take(64 * 1024).read_line(&mut line).await.unwrap_or(0) == 0 {
                break;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && !v[BRIDGE_READY].is_null()
            {
                return match v["error"].as_str() {
                    None => Ok(()),
                    Some(e) => Err(ConnectError::new(
                        if v["kind"] == "unauthorized" { ErrorKind::Unauthorized } else { ErrorKind::Unavailable },
                        text::fit(&text::strip_ansi(e), 500),
                    )),
                };
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), reader).await;
        let e = text::strip_ansi(errors.lock().unwrap_or_else(|e| e.into_inner()).trim());
        let last: Vec<&str> = e.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect();
        Err(match last.is_empty() {
            true => ConnectError::said(
                classify(&e),
                Said::new("e.ended_without_connecting").with("program", argv[0].clone()),
            ),
            false => ConnectError::new(classify(&e), healix_core::redact::redact(&last.join(" "))),
        })
    };
    match tokio::time::timeout(limit, wait).await {
        Ok(Ok(())) => Ok(Box::new(stream)),
        Ok(Err(e)) => Err(e),
        Err(_) => {
            let m = format!("no connection within {}s", limit.as_secs());
            Err(ConnectError::new(ErrorKind::Unavailable, m))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_arguments_are_safe_and_quoted() {
        let mut c = Remote::parse_ssh("dev@host:2222").unwrap();
        c.remote_home = "/srv/내 데이터; rm -rf /".into();
        let r = Remote::new("r", c.clone(), false);
        let v = r.ssh_argv();
        let all = v.join("\n");
        assert!(all.contains("BatchMode=yes") && all.contains("ForwardAgent=no") && all.contains("-p\n2222"));
        assert!(!all.contains("StrictHostKeyChecking"));
        assert_eq!(v[v.len() - 2], "host");
        assert!(
            v[v.len() - 1].starts_with("exec sh -c '") && v[v.len() - 1].contains(r"'\''/srv/내 데이터; rm -rf /'\''")
        );
        assert!(Remote::parse_ssh("a@-oProxyCommand=x").is_none());
        assert!(Remote::parse_ssh("plain").is_none());
        c.platform = "windows".into();
        c.executable = r"C:\Program Files\healix\healix.exe".into();
        c.remote_home = String::new();
        let w = Remote::new("r", c, true).ssh_argv();
        assert_eq!(w.last().unwrap(), r#""C:\Program Files\healix\healix.exe" bridge --stdio"#);
        assert!(!w.contains(&"BatchMode=yes".to_string()));
    }

    #[test]
    fn errors_are_classified() {
        for (m, k) in [
            ("Host key verification failed.", ErrorKind::Identity),
            ("a@b: Permission denied (publickey).", ErrorKind::Unauthorized),
            ("healix is not installed on this host", ErrorKind::Incompatible),
            ("error: context was not found for specified context: x", ErrorKind::Config),
            ("connect to host x port 22: Connection refused", ErrorKind::Unavailable),
        ] {
            assert_eq!(classify(m), k, "{m}");
        }
    }
}
