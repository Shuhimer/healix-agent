//! Model Context Protocol client. Each server is isolated: one that fails to
//! start or respond only makes its own tools unavailable.
use crate::policy::{Assessment, Risk};
use crate::runtime::Runtime;
use crate::tool::{Tool, ToolOutput, s, summarize};
use anyhow::{Context, Result, anyhow, bail};
use healix_core::config::{McpServerConfig, parse_risk};
use rmcp::model::{CallToolRequestParams, ReadResourceRequestParams};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

type Client = RunningService<RoleClient, ()>;

#[derive(Default)]
struct Server {
    client: Option<Arc<Client>>,
    tools: usize,
    error: Option<String>,
    failures: u32,
    retry_at: Option<Instant>,
}

#[derive(Debug, Serialize)]
pub struct McpStatus {
    pub server: String,
    pub connected: bool,
    pub tools: usize,
    pub error: Option<String>,
}

pub struct Mcp {
    configs: BTreeMap<String, McpServerConfig>,
    servers: BTreeMap<String, Mutex<Server>>,
    scrub: Vec<String>,
}

impl Mcp {
    pub fn new(config: &healix_core::Config, scrub: Vec<String>) -> Self {
        let configs: BTreeMap<_, _> =
            config.mcp.iter().filter(|(_, c)| c.enabled).map(|(k, v)| (k.clone(), v.clone())).collect();
        Self { servers: configs.keys().map(|k| (k.clone(), Default::default())).collect(), configs, scrub }
    }

    pub fn is_empty(&self) -> bool {
        self.configs.is_empty()
    }

    async fn open(&self, cfg: &McpServerConfig) -> Result<Client> {
        if !cfg.url.is_empty() {
            let mut t = StreamableHttpClientTransportConfig::with_uri(cfg.url.clone());
            if let Some(r) = &cfg.auth_token {
                t = t.auth_header(healix_core::secret::resolve(r)?);
            }
            let http = healix_providers::http_client().build()?;
            return Ok(().serve(StreamableHttpClientTransport::with_client(http, t)).await?);
        }
        let (prog, args) = cfg.command.split_first().context("no command")?;
        // On Windows npm-style launchers are .cmd files that need their full path.
        let exe = healix_platform::which(prog).with_context(|| format!("{prog} is not installed"))?;
        let mut cmd = tokio::process::Command::new(exe);
        cmd.args(args);
        let probe =
            healix_platform::ExecSpec { scrub: self.scrub.clone(), ..healix_platform::ExecSpec::new("", [""; 0]) };
        for name in probe.scrubbed_names() {
            cmd.env_remove(name);
        }
        for (k, v) in &cfg.env {
            // A server's own credentials may be given as secret references.
            let v = if healix_core::secret::validate(v).is_ok() { healix_core::secret::resolve(v)? } else { v.clone() };
            cmd.env(k, v);
        }
        cmd.env(healix_core::brand::env_name(healix_core::brand::AGENT_CHILD_SUFFIX), "1");
        let (t, _) = TokioChildProcess::builder(cmd).stderr(std::process::Stdio::null()).spawn()?;
        Ok(().serve(t).await?)
    }

    /// Return a live connection, reconnecting with backoff if necessary.
    async fn client(&self, rt: &Runtime, name: &str) -> Result<Arc<Client>> {
        let (Some(cfg), Some(slot)) = (self.configs.get(name), self.servers.get(name)) else {
            bail!("no MCP server {name:?}")
        };
        let mut s = slot.lock().await;
        if let Some(c) = &s.client {
            if !c.is_closed() {
                return Ok(c.clone());
            }
            s.client = None;
        }
        if let Some(t) = s.retry_at.filter(|t| *t > Instant::now()) {
            bail!(
                "{} (next attempt in {}s)",
                s.error.as_deref().unwrap_or("unavailable"),
                (t - Instant::now()).as_secs() + 1
            );
        }
        let limit = Duration::from_secs(cfg.timeout_secs);
        let opened = tokio::time::timeout(limit, async {
            let c = self.open(cfg).await?;
            let tools = c.list_all_tools().await?;
            Ok::<_, anyhow::Error>((c, tools))
        })
        .await
        .unwrap_or_else(|_| Err(anyhow!("did not answer within {}s", limit.as_secs())));
        match opened {
            Ok((c, tools)) => {
                let c = Arc::new(c);
                let prefix = format!("mcp__{name}__");
                rt.registry.remove_prefix(&prefix);
                let mut n = 0;
                for t in tools {
                    match adapt(name, &prefix, cfg, &t) {
                        Ok(t) => {
                            rt.registry.add(t);
                            n += 1;
                        }
                        Err(e) => tracing::warn!(server = name, tool = %t.name, "skipped MCP tool: {e:#}"),
                    }
                }
                *s = Server { client: Some(c.clone()), tools: n, ..Default::default() };
                Ok(c)
            }
            Err(e) => {
                s.failures += 1;
                s.retry_at = Some(Instant::now() + Duration::from_secs(2u64.pow(s.failures.min(8))));
                s.error = Some(healix_core::redact::redact(&format!("{e:#}")));
                bail!("MCP server {name}: {}", s.error.as_deref().unwrap_or(""))
            }
        }
    }

    /// Connect to every server that is not connected yet; failures are only logged.
    pub async fn connect_all(&self, rt: &Runtime) {
        let all = self.configs.keys().map(|n| async move {
            if let Err(e) = self.client(rt, n).await {
                tracing::warn!("{e:#}");
            }
        });
        futures::future::join_all(all).await;
    }

    pub async fn call(&self, rt: &Runtime, server: &str, tool: &str, args: Value) -> Result<ToolOutput> {
        let c = self.client(rt, server).await?;
        let mut p = CallToolRequestParams::new(tool.to_string());
        if let Value::Object(o) = args {
            p = p.with_arguments(o);
        }
        // Not retried: the server may have acted before the connection broke.
        let v = serde_json::to_value(c.call_tool(p).await?)?;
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

    pub async fn resources(&self, rt: &Runtime, server: &str) -> Result<Value> {
        Ok(serde_json::to_value(self.client(rt, server).await?.list_all_resources().await?)?)
    }

    pub async fn read_resource(&self, rt: &Runtime, server: &str, uri: &str) -> Result<String> {
        let v = serde_json::to_value(
            self.client(rt, server).await?.read_resource(ReadResourceRequestParams::new(uri)).await?,
        )?;
        let parts = v["contents"].as_array().into_iter().flatten();
        Ok(parts.map(|c| c["text"].as_str().unwrap_or("[binary content]").to_string()).collect::<Vec<_>>().join("\n"))
    }

    pub async fn status(&self) -> Vec<McpStatus> {
        let mut out = vec![];
        for (n, s) in &self.servers {
            let s = s.lock().await;
            let connected = s.client.as_ref().is_some_and(|c| !c.is_closed());
            out.push(McpStatus { server: n.clone(), connected, tools: s.tools, error: s.error.clone() });
        }
        out
    }

    pub async fn shutdown(&self) {
        for s in self.servers.values() {
            if let Some(c) = s.lock().await.client.take() {
                c.cancellation_token().cancel();
            }
        }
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
            async move { c.rt.mcp.call(&c.rt, &srv, &remote, a).await }
        }))
}

/// Tools for resources, registered only when a server is configured.
pub fn resource_tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "mcp",
            "mcp_list_resources",
            "List resources offered by an MCP server.",
            json!({"server": {"type": "string"}}),
        )
        .output("JSON array of resources")
        .run(|a, c| async move {
            Ok(ToolOutput::external(c.rt.mcp.resources(&c.rt, s(&a, "server")).await?.to_string()))
        }),
        Tool::new(
            "mcp",
            "mcp_read_resource",
            "Read one resource from an MCP server.",
            json!({"server": {"type": "string"}, "uri": {"type": "string"}}),
        )
        .risk(Risk::R1)
        .run(|a, c| async move {
            Ok(ToolOutput::external(c.rt.mcp.read_resource(&c.rt, s(&a, "server"), s(&a, "uri")).await?))
        }),
    ]
}
