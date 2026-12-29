//! Model Context Protocol client. Each server is isolated: one that fails to
//! start or respond only makes its own tools unavailable.
mod auth;
use crate::policy::{Assessment, Risk};
use crate::runtime::Runtime;
use crate::session::Session;
use crate::tool::{Tool, ToolCtx, ToolOutput, s, summarize};
use anyhow::{Context, Result, anyhow, bail};
use healix_core::config::{McpServerConfig, parse_risk};
use healix_core::i18n::Said;
use healix_core::mcp_json;
use healix_core::redact::{MASK, redact};
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{CallToolRequestParams, ReadResourceRequestParams};
use rmcp::service::{ClientInitializeError, RoleClient, RunningService, ServiceError, ServiceExt};
use rmcp::transport::streamable_http_client::{
    AuthRequiredError, StreamableHttpClientTransportConfig, StreamableHttpError,
};
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

type Client = RunningService<RoleClient, ()>;

#[derive(Default)]
struct Server {
    client: Option<Arc<Client>>,
    tools: usize,
    error: Option<String>,
    /// The same as a sentence that a client can translate, if it is one.
    said: Option<Said>,
    login_required: bool,
    grant: Option<auth::Grant>,
    failures: u32,
    retry_at: Option<Instant>,
}

impl Server {
    fn disconnect(&mut self) {
        if let Some(c) = self.client.take() {
            c.cancellation_token().cancel();
        }
    }
    /// Forget a login, and with it the tools that only it could show.
    fn log_out(&mut self, rt: &Runtime, name: &str) {
        self.disconnect();
        *self = Server { login_required: true, ..Default::default() };
        rt.registry.remove_prefix(&format!("mcp__{name}__"), None);
    }
}

#[derive(Debug, Default, Serialize)]
pub struct McpStatus {
    pub server: String,
    /// `user`, or `project` for one from the `.mcp.json` of a project.
    pub scope: &'static str,
    /// `connecting`, `login_required`, `connected`, `ready` (not started yet), `failed`, `off`, `unapproved`,
    /// `refused` or `invalid`.
    pub state: &'static str,
    /// What is started or contacted.
    pub target: String,
    pub tools: usize,
    pub error: Option<String>,
    /// The name and values of `error`, for a client with another language.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub error_say: Value,
    /// Identifies what a person is asked about.
    pub fingerprint: Option<String>,
    /// The entry of a project as written, without known secrets.
    pub entry: Option<Value>,
}

/// One server in use. Those of a project exist only for sessions there.
struct Slot {
    cfg: McpServerConfig,
    server: Mutex<Server>,
    stop: CancellationToken,
    pending: Mutex<Option<(u64, auth::Pending)>>,
}
type Key = (Option<PathBuf>, String);

#[derive(Default)]
pub struct Mcp {
    slots: RwLock<BTreeMap<Key, Arc<Slot>>>,
}

/// What a server or the connection to it said, so nothing that this program words.
#[derive(Debug)]
struct Outside(String);
impl std::fmt::Display for Outside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Outside {}

/// The words of an error of a server or of the library, for the model or a person.
fn from_outside(cfg: &McpServerConfig, e: impl std::error::Error + Send + Sync + 'static) -> Outside {
    Outside(without_keys(cfg, &format!("{:#}", anyhow::Error::new(e))))
}

/// A text without what the address of its server may hold, such as a key.
fn without_keys(cfg: &McpServerConfig, text: &str) -> String {
    let (mut text, url) = (text.to_string(), cfg.url.as_str());
    let shown = shown_url(url);
    // The library writes it in its own form, and without the user.
    let read = reqwest::Url::parse(url).ok();
    let bare = read.clone().map(|mut u| {
        let _ = (u.set_username(""), u.set_password(None));
        u.set_fragment(None);
        u
    });
    let forms = [Some(url.to_string()), read.map(String::from), bare.clone().map(String::from)];
    for f in forms.into_iter().flatten().filter(|f| !f.is_empty() && !shown.contains(f.as_str())) {
        text = text.replace(&f, &shown);
    }
    // A server may repeat only the path, as in "/mcp?key=... not found".
    if let Some(q) = bare.as_ref().and_then(|u| u.query()).filter(|q| !q.is_empty()) {
        text = text.replace(&format!("?{q}"), "?…");
    }
    let long = |p: &&str| p.len() > LONG;
    for part in bare.iter().flat_map(|u| u.path().split('/')).filter(long) {
        text = text.replace(part, "…");
    }
    redact(&text)
}

/// Whether an error has words of a server in it.
pub(crate) fn outside(e: &anyhow::Error) -> bool {
    e.is::<Outside>() || e.downcast_ref::<Said>().is_some_and(|s| s.key == "e.mcp_server")
}

/// An error as the result of a call, marked if the words are not our own.
pub(crate) fn failed_call(e: anyhow::Error) -> Result<ToolOutput> {
    if outside(&e) { Ok(ToolOutput::external(format!("Error: {e:#}")).error(true)) } else { Err(e) }
}

/// Whether a server answered that it wants other credentials (401). Its text
/// and address do not count: anything can stand there.
fn unauthorized(e: &anyhow::Error) -> bool {
    fn transport(e: &(dyn std::error::Error + 'static)) -> bool {
        let mut next = Some(e);
        while let Some(e) = next {
            // Without a challenge the library has no type for it, but it writes
            // the status itself, before what the server said.
            let bare = e.downcast_ref::<StreamableHttpError<reqwest::Error>>().is_some_and(
                |e| matches!(e, StreamableHttpError::UnexpectedServerResponse(t) if t.starts_with("HTTP 401 ")),
            );
            if bare || e.is::<AuthRequiredError>() {
                return true;
            }
            next = e.source();
        }
        false
    }
    fn start(e: &ClientInitializeError) -> bool {
        match e {
            ClientInitializeError::TransportError { error, .. } => transport(error.error.as_ref()),
            ClientInitializeError::LegacyFallbackFailed { fallback, .. } => start(fallback),
            _ => false,
        }
    }
    e.downcast_ref::<ClientInitializeError>().is_some_and(start)
        || matches!(e.downcast_ref::<ServiceError>(), Some(ServiceError::TransportSend(d)) if transport(d.error.as_ref()))
}

/// Whether a person can log in to a server: one of their own settings that has
/// no credentials there.
fn takes_login(project: Option<&Path>, c: &McpServerConfig) -> bool {
    project.is_none() && !c.url.is_empty() && c.auth_token.is_none() && c.headers.is_empty()
}

/// What is started or contacted, for everybody who may look. The settings may
/// hold a key in an argument or in an address.
fn target(c: &McpServerConfig) -> String {
    let secret = |name: &str| {
        let n = name.to_lowercase();
        ["token", "secret", "password", "passwd", "key", "credential", "auth"].iter().any(|s| n.contains(s))
    };
    let mut out = vec![];
    // Whether the argument before is an option that announces a secret.
    let mut hide = false;
    for a in &c.command {
        let (name, value) = a.split_once('=').map_or((a.as_str(), None), |(n, v)| (n, Some(v)));
        out.push(match value {
            // A secret may begin with a dash too; an option is short or has two.
            _ if hide && (!a.starts_with('-') || a.len() > 2 && !a.starts_with("--")) => MASK.into(),
            _ if a.contains("://") && !a.contains(char::is_whitespace) => shown_url(a),
            Some(_) if secret(name) => format!("{name}={MASK}"),
            // A header, as in `-H "X-Api-Key: …"`.
            _ if a.split_once(": ").is_some_and(|(n, _)| secret(n)) => {
                format!("{}: {MASK}", a.split_once(": ").map_or("", |(n, _)| n))
            }
            _ => a.clone(),
        });
        hide = value.is_none() && a.starts_with('-') && secret(name);
    }
    redact(&if c.command.is_empty() { shown_url(&c.url) } else { out.join(" ") })
}

/// A part of a path with more letters than this can be a key.
const LONG: usize = 15;

/// An address without the parts that may be a secret.
fn shown_url(s: &str) -> String {
    // It may stand behind the name of an option.
    let at = s.find("://").map_or(0, |i| s[..i].rfind('=').map_or(0, |e| e + 1));
    let Ok(u) = reqwest::Url::parse(&s[at..]) else { return MASK.into() };
    let path: Vec<&str> = u.path().split('/').map(|p| if p.len() > LONG { "…" } else { p }).collect();
    let port = u.port().map_or(String::new(), |p| format!(":{p}"));
    let user = if u.username().is_empty() { "" } else { "…@" };
    let query = if u.query().is_some() { "?…" } else { "" };
    let host = u.host_str().unwrap_or("");
    format!("{}{}://{user}{host}{port}{}{query}", &s[..at], u.scheme(), path.join("/"))
}

/// Where the answer to an entry of a project is kept.
fn answer_key(workspace: &Path, fingerprint: &str) -> String {
    let ws = crate::policy::normalize(workspace);
    format!("mcp.project.{}.{fingerprint}", healix_core::sha256_hex(ws.to_string_lossy().as_bytes()))
}

/// Remember what a person said about one entry of a project's file. Any change
/// of the entry makes it a new question.
pub fn answer(rt: &Runtime, workspace: &Path, name: &str, fingerprint: &str, yes: bool) -> Result<()> {
    let all = mcp_json::load(workspace).map_err(anyhow::Error::msg)?;
    let e = all.iter().find(|e| e.name == name).with_context(|| {
        Said::new("e.mcp_not_in_file").with("name", format!("{:?}", name)).with("file", mcp_json::FILE)
    })?;
    if e.fingerprint() != fingerprint {
        bail!(Said::new("e.has_changed_in_the_meantime_look_at").with("file", mcp_json::FILE));
    }
    rt.db.set(&answer_key(workspace, fingerprint), if yes { "yes" } else { "no" })?;
    if !yes {
        // One that runs already ends now, however the directory was written.
        let same = |p: &PathBuf| crate::policy::normalize(p) == crate::policy::normalize(workspace);
        let places: std::collections::BTreeSet<PathBuf> =
            rt.mcp.slots().into_keys().filter_map(|k| k.0).filter(same).collect();
        places.iter().for_each(|p| rt.mcp.sync(rt, p));
    }
    Ok(())
}

impl Mcp {
    /// The server that a tool belongs to. A name may itself contain `__`.
    pub fn server_of(&self, tool: &str) -> Option<String> {
        let rest = tool.strip_prefix("mcp__")?;
        let ours = |n: &String| rest.strip_prefix(n.as_str()).is_some_and(|r| r.starts_with("__"));
        let known = self.slots().into_keys().map(|k| k.1).filter(ours).max_by_key(String::len);
        known.or_else(|| Some(rest.split_once("__")?.0.into()))
    }
    // Before discovery the model can still search for a server by name.
    // Include only enabled, approved servers for this workspace.
    pub(crate) fn prefixes(&self, workspace: &Path) -> Vec<String> {
        self.slots()
            .into_keys()
            .filter(|(scope, name)| {
                scope.as_deref().is_none_or(|p| p == workspace)
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
            .map(|(_, name)| format!("mcp__{name}__"))
            .collect()
    }

    fn slots(&self) -> BTreeMap<Key, Arc<Slot>> {
        self.slots.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Entries of the project's file with the answer to each.
    fn proposed(rt: &Runtime, workspace: &Path) -> (Vec<(mcp_json::Entry, Option<bool>)>, Option<String>) {
        match mcp_json::load(workspace) {
            Ok(v) => {
                let known = |e: &mcp_json::Entry| {
                    let a = rt.db.get(&answer_key(workspace, &e.fingerprint())).ok().flatten();
                    a.map(|a| a == "yes")
                };
                (v.into_iter().map(|e| (known(&e), e)).map(|(k, e)| (e, k)).collect(), None)
            }
            Err(e) => (vec![], Some(e)),
        }
    }

    /// What the servers of this directory say that a person has allowed.
    pub(crate) fn text(rt: &Runtime, workspace: &Path) -> Result<String> {
        // Nothing is read where nobody has.
        let any = format!("{}*", answer_key(workspace, ""));
        if rt.db.count("SELECT count(*) FROM kv WHERE key GLOB ?1", [any])? == 0 {
            return Ok(String::new());
        }
        let all = Self::proposed(rt, workspace).0.into_iter().filter(|(_, answer)| *answer == Some(true));
        Ok(all.map(|(e, _)| e.raw.to_string()).collect())
    }

    /// Bring the servers in line with the settings and with what the project
    /// proposes and a person allowed.
    fn sync(&self, rt: &Runtime, workspace: &Path) {
        let own = rt.external.current();
        let mut want: BTreeMap<Key, McpServerConfig> =
            own.mcp.iter().filter(|(_, c)| c.enabled).map(|(n, c)| ((None, n.clone()), c.clone())).collect();
        for (e, answer) in Self::proposed(rt, workspace).0 {
            // A project cannot replace a server of the person.
            if answer == Some(true) && !own.mcp.contains_key(&e.name) {
                match e.config(&|n| rt.config.shared.env.get(n).cloned().or_else(|| std::env::var(n).ok())) {
                    Ok(c) => {
                        want.insert((Some(workspace.into()), e.name), c);
                    }
                    Err(m) => tracing::warn!(server = e.name, "{}: {m}", mcp_json::FILE),
                }
            }
        }
        let mut slots = self.slots.write().unwrap_or_else(|e| e.into_inner());
        slots.retain(|k, s| {
            let ours = k.0.is_none() || k.0.as_deref() == Some(workspace);
            let keep = !ours || want.get(k) == Some(&s.cfg);
            if !keep {
                s.stop.cancel();
                rt.registry.remove_prefix(&format!("mcp__{}__", k.1), k.0.as_deref());
                if let Ok(mut s) = s.server.try_lock() {
                    s.disconnect();
                } else if let Ok(h) = tokio::runtime::Handle::try_current() {
                    // Somebody looks at it, or is about to give up.
                    let s = s.clone();
                    h.spawn(async move { s.server.lock().await.disconnect() });
                }
            }
            keep
        });
        for (k, cfg) in want {
            slots.entry(k).or_insert_with(|| {
                Arc::new(Slot {
                    cfg,
                    server: Default::default(),
                    stop: CancellationToken::new(),
                    pending: Mutex::default(),
                })
            });
        }
        let any = !slots.is_empty();
        drop(slots);
        if any && rt.registry.get("mcp_list_resources", workspace).is_none() {
            for t in resource_tools() {
                rt.registry.add(t);
            }
        }
    }

    fn find(&self, workspace: &Path, name: &str) -> Result<(Key, Arc<Slot>)> {
        let mut slots = self.slots();
        for scope in [None, Some(workspace.to_path_buf())] {
            let k = (scope, name.to_string());
            if let Some(s) = slots.remove(&k) {
                return Ok((k, s));
            }
        }
        bail!(Said::new("e.no_mcp_server_is_in_use_here").with("name", format!("{:?}", name)))
    }

    async fn open(
        &self,
        rt: &Runtime,
        cfg: &McpServerConfig,
        project: Option<&Path>,
        bearer: Option<String>,
    ) -> Result<Client> {
        // The operator's settings may refer to secrets. A project's file may
        // not: such a reference can start a program.
        let value = |v: &String| -> Result<String> {
            let refers = project.is_none() && healix_core::secret::validate(v).is_ok();
            Ok(if refers { healix_core::secret::resolve(v)? } else { v.clone() })
        };
        if !cfg.url.is_empty() {
            let mut t = StreamableHttpClientTransportConfig::with_uri(cfg.url.clone());
            if let Some(r) = &cfg.auth_token {
                t = t.auth_header(healix_core::secret::resolve(r)?);
            }
            for (k, v) in &cfg.headers {
                let mut v =
                    HeaderValue::from_str(&value(v)?).with_context(|| Said::new("e.mcp_header").with("name", k))?;
                v.set_sensitive(true);
                t.custom_headers.insert(HeaderName::from_bytes(k.as_bytes())?, v);
            }
            let http = if let Some(token) = bearer {
                t = t.auth_header(token);
                auth::checked(&rt.config, &reqwest::Url::parse(&cfg.url)?).await?
            } else {
                healix_providers::http_client().redirect(reqwest::redirect::Policy::none()).build()?
            };
            return Ok(().serve(StreamableHttpClientTransport::with_client(http, t)).await?);
        }
        let (prog, args) = cfg.command.split_first().context("no command")?;
        // On Windows npm-style launchers are .cmd files that need their full path.
        let exe =
            healix_platform::which(prog).with_context(|| Said::new("e.is_not_installed").with("program", prog))?;
        let mut cmd = tokio::process::Command::new(exe);
        cmd.args(args);
        if let Some(ws) = project {
            cmd.current_dir(ws);
        }
        let mut scrub = rt.config.execution.scrub_env.clone();
        scrub.extend(rt.external.current().secret_env.iter().cloned());
        let probe = healix_platform::ExecSpec { scrub, ..healix_platform::ExecSpec::new("", [""; 0]) };
        for name in probe.scrubbed_names() {
            cmd.env_remove(name);
        }
        cmd.envs(healix_platform::shell::only_from_path());
        for (k, v) in &cfg.env {
            cmd.env(k, value(v)?);
        }
        cmd.env(healix_core::brand::env_name(healix_core::brand::AGENT_CHILD_SUFFIX), "1");
        let (t, _) = TokioChildProcess::builder(cmd).stderr(std::process::Stdio::null()).spawn()?;
        Ok(().serve(t).await?)
    }

    /// The same as `connect`, until somebody cancels it. That is no fault of the
    /// server, so the next one who needs it tries at once.
    async fn client(
        &self,
        rt: &Runtime,
        session: &Session,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<Arc<Client>> {
        let (_, slot) = self.find(&session.workspace, name)?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => bail!(Said::new("e.cancelled_before_it_began")),
            _ = slot.stop.cancelled() => bail!(Said::new("e.no_mcp_server_is_in_use_here").with("name",name)),
            r = self.connect(rt, &session.workspace, name, Some(&session.id)) => r,
        }
    }

    /// Return a live connection, reconnecting with backoff if necessary.
    async fn connect(&self, rt: &Runtime, workspace: &Path, name: &str, session: Option<&str>) -> Result<Arc<Client>> {
        let ((scope, _), slot) = self.find(workspace, name)?;
        let cfg = &slot.cfg;
        let limit = Duration::from_secs(cfg.timeout_secs);
        let deadline = tokio::time::Instant::now() + limit;
        let late = |_| Said::new("e.mcp_no_answer").with("name", name).with("seconds", limit.as_secs());
        let mut s = tokio::time::timeout_at(deadline, slot.server.lock()).await.map_err(late)?;
        let login = || Said::new("e.mcp_login_required").with("name", name);
        let mut bearer = None;
        if let Some(grant) = &mut s.grant {
            // Others notice as well that nobody can use it any more.
            if grant.over() {
                s.log_out(rt, name);
                bail!(login());
            }
            // Check ownership even on the fast path for a live connection.
            if session != Some(grant.session.as_str()) || rt.external.current().mcp.get(name) != Some(cfg) {
                bail!(login());
            }
            let Ok((token, changed)) = tokio::time::timeout_at(deadline, grant.token()).await.map_err(late)? else {
                s.log_out(rt, name);
                bail!(login());
            };
            if changed {
                s.disconnect();
            }
            bearer = Some(token);
        } else if s.login_required && session.is_some() {
            bail!(login());
        }

        if let Some(c) = &s.client {
            if !c.is_closed() {
                return Ok(c.clone());
            }
            s.client = None;
        }
        if let Some(t) = s.retry_at.filter(|t| *t > Instant::now() && session.is_some()) {
            let wait = (t - Instant::now()).as_secs() + 1;
            let text = format!("{} (next attempt in {wait}s)", s.error.as_deref().unwrap_or("unavailable"));
            // Without words of our own it is what the server said.
            if s.said.is_none() {
                bail!(Outside(text));
            }
            bail!(text);
        }
        let opened = tokio::time::timeout_at(deadline, async {
            let c = self.open(rt, cfg, scope.as_deref(), bearer).await?;
            let tools = c.list_all_tools().await?;
            Ok::<_, anyhow::Error>((c, tools))
        })
        .await
        .unwrap_or_else(|_| Err(anyhow!(Said::new("e.did_not_answer_within_s").with("seconds", limit.as_secs()))));
        match opened {
            Ok((c, tools)) => {
                let c = Arc::new(c);
                // Keep the slot stable until registration is complete. Revoked
                // project entries must never put their tools back.
                let slots = self.slots.read().unwrap_or_else(|e| e.into_inner());
                if !slots.get(&(scope.clone(), name.into())).is_some_and(|x| Arc::ptr_eq(x, &slot)) {
                    c.cancellation_token().cancel();
                    bail!(Said::new("e.no_mcp_server_is_in_use_here").with("name", name));
                }
                let prefix = format!("mcp__{name}__");
                rt.registry.remove_prefix(&prefix, scope.as_deref());
                let mut n = 0;
                for t in tools {
                    match adapt(name, &prefix, cfg, &t) {
                        Ok(t) => {
                            rt.registry.add(t.only_in(scope.clone()));
                            n += 1;
                        }
                        Err(e) => tracing::warn!(server = name, tool = %t.name, "skipped MCP tool: {e:#}"),
                    }
                }
                *s = Server { client: Some(c.clone()), tools: n, grant: s.grant.take(), ..Default::default() };
                Ok(c)
            }
            Err(e) => {
                s.failures += 1;
                s.retry_at = Some(Instant::now() + Duration::from_secs(2u64.pow(s.failures.min(8))));
                let error = format!("{e:#}");
                if unauthorized(&e) {
                    let said = if takes_login(scope.as_deref(), cfg) {
                        s.log_out(rt, name);
                        login()
                    } else {
                        // Nobody can log in there, so it is tried again later.
                        Said::new("e.mcp_refused").with("name", name)
                    };
                    s.error = Some(said.to_string());
                    s.said = Some(said.clone());
                    bail!(said);
                }
                let error = without_keys(cfg, &error);
                s.error = Some(error.clone());
                s.said = e.downcast_ref::<Said>().filter(|_| error == format!("{e:#}")).cloned();
                // The two faults that a person can correct have their own words.
                let said = match e.downcast_ref::<Said>().map(|q| (q.key, q.arg())) {
                    Some(("e.is_not_installed", program)) => {
                        Said::new("e.mcp_not_installed").with("name", name).with("program", program)
                    }
                    Some(("e.did_not_answer_within_s", seconds)) => {
                        Said::new("e.mcp_no_answer").with("name", name).with("seconds", seconds)
                    }
                    _ => Said::new("e.mcp_server").with("name", name).with("error", error),
                };
                bail!(said)
            }
        }
    }

    /// Start discovery without holding up the first model request. A slot
    /// serializes discovery for callers in other sessions.
    pub(crate) fn start(&self, rt: &Arc<Runtime>, session: &Arc<Session>, cancel: &CancellationToken) {
        self.sync(rt, &session.workspace);
        for ((scope, name), slot) in self.slots() {
            if scope.is_some_and(|p| p != session.workspace) || slot.server.try_lock().is_err() {
                continue;
            }
            let (rt, session, cancel) = (rt.clone(), session.clone(), cancel.clone());
            tokio::spawn(async move {
                let _ = rt.mcp.client(&rt, &session, &name, &cancel).await;
            });
        }
    }

    /// Wait only for a named server. Discovery never authorizes a tool;
    /// the usual schema, permission and approval checks still follow.
    pub(crate) async fn wait_for(
        &self,
        rt: &Runtime,
        session: &Session,
        query: &str,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let query = query.trim();
        let Some(name) = self.server_of(query).or_else(|| query.split_whitespace().next().map(String::from)) else {
            return Ok(());
        };
        if self.find(&session.workspace, &name).is_ok() {
            self.client(rt, session, &name, cancel).await?;
        }
        Ok(())
    }

    /// Start or contact one server now, for a person who wants to see it work.
    pub async fn test(&self, rt: &Runtime, workspace: &Path, name: &str) -> Result<Vec<String>> {
        self.sync(rt, workspace);
        let (_, slot) = self.find(workspace, name)?;
        let c = tokio::select! {
            biased;
            _ = slot.stop.cancelled() => bail!(Said::new("e.no_mcp_server_is_in_use_here").with("name", name)),
            c = self.connect(rt, workspace, name, None) => c?,
        };
        let tools = c
            .list_all_tools()
            .await
            .map_err(|e| Said::new("e.mcp_server").with("name", name).with("error", from_outside(&slot.cfg, e)))?;
        Ok(tools.into_iter().map(|t| t.name.to_string()).collect())
    }

    pub async fn call(
        &self,
        rt: &Runtime,
        session: &Session,
        server: &str,
        tool: &str,
        args: Value,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput> {
        let slot = self.find(&session.workspace, server)?.1;
        let c = self.client(rt, session, server, cancel).await?;
        let mut p = CallToolRequestParams::new(tool.to_string());
        if let Value::Object(o) = args {
            p = p.with_arguments(o);
        }
        // Not retried: the server may have acted before the connection broke.
        // Ended early, the request tells the server that nobody waits for it.
        let r = tokio::select! {
            r = c.call_tool(p) => r.map_err(|e| from_outside(&slot.cfg, e))?,
            _ = cancel.cancelled() => bail!(
                "cancelled while waiting for MCP server {server}; it may have carried out {tool} already"
            ),
        };
        let v = serde_json::to_value(r)?;
        let mut text: Vec<String> = vec![];
        for b in v["content"].as_array().into_iter().flatten() {
            text.push(match b["type"].as_str() {
                Some("text") => b["text"].as_str().unwrap_or("").into(),
                Some("resource") if b["resource"]["text"].is_string() => {
                    b["resource"]["text"].as_str().unwrap_or("").into()
                }
                Some(other) => {
                    format!("[{other} content: {}]", b["mimeType"].as_str().or(b["uri"].as_str()).unwrap_or(""))
                }
                None => b.to_string(),
            });
        }
        if text.is_empty()
            && let Some(sc) = v.get("structuredContent")
        {
            text.push(sc.to_string());
        }
        Ok(ToolOutput::external(text.join("\n")).error(v["isError"] == true))
    }

    pub async fn resources(
        &self,
        rt: &Runtime,
        session: &Session,
        server: &str,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        let slot = self.find(&session.workspace, server)?.1;
        let c = self.client(rt, session, server, cancel).await?;
        Ok(serde_json::to_value(until(cancel, c.list_all_resources()).await?.map_err(|e| from_outside(&slot.cfg, e))?)?)
    }

    pub async fn read_resource(
        &self,
        rt: &Runtime,
        session: &Session,
        server: &str,
        uri: &str,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let slot = self.find(&session.workspace, server)?.1;
        let c = self.client(rt, session, server, cancel).await?;
        let r = until(cancel, c.read_resource(ReadResourceRequestParams::new(uri)))
            .await?
            .map_err(|e| from_outside(&slot.cfg, e))?;
        let v = serde_json::to_value(r)?;
        let parts = v["contents"].as_array().into_iter().flatten();
        Ok(parts.map(|c| c["text"].as_str().unwrap_or("[binary content]").to_string()).collect::<Vec<_>>().join("\n"))
    }

    /// Every server that is registered or proposed for a directory.
    pub async fn status(&self, rt: &Runtime, workspace: &Path) -> Vec<McpStatus> {
        self.sync(rt, workspace);
        let slots = self.slots();
        let live = async |k: Key, mut st: McpStatus| {
            let Some(slot) = slots.get(&k) else { return st };
            // One that is being started is not waited for.
            if let Ok(s) = slot.server.try_lock() {
                let connected = s.client.as_ref().is_some_and(|c| !c.is_closed());
                st.state = if connected {
                    "connected"
                } else if s.login_required {
                    "login_required"
                } else if s.error.is_some() {
                    "failed"
                } else {
                    "ready"
                };
                (st.tools, st.error) = (s.tools, s.error.clone());
                st.error_say = s.said.as_ref().map_or(Value::Null, Said::data);
            } else {
                st.state = "connecting";
            }
            st
        };
        let mut out = vec![];
        let own = rt.external.current();
        for (n, c) in &own.mcp {
            let state = if c.enabled { "ready" } else { "off" };
            let st = McpStatus { server: n.clone(), scope: "user", state, target: target(c), ..Default::default() };
            out.push(live((None, n.clone()), st).await);
        }
        let (proposed, problem) = Self::proposed(rt, workspace);
        if let Some(e) = problem {
            out.push(McpStatus {
                server: mcp_json::FILE.into(),
                scope: "project",
                state: "invalid",
                error: Some(e),
                ..Default::default()
            });
        }
        for (e, answer) in proposed {
            let mut st = McpStatus {
                server: e.name.clone(),
                scope: "project",
                state: match answer {
                    None => "unapproved",
                    Some(false) => "refused",
                    Some(true) => "invalid",
                },
                target: redact(&e.target()),
                fingerprint: Some(e.fingerprint()),
                entry: Some(healix_core::redact::redact_json(&e.raw)),
                ..Default::default()
            };
            if own.mcp.contains_key(&e.name) {
                let taken = Said::new("e.mcp_same_name");
                (st.state, st.error, st.error_say) = ("off", Some(taken.to_string()), taken.data());
            } else if answer == Some(true) {
                let var = |n: &str| rt.config.shared.env.get(n).cloned().or_else(|| std::env::var(n).ok());
                if let Some(p) = e.config(&var).err() {
                    (st.error, st.error_say) = (Some(p.text.clone()), p.say());
                }
                st = live((Some(workspace.into()), e.name.clone()), st).await;
            }
            out.push(st);
        }
        out
    }

    pub async fn shutdown(&self) {
        for s in self.slots().values() {
            s.stop.cancel();
            if let Some(c) = s.server.lock().await.client.take() {
                c.cancellation_token().cancel();
            }
        }
    }
}

/// For questions that change nothing.
async fn until<T>(cancel: &CancellationToken, f: impl Future<Output = T>) -> Result<T> {
    tokio::select! {
        r = f => Ok(r),
        _ = cancel.cancelled() => bail!("cancelled while waiting for the MCP server"),
    }
}

/// Wrap a remote tool. Its risk comes from the operator's configuration; the
/// server's own hints are not trusted to lower it.
fn adapt(server: &str, prefix: &str, cfg: &McpServerConfig, t: &rmcp::model::Tool) -> Result<Tool> {
    let remote = t.name.to_string();
    let name = format!("{prefix}{remote}");
    if name.len() > 64 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        bail!("the name does not fit provider rules");
    }
    let schema = Value::Object((*t.input_schema).clone());
    jsonschema::validator_for(&schema).map_err(|e| anyhow!("invalid input schema: {e}"))?;
    let risk = parse_risk(cfg.tool_risk.get(&remote).unwrap_or(&cfg.risk)).map_or(Risk::R3, Risk::new);
    let description = format!(
        "[MCP server {server}] {}",
        healix_core::text::truncate_middle(t.description.as_deref().unwrap_or(""), 1000).0
    );
    let (srv, display) = (server.to_string(), name.clone());
    Ok(Tool::new("mcp", name, description, json!({}))
        .with_schema(schema)
        .risk(risk)
        .timeout(cfg.timeout_secs)
        .assess(move |a, _| {
            let why = format!("tool of an external MCP server, classified {risk} by configuration");
            Assessment::new(risk, summarize(&display, a)).because(why).scope(display.clone())
        })
        .run(move |a, c| {
            let (srv, remote) = (srv.clone(), remote.clone());
            async move { c.rt.mcp.call(&c.rt, &c.session, &srv, &remote, a, &c.cancel).await.or_else(failed_call) }
        }))
}

/// Reading what a server offers. It happens with the credentials for the
/// server, and the model chooses what is read, so this counts as much as the
/// tools there. What restricts the server restricts this too.
fn assess_resource(tool: &'static str, a: &Value, c: &ToolCtx) -> Assessment {
    let server = s(a, "server");
    let cfg = c.rt.mcp.find(&c.session.workspace, server).ok().map(|(_, slot)| slot.cfg.clone());
    let risk = cfg.and_then(|c| parse_risk(&c.risk)).map_or(Risk::R3, Risk::new);
    let why = format!("tool of an external MCP server, classified {risk} by configuration");
    let also = vec![format!("mcp__{server}"), format!("mcp__{server}__")];
    let x = Assessment::new(risk, summarize(tool, a)).because(why).scope(format!("{tool}({server})")).target(server);
    Assessment { also, ..x }
}

/// Tools for resources, registered only when a server is configured.
pub fn resource_tools() -> Vec<Tool> {
    const LIST: &str = "mcp_list_resources";
    const READ: &str = "mcp_read_resource";
    vec![
        Tool::new("mcp", LIST, "List resources offered by an MCP server.", json!({"server": {"type": "string"}}))
            .risk(Risk::R1)
            .assess(|a, c| assess_resource(LIST, a, c))
            .output("JSON array of resources")
            .run(|a, c| async move {
                let r = c.rt.mcp.resources(&c.rt, &c.session, s(&a, "server"), &c.cancel).await;
                r.map(|v| ToolOutput::external(v.to_string())).or_else(failed_call)
            }),
        Tool::new(
            "mcp",
            READ,
            "Read one resource from an MCP server.",
            json!({"server": {"type": "string"}, "uri": {"type": "string"}}),
        )
        .risk(Risk::R1)
        .assess(|a, c| assess_resource(READ, a, c))
        .run(|a, c| async move {
            let r = c.rt.mcp.read_resource(&c.rt, &c.session, s(&a, "server"), s(&a, "uri"), &c.cancel).await;
            r.map(ToolOutput::external).or_else(failed_call)
        }),
    ]
}
