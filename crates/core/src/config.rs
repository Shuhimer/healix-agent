//! What only this program can be told: the part `healix` of `settings.json`,
//! with defaults, migration and validation.
use crate::settings::{self, Shared};
use crate::{Lang, i18n::Said, secret};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Current schema version. Older files are migrated in memory by [`migrate`].
pub const CONFIG_VERSION: i64 = 2;

macro_rules! defaults {
    ($ty:ident { $($f:ident : $v:expr),* $(,)? }) => {
        impl Default for $ty { fn default() -> Self { Self { $($f: $v),* } } }
    };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub version: i64,
    pub language: Language,
    pub model: ModelConfig,
    pub providers: BTreeMap<String, ProviderConfig>,
    pub agent: AgentConfig,
    pub execution: ExecutionConfig,
    pub policy: PolicyConfig,
    pub search: SearchConfig,
    pub daemon: DaemonConfig,
    #[serde(skip_serializing_if = "WebConfig::is_default")]
    pub web: WebConfig,
    pub storage: StorageConfig,
    pub notifications: NotificationConfig,
    pub remediation: RemediationConfig,
    pub reports: ReportConfig,
    pub mcp: BTreeMap<String, McpServerConfig>,
    /// Agents elsewhere that speak the Agent2Agent protocol.
    pub a2a: BTreeMap<String, A2aConfig>,
    pub limits: Limits,
    /// Session profiles, extending or replacing the built-in ones.
    pub profiles: BTreeMap<String, SessionPreset>,
    pub remotes: BTreeMap<String, RemoteConfig>,
    pub dashboard: DashboardConfig,
    pub status_line: StatusLineConfig,
    pub ui: UiConfig,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub prices: BTreeMap<String, crate::cost::Price>,
    pub updates: UpdateConfig,
    #[serde(skip)]
    pub shared: Shared,
}
defaults!(Config {
    version: CONFIG_VERSION,
    language: Default::default(),
    model: Default::default(),
    providers: Default::default(),
    agent: Default::default(),
    execution: Default::default(),
    policy: Default::default(),
    search: Default::default(),
    daemon: Default::default(),
    web: Default::default(),
    storage: Default::default(),
    notifications: Default::default(),
    remediation: Default::default(),
    reports: Default::default(),
    mcp: Default::default(),
    a2a: Default::default(),
    limits: Default::default(),
    profiles: Default::default(),
    remotes: Default::default(),
    dashboard: Default::default(),
    status_line: Default::default(),
    ui: Default::default(),
    prices: Default::default(),
    updates: Default::default(),
    shared: Default::default(),
});

/// A transport chosen by the operator. Never read this from project settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub read_only: bool,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    /// A key given on the command line, closed to the agent as well.
    #[serde(skip)]
    pub given_key: Option<PathBuf>,
    pub allowed_hosts: Vec<String>,
    pub trusted_proxies: Vec<std::net::IpAddr>,
}
defaults!(WebConfig {
    enabled: false,
    host: "127.0.0.1".into(),
    port: 4371,
    read_only: false,
    tls_cert: None,
    tls_key: None,
    given_key: None,
    allowed_hosts: vec![],
    trusted_proxies: vec![],
});
impl WebConfig {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// The line under the input of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StatusLineConfig {
    /// What it shows, in this order. `state`, `work`, `branch` and `context`
    /// appear when there is something to say.
    pub items: Vec<String>,
}
defaults!(StatusLineConfig {
    items: ["mode", "state", "model", "branch", "context", "work", "hints"].map(String::from).to_vec(),
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    #[default]
    Normal,
    Detailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Auto,
    Light,
    Dark,
    Mono,
}

impl Theme {
    /// COLORFGBG ends in the background palette index when available.
    /// Otherwise use the terminal's normal ANSI palette without probing it.
    pub fn resolved(self, colors: &str) -> Self {
        if self != Self::Auto {
            return self;
        }
        match colors.rsplit(';').next().and_then(|v| v.parse::<u8>().ok()) {
            Some(7 | 15) => Self::Light,
            Some(0 | 8) => Self::Dark,
            _ => Self::Auto,
        }
    }
}

/// How a conversation uses the terminal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// When the width of the terminal changes: `redraw` clears it with its
    /// scrollback and shows the conversation at the new width, `keep` leaves
    /// what was printed to the terminal.
    pub on_resize: OnResize,
    pub theme: Theme,
    pub ascii: bool,
    pub reduce_motion: bool,
    pub screen_reader: bool,
    pub density: Density,
    pub title: bool,
    pub notify_unfocused: bool,
    /// Additional local function keys for non-mutating conversation views.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shortcuts: BTreeMap<String, String>,
}
defaults!(UiConfig {
    on_resize: OnResize::default(),
    theme: Theme::Auto,
    ascii: false,
    reduce_motion: false,
    screen_reader: false,
    density: Density::Normal,
    title: true,
    notify_unfocused: false,
    shortcuts: BTreeMap::new(),
});
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnResize {
    #[default]
    Redraw,
    Keep,
}

pub const STATUS_ITEMS: [&str; 13] = [
    "mode",
    "state",
    "model",
    "directory",
    "branch",
    "context",
    "tokens",
    "cache",
    "session",
    "host",
    "version",
    "work",
    "hints",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DashboardConfig {
    pub enabled: bool,
    /// `overview`, `hosts`, `sessions`, `tasks`, `monitors`, `incidents`,
    /// `approvals`, `events`, `resources` or `agents`.
    pub default_view: String,
    /// Open the dashboard when the program is started without a command.
    pub startup_dashboard: bool,
    pub auto_connect: bool,
    pub remember_layout: bool,
    pub remember_selection: bool,
    pub show_local: bool,
    pub show_offline_hosts: bool,
    /// Interval of resource figures and consistency checks. Everything else
    /// arrives as events.
    pub refresh_interval_seconds: u64,
    /// Hosts connecting at the same time.
    pub max_connecting: usize,
    /// Use only ASCII symbols and borders.
    pub ascii: bool,
    /// Kind of environment the local host is; see `remotes.*.environment`.
    pub local_environment: String,
    pub groups: Vec<HostGroup>,
    /// Action name to keys, e.g. `"quit": ["q", "ctrl+q"]`.
    pub keys: BTreeMap<String, Vec<String>>,
}
defaults!(DashboardConfig {
    enabled: true,
    default_view: "overview".into(),
    startup_dashboard: false,
    auto_connect: true,
    remember_layout: true,
    remember_selection: true,
    show_local: true,
    show_offline_hosts: true,
    refresh_interval_seconds: 5,
    max_connecting: 6,
    ascii: false,
    local_environment: "local".into(),
    groups: vec![],
    keys: BTreeMap::new(),
});
pub const VIEWS: [&str; 10] =
    ["overview", "hosts", "sessions", "tasks", "monitors", "incidents", "approvals", "events", "resources", "agents"];
pub const ENVIRONMENTS: [&str; 5] = ["", "local", "development", "staging", "production"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostGroup {
    pub name: String,
    /// Names from `remotes`, or `local`.
    pub hosts: Vec<String>,
}

/// Daemon-wide resource limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_sessions: usize,
    pub max_running_tasks: usize,
    /// Slots only `critical` and `high` tasks may use.
    pub reserved_tasks: usize,
    pub max_queued_tasks: usize,
    /// Simultaneous requests across all model providers.
    pub max_llm_requests: usize,
    pub max_monitors: usize,
    pub max_clients: usize,
    /// Events sent to a client in one batch.
    pub event_batch: usize,
    /// How deep sessions and subagents may delegate work.
    pub max_delegation_depth: u32,
}
defaults!(Limits {
    max_sessions: 64,
    max_running_tasks: 6,
    reserved_tasks: 2,
    max_queued_tasks: 500,
    max_llm_requests: 8,
    max_monitors: 200,
    max_clients: 64,
    event_batch: 200,
    max_delegation_depth: 3,
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Critical,
    High,
    #[default]
    Normal,
    Low,
    Background,
}

impl Priority {
    pub fn from_level(n: u8) -> Self {
        [Self::Critical, Self::High, Self::Normal, Self::Low, Self::Background][usize::from(n.min(4))]
    }
}

/// Defaults for a kind of session. Stored with each session when it is
/// created, so later edits do not change existing sessions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionPreset {
    /// Per-session preference kept separately so old strict preset readers
    /// never discard tool restrictions when opening a newer session.
    #[serde(skip)]
    pub effort: Option<String>,
    pub instructions: String,
    /// Tool name patterns; empty means every tool.
    pub tools: Vec<String>,
    pub deny_tools: Vec<String>,
    /// `provider/model`.
    pub model: Option<String>,
    pub temperature: Option<f32>,
    pub max_output_tokens: Option<u32>,
    /// Requested permission profile; never exceeds what `policy` permits.
    pub permission: Option<Profile>,
    /// Skills loaded from the start.
    pub skills: Vec<String>,
    pub memory: MemoryScope,
    pub priority: Priority,
    pub max_steps: Option<u32>,
    pub max_turn_secs: Option<u64>,
    /// Total tokens the session may ever use, also those of failed attempts that the service charged for.
    pub token_budget: Option<u64>,
    /// Notify through the configured channels when a background task ends.
    pub notify: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    /// Shared operational memory.
    #[default]
    Shared,
    /// Shared memory can be read; new memories stay in the workspace.
    Workspace,
    /// Neither reads nor writes anything outside the session.
    Session,
}

impl Config {
    /// Built-in and configured session profiles.
    pub fn session_presets(&self) -> BTreeMap<String, SessionPreset> {
        let p = |instructions: &str| SessionPreset { instructions: instructions.into(), ..Default::default() };
        let read_only = Some(Profile::ReadOnly);
        let mut all: BTreeMap<String, SessionPreset> = [
            ("coding", p("This session is for software development. Follow the project's conventions, keep changes focused, and run the relevant build and tests before reporting success.")),
            ("operations", SessionPreset { priority: Priority::High, notify: true, ..p("This session operates systems. Observe first, change as little as possible, verify recovery, and keep incidents and their timeline up to date.") }),
            ("monitoring", SessionPreset { priority: Priority::High, permission: read_only, ..p("This session watches systems. Prefer persistent monitors to repeated manual checks, and create incidents for real problems.") }),
            ("investigation", SessionPreset { priority: Priority::High, ..p("This session investigates a problem. Collect evidence, state hypotheses with their confidence, and separate verified causes from guesses.") }),
            ("analysis", SessionPreset { permission: read_only, ..p("This session analyses code or data without changing anything.") }),
            ("reporting", SessionPreset { priority: Priority::Low, ..p("This session writes reports. Take every number from stored data; never estimate one.") }),
            ("automation", SessionPreset { priority: Priority::Low, notify: true, ..p("This session runs unattended. If a decision needs a person, record the question and stop.") }),
            ("custom", SessionPreset::default()),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .into();
        all.extend(self.profiles.clone());
        all
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteTransport {
    #[default]
    Ssh,
    Kubernetes,
    /// Any program that carries the bridge protocol on its standard streams.
    Command,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RemoteConfig {
    pub transport: RemoteTransport,
    pub description: String,
    /// `development`, `staging` or `production`; shown wherever the host is.
    pub environment: String,
    /// Leave the host out of the dashboard without deleting its profile.
    pub disabled: bool,
    pub default_session: String,
    /// Remote program, if it is not found as the default name on the remote `PATH`.
    pub executable: String,
    /// Value of the home variable for the remote bridge.
    pub remote_home: String,
    /// Start the remote daemon if it is not running.
    pub start_daemon: bool,
    /// Expected daemon identity, recorded on first use.
    pub server_id: String,
    pub connect_timeout_secs: Option<u64>,
    // SSH
    pub host: String,
    pub user: String,
    pub port: Option<u16>,
    pub identity_file: String,
    pub jump_host: String,
    /// `posix` (default) or `windows`: how the remote login shell parses commands.
    pub platform: String,
    pub forward_agent: bool,
    // Kubernetes
    pub context: String,
    pub kubeconfig: String,
    pub namespace: String,
    pub pod: String,
    /// Label selector that must match exactly one running pod.
    pub selector: String,
    pub container: String,
    // Command
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Language {
    pub interface: String,
    pub conversation: String,
    pub notification: String,
    pub report: String,
    pub fallback: String,
}
defaults!(Language {
    interface: "auto".into(),
    conversation: "auto".into(),
    notification: "auto".into(),
    report: "auto".into(),
    fallback: "en".into(),
});

impl Language {
    pub fn interface(&self) -> Lang {
        Lang::resolve(&self.interface, &self.fallback)
    }
    pub fn notification(&self) -> Lang {
        Lang::resolve(&self.notification, &self.fallback)
    }
    pub fn report(&self) -> Lang {
        Lang::resolve(&self.report, &self.fallback)
    }
}

/// Which provider and model to use, with optional per-task overrides written
/// as `"provider/model"`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelConfig {
    pub provider: String,
    pub name: String,
    /// Tried in order when the selected model is unavailable.
    pub fallback: Vec<String>,
    /// Keys: `investigate`, `summarize`, `report`, `subagent`. Without
    /// `summarize` the model of the conversation shortens it, which can reuse
    /// the cache of its service.
    pub tasks: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// Any server with OpenAI's Chat Completions API.
    #[default]
    #[serde(alias = "openai-compatible")]
    OpenaiCompatible,
    /// OpenAI itself, through its Responses API.
    Openai,
    /// Claude, through the Messages API.
    #[serde(alias = "claude")]
    Anthropic,
    /// Deterministic scripted provider for tests and demonstrations.
    Mock,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    /// Needed for `openai_compatible`; the others know their address.
    pub base_url: String,
    /// The key, or where it is: `env:NAME`, `file:/path`, `command:prog args`.
    pub api_key: Option<String>,
    pub models: Vec<String>,
    /// Sent with every request. `{session}` stands for the id of the session, so that a router can send a conversation to the server that has it in its cache.
    pub headers: BTreeMap<String, String>,
    pub context_window: usize,
    pub max_output_tokens: u32,
    pub temperature: Option<f32>,
    pub supports_tools: bool,
    pub supports_streaming: bool,
    /// Whether the models take images. Unless set: yes for `openai` and
    /// `anthropic`, no for `openai_compatible`, where nobody can know.
    pub supports_images: Option<bool>,
    /// Override automatic recognition for this provider's models.
    pub supports_effort: Option<bool>,
    /// The imported top-level preference does not establish model support.
    #[serde(skip)]
    pub inherited_effort: Option<String>,
    /// Display only typed summaries returned by OpenRouter Chat.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub openrouter_summaries: bool,
    /// Whether `cost` in the usage of an answer is what the service charged, in US dollars. Unless set: only for `https://openrouter.ai`, as others may mean another currency or an estimate. Not for `anthropic`.
    pub reports_cost_usd: Option<bool>,
    /// Opt in to a per-adapter, random routing identifier for OpenRouter Chat Completions.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub openrouter_session_affinity: bool,
    /// Name of the output limit field for `openai_compatible`; some servers
    /// want `max_completion_tokens`.
    pub max_tokens_field: String,
    /// Extra top-level request fields, merged verbatim.
    pub extra_body: serde_json::Map<String, serde_json::Value>,
    pub request_timeout_secs: u64,
    /// Longest silence tolerated in the middle of a stream.
    pub idle_timeout_secs: u64,
    /// Times a request is repeated after a temporary failure (no connection,
    /// overload, rate limit), with growing pauses of up to a minute. Models
    /// in `fallbackModel` are tried after that.
    pub max_retries: u32,
    /// Script file for the kind `mock`.
    pub script: Option<PathBuf>,
    /// Simultaneous requests to this provider; a local inference server often
    /// needs a low value.
    pub max_concurrency: usize,
}
defaults!(ProviderConfig {
    kind: ProviderKind::OpenaiCompatible,
    base_url: String::new(),
    api_key: None,
    models: vec![],
    headers: BTreeMap::new(),
    context_window: 128_000,
    max_output_tokens: 8192,
    temperature: None,
    supports_tools: true,
    supports_streaming: true,
    supports_images: None,
    supports_effort: None,
    inherited_effort: None,
    openrouter_summaries: false,
    reports_cost_usd: None,
    openrouter_session_affinity: false,
    max_tokens_field: "max_tokens".into(),
    extra_body: Default::default(),
    request_timeout_secs: 600,
    idle_timeout_secs: 120,
    max_retries: 10,
    script: None,
    max_concurrency: 4,
});
impl ProviderConfig {
    fn configured_effort(&self) -> Option<&str> {
        let value = match self.kind {
            ProviderKind::OpenaiCompatible => self.extra_body.get("reasoning_effort")?,
            ProviderKind::Openai => self.extra_body.get("reasoning")?.get("effort")?,
            ProviderKind::Anthropic => self.extra_body.get("output_config")?.get("effort")?,
            ProviderKind::Mock => return None,
        };
        value.as_str()
    }

    /// Restrict inference to known model IDs and their dated snapshots.
    /// A compatibility endpoint can explicitly opt in or out.
    pub fn supports_effort(&self, model: &str) -> bool {
        if self.kind == ProviderKind::Mock {
            return false;
        }
        if let Some(force) = self.supports_effort {
            return force;
        }
        if self.inherited_effort.is_none() && self.configured_effort().is_some() {
            return true;
        }
        let models: &[&str] = match self.kind {
            ProviderKind::Openai | ProviderKind::OpenaiCompatible => &[
                "o1",
                "o3",
                "o3-mini",
                "o4-mini",
                "gpt-5",
                "gpt-5-mini",
                "gpt-5-nano",
                "gpt-5-codex",
                "gpt-5.1",
                "gpt-5.1-codex",
                "gpt-5.1-codex-mini",
                "gpt-5.1-codex-max",
                "gpt-5.2",
                "gpt-5.2-codex",
                "gpt-5.3-codex",
                "gpt-5.4",
                "gpt-5.4-mini",
                "gpt-5.4-nano",
                "gpt-5.5",
                "gpt-5.6",
                "gpt-6-astra",
                "gpt-6-luna",
                "gpt-6.1-sol",
                "gpt-6.1-terra",
                "gpt-6.3-astra",
            ],
            ProviderKind::Anthropic => &[
                "claude-opus-4-5",
                "claude-opus-4-6",
                "claude-sonnet-4-6",
                "claude-opus-4-7",
                "claude-opus-4-8",
                "claude-sonnet-4-8",
                "claude-mythos-preview",
                "claude-fable-5",
                "claude-fable-5-2",
                "claude-opus-5-5",
                "claude-opus-5-6",
                "claude-sonnet-5-6",
                "claude-haiku-5-5",
            ],
            ProviderKind::Mock => return false,
        };
        models.iter().any(|id| {
            if model == *id {
                return true;
            }
            let Some(date) = model.strip_prefix(id).and_then(|s| s.strip_prefix('-')) else { return false };
            match self.kind {
                ProviderKind::Anthropic => date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()),
                _ => {
                    date.len() == 10
                        && date
                            .bytes()
                            .enumerate()
                            .all(|(i, b)| if matches!(i, 4 | 7) { b == b'-' } else { b.is_ascii_digit() })
                }
            }
        })
    }

    /// The preferred level before a session override. Raw custom values
    /// remain in extra_body but must never be displayed in a session.
    pub fn effort(&self, model: &str) -> Option<&str> {
        if !self.supports_effort(model) {
            return None;
        }
        match self.configured_effort().or(self.inherited_effort.as_deref()) {
            Some(e @ ("minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "none")) => Some(e),
            Some(_) => None,
            None => Some("medium"),
        }
    }

    pub fn images(&self) -> bool {
        self.supports_images.unwrap_or(self.kind != ProviderKind::OpenaiCompatible)
    }
    /// Whether a cost that the service names is in US dollars. Nothing in an
    /// answer says so, and it is never guessed.
    pub fn costs_in_usd(&self) -> bool {
        self.reports_cost_usd.unwrap_or_else(|| {
            url::Url::parse(self.address()).is_ok_and(|u| {
                let ours = |h: &str| h == "openrouter.ai" || h.ends_with(".openrouter.ai");
                u.scheme() == "https" && u.host_str().is_some_and(ours)
            })
        })
    }
    pub fn address(&self) -> &str {
        match self.kind {
            _ if !self.base_url.is_empty() => &self.base_url,
            ProviderKind::Openai => "https://api.openai.com/v1",
            ProviderKind::Anthropic => "https://api.anthropic.com",
            _ => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    Searxng,
    Brave,
    Tavily,
}

/// Where the agent searches the web. Without `kind` it cannot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SearchConfig {
    /// `searxng`, `brave` or `tavily`.
    pub kind: Option<SearchKind>,
    /// Needed for `searxng`; the others know their address.
    pub base_url: String,
    /// The key, or where it is, as for a provider. `searxng` has none.
    pub api_key: Option<String>,
}

/// An HTTP address that can be shown without sharing credentials or a query.
pub fn plain_http_address(address: &str) -> bool {
    url::Url::parse(address).is_ok_and(|u| {
        let bare = u.username().is_empty() && u.password().is_none() && u.query().is_none() && u.fragment().is_none();
        matches!(u.scheme(), "http" | "https") && u.has_host() && bare
    })
}

impl SearchConfig {
    pub fn address(&self) -> &str {
        match self.kind {
            _ if !self.base_url.is_empty() => &self.base_url,
            Some(SearchKind::Brave) => "https://api.search.brave.com/res/v1",
            Some(SearchKind::Tavily) => "https://api.tavily.com",
            _ => "",
        }
    }

    pub fn problems(&self) -> Vec<String> {
        let mut out = vec![];
        let Some(kind) = self.kind else {
            if !self.base_url.is_empty() || self.api_key.is_some() {
                out.push("kind is missing: use searxng, brave or tavily".into());
            }
            return out;
        };
        // The address is shown, so nothing secret may be in it.
        if !plain_http_address(self.address()) {
            out.push("base_url must be an http(s) URL without a name, a password or a query".into());
        }
        match (&self.api_key, kind) {
            (Some(_), SearchKind::Searxng) => out.push("searxng has no api_key; remove it".into()),
            (Some(k), _) => out.extend(secret::validate_key(k).err().map(|e| format!("api_key: {e}"))),
            (None, SearchKind::Searxng) => {}
            (None, _) => out.push("api_key is missing".into()),
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    /// Answers of the model for one prompt. After it a person can go on with
    /// another prompt.
    pub max_steps: u32,
    /// Tokens for one prompt that are new: input that the service did not have
    /// in its cache, and output.
    pub max_turn_tokens: u64,
    pub max_turn_secs: u64,
    /// Fraction of the context window that triggers compaction.
    pub compact_at: f64,
    /// Recent messages always kept verbatim by compaction.
    pub keep_recent: usize,
    /// Largest tool result placed in model context; the rest goes to a file.
    pub max_result_bytes: usize,
    pub max_parallel_tools: usize,
    /// Identical tool calls allowed in one turn before the loop guard acts.
    /// Only repeats count between which nothing was changed.
    pub max_identical_calls: u32,
    /// Running at once for one conversation, with those that they start.
    pub max_subagents: usize,
    /// Running at once for all conversations of a process.
    pub max_subagents_total: usize,
    /// Let the model write titles of sessions from their latest five prompts
    /// and answers. `model.tasks.title` can name a smaller model for it.
    pub auto_title: bool,
    /// Extra instructions appended to the system prompt.
    pub instructions: String,
}
defaults!(AgentConfig {
    max_steps: 200,
    max_turn_tokens: 2_000_000,
    max_turn_secs: 3600,
    compact_at: 0.75,
    keep_recent: 12,
    max_result_bytes: 24_000,
    max_parallel_tools: 6,
    max_identical_calls: 3,
    max_subagents: 4,
    max_subagents_total: 16,
    auto_title: true,
    instructions: String::new(),
});

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryScope {
    #[default]
    Shared,
    Session,
    Off,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputHistory {
    pub scope: HistoryScope,
    pub exclude_prefixes: Vec<String>,
    /// Compact only when explicitly requested.
    pub retain_entries: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExecutionConfig {
    pub input_history: InputHistory,
    /// `auto`, `standalone` or `daemon`; see the user guide.
    pub default_mode: String,
    pub auto_start_daemon: bool,
    /// Continue the latest session of the current directory instead of
    /// starting a new one.
    pub auto_resume_session: bool,
    /// What a plain terminal does when this directory has active work.
    pub on_start: OnStart,
    /// What Enter does while the agent works: `join` gives the text to the
    /// running task at its next step, `queue` runs it afterwards.
    pub while_busy: WhileBusy,
    /// `auto`, or a shell name reported by `doctor`.
    pub shell: String,
    /// `auto`, or an encoding label such as `euc-kr`.
    pub encoding: String,
    pub timeout_secs: u64,
    pub max_timeout_secs: u64,
    /// Bytes captured per stream; output beyond this is discarded.
    pub max_output_bytes: usize,
    pub max_background: usize,
    /// Variables removed from child environments, in addition to those named
    /// by secret references. `*` matches any suffix or prefix.
    pub scrub_env: Vec<String>,
    /// Whether commands in the sandbox (`sandbox` in the settings) have a
    /// network, as a whole.
    pub sandbox_network: bool,
}
defaults!(ExecutionConfig {
    input_history: InputHistory::default(),
    default_mode: "auto".into(),
    auto_start_daemon: false,
    auto_resume_session: false,
    on_start: OnStart::Ask,
    while_busy: WhileBusy::Join,
    shell: "auto".into(),
    encoding: "auto".into(),
    timeout_secs: 120,
    max_timeout_secs: 3600,
    max_output_bytes: 8 * 1024 * 1024,
    max_background: 16,
    scrub_env: ["*_API_KEY", "*_SECRET", "*_SECRET_*", "*_TOKEN", "*_PASSWORD"].map(String::from).to_vec(),
    sandbox_network: false,
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnStart {
    #[default]
    Ask,
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhileBusy {
    #[default]
    Join,
    Queue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    ReadOnly,
    #[default]
    Interactive,
    Supervised,
    Autonomous,
}
impl Profile {
    /// This one, or `other` if that permits less. With `auto_accept_edits`
    /// `interactive` edits files without asking, and `supervised` still asks.
    pub fn at_most(self, other: Self, auto_accept_edits: bool) -> Self {
        let rank = |p| match p {
            Self::ReadOnly => 0,
            Self::Interactive if auto_accept_edits => 3,
            Self::Interactive => 1,
            Self::Supervised => 2,
            Self::Autonomous => 4,
        };
        if rank(self) <= rank(other) { self } else { other }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicyConfig {
    /// Profile for interactive use.
    pub profile: Profile,
    /// Profile for work the daemon starts by itself.
    pub daemon_profile: Profile,
    /// If not empty, only these tools exist (glob patterns).
    pub allow_tools: Vec<String>,
    pub deny_tools: Vec<String>,
    /// Directories the file tools may write to, besides the workspace.
    pub write_paths: Vec<PathBuf>,
    /// Paths (globs) the agent may neither read nor write.
    pub deny_paths: Vec<String>,
    /// Restrict file reads to the workspace, `write_paths` and artifacts.
    pub restrict_reads: bool,
    /// Do not prompt for file edits inside the workspace.
    pub auto_accept_edits: bool,
    /// New conversations begin with planning.
    pub plan: bool,
    /// Commands an operator classifies explicitly. First match wins.
    pub commands: Vec<CommandRule>,
    /// Hosts network tools may reach (globs); empty means any public host.
    pub allow_hosts: Vec<String>,
    /// Allow network tools to reach loopback and private addresses.
    pub allow_private_hosts: bool,
    /// How long work waits for an answer. After that it goes on without it, and
    /// the request stays open for a week.
    pub approval_timeout_secs: u64,
}
defaults!(PolicyConfig {
    profile: Profile::Interactive,
    daemon_profile: Profile::Supervised,
    allow_tools: vec![],
    deny_tools: vec![],
    write_paths: vec![],
    deny_paths: ["**/.ssh/**", "**/.gnupg/**", "**/.aws/credentials", "/etc/shadow*", "**/id_rsa*", "**/id_ed25519*"]
        .map(String::from)
        .to_vec(),
    restrict_reads: false,
    auto_accept_edits: false,
    plan: false,
    commands: vec![],
    allow_hosts: vec![],
    allow_private_hosts: true,
    approval_timeout_secs: 900,
});

/// Operator classification of a command by program and leading arguments.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRule {
    /// Program name without directory or `.exe`.
    pub program: String,
    /// Glob per leading argument. A rule only matches when the command has
    /// exactly this many arguments, unless `any_args` is set.
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub any_args: bool,
    /// `R0` to `R5`.
    pub risk: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DaemonConfig {
    /// Local accounts besides the daemon's own that may control it (Unix).
    pub operators: Vec<String>,
    /// Local accounts that may only watch (Unix).
    pub observers: Vec<String>,
    pub max_investigations: usize,
    pub investigation_cooldown_secs: u64,
    /// Resident memory above which new investigations are refused.
    pub memory_soft_mb: u64,
    /// Resident memory above which the daemon exits for its supervisor to restart.
    pub memory_hard_mb: u64,
    pub stall_secs: u64,
    pub shutdown_grace_secs: u64,
    /// Unclean starts within ten minutes that trigger safe mode.
    pub safe_mode_after: u32,
}
defaults!(DaemonConfig {
    operators: vec![],
    observers: vec![],
    max_investigations: 2,
    investigation_cooldown_secs: 300,
    memory_soft_mb: 1024,
    memory_hard_mb: 2048,
    stall_secs: 120,
    shutdown_grace_secs: 15,
    safe_mode_after: 4,
});

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    pub event_retention_days: u32,
    pub session_retention_days: u32,
    pub audit_retention_days: u32,
    pub artifact_quota_mb: u64,
    pub log_files: usize,
    pub log_level: String,
}
defaults!(StorageConfig {
    event_retention_days: 30,
    session_retention_days: 180,
    audit_retention_days: 365,
    artifact_quota_mb: 512,
    log_files: 14,
    log_level: "info".into(),
});

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationConfig {
    pub channels: BTreeMap<String, ChannelConfig>,
    pub max_retries: u32,
    pub dedup_secs: u64,
    /// Re-notify `escalation_channels` if a P0/P1 incident is not acknowledged.
    pub escalate_after_secs: u64,
    pub escalation_channels: Vec<String>,
}
defaults!(NotificationConfig {
    channels: BTreeMap::new(),
    max_retries: 4,
    dedup_secs: 300,
    escalate_after_secs: 900,
    escalation_channels: vec![],
});

// `deny_unknown_fields` cannot be combined with `flatten`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelConfig {
    #[serde(flatten)]
    pub kind: ChannelKind,
    /// Least severe level delivered: `P0` only critical, `P4` everything.
    #[serde(default = "p4")]
    pub min_severity: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub language: Option<String>,
}
fn p4() -> String {
    "P4".into()
}
fn yes() -> bool {
    true
}

/// `url`, `token` and `password` are secret references.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChannelKind {
    Console,
    Desktop,
    Webhook {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
    Slack {
        url: String,
    },
    Teams {
        url: String,
    },
    Telegram {
        token: String,
        chat_id: String,
        #[serde(default)]
        api_base: Option<String>,
    },
    Email {
        host: String,
        #[serde(default)]
        port: Option<u16>,
        from: String,
        to: Vec<String>,
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        password: Option<String>,
        /// `starttls` (default), `tls`, or `none` for a trusted local relay.
        #[serde(default)]
        security: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RemediationConfig {
    pub enabled: bool,
    /// Limit across all actions, a brake on cascading restarts.
    pub max_total_per_hour: u32,
    pub actions: Vec<RemediationAction>,
}
defaults!(RemediationConfig { enabled: true, max_total_per_hour: 10, actions: vec![] });

/// A pre-authorized, bounded action (risk class R2). Only operators define
/// these; the agent can run them by name but not change them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemediationAction {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Program and arguments, run without a shell.
    pub command: Vec<String>,
    /// Lock name; two actions on one resource never overlap.
    pub resource: String,
    /// Must exit 0 before the action runs.
    #[serde(default)]
    pub precondition: Vec<String>,
    /// Must exit 0 for the action to count as a recovery.
    pub verify: Vec<String>,
    #[serde(default)]
    pub rollback: Vec<String>,
    #[serde(default = "n3")]
    pub max_per_hour: u32,
    #[serde(default = "n60")]
    pub cooldown_secs: u64,
    #[serde(default = "n60")]
    pub timeout_secs: u64,
    #[serde(default = "n5")]
    pub verify_attempts: u32,
    #[serde(default = "n2")]
    pub verify_delay_secs: u64,
    /// Safe to run again after an interruption.
    #[serde(default)]
    pub idempotent: bool,
}
fn n2() -> u64 {
    2
}
fn n3() -> u32 {
    3
}
fn n5() -> u32 {
    5
}
fn n60() -> u64 {
    60
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReportConfig {
    /// Add a model-written interpretation when a provider is available.
    pub narrative: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpServerConfig {
    /// Program and arguments of a stdio server.
    pub command: Vec<String>,
    /// Streamable HTTP endpoint; used when `command` is empty.
    pub url: String,
    pub env: BTreeMap<String, String>,
    /// Secret reference sent as a bearer token to an HTTP server.
    pub auth_token: Option<String>,
    /// Sent with every request to an HTTP server; may be secret references.
    pub headers: BTreeMap<String, String>,
    pub enabled: bool,
    /// Risk class of this server's tools unless overridden.
    pub risk: String,
    pub tool_risk: BTreeMap<String, String>,
    pub timeout_secs: u64,
}
defaults!(McpServerConfig {
    command: vec![],
    url: String::new(),
    env: BTreeMap::new(),
    auth_token: None,
    headers: BTreeMap::new(),
    enabled: true,
    risk: "R3".into(),
    tool_risk: BTreeMap::new(),
    timeout_secs: 60,
});

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct A2aConfig {
    /// Address of the agent, or of its card.
    pub url: String,
    /// When to use it, for the model. Empty: what the agent says of itself.
    pub description: String,
    /// Secret reference sent as a bearer token.
    pub auth_token: Option<String>,
    /// Sent with every request; may be secret references.
    pub headers: BTreeMap<String, String>,
    pub enabled: bool,
    /// Risk class of a message to this agent.
    pub risk: String,
    /// Limit for one request. Longer work is asked for again.
    pub timeout_secs: u64,
}
defaults!(A2aConfig {
    url: String::new(),
    description: String::new(),
    auth_token: None,
    headers: BTreeMap::new(),
    enabled: true,
    risk: "R3".into(),
    timeout_secs: 60,
});

/// Whether this can be part of the name of a tool.
fn tool_word(name: &str) -> bool {
    !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl McpServerConfig {
    pub fn problems(&self) -> Vec<String> {
        let mut out = vec![];
        if self.command.is_empty() == self.url.is_empty() {
            out.push("set exactly one of command or url".into());
        }
        for r in self.tool_risk.values().chain([&self.risk]) {
            if parse_risk(r).is_none() {
                out.push(format!("invalid risk {r:?}"));
            }
        }
        out
    }
}

#[derive(Debug)]
pub enum ConfigError {
    Read(PathBuf, std::io::Error),
    Write(PathBuf, std::io::Error),
    Parse(PathBuf, String),
    TooNew(i64),
    Old(PathBuf),
    Edit(Said),
}

impl ConfigError {
    pub fn text(&self, lang: Lang) -> String {
        let said = match self {
            Self::Read(path, e) => Said::new("err.settings.read").with("path", path.display()).with("detail", e),
            Self::Write(path, e) => Said::new("err.settings.write").with("path", path.display()).with("detail", e),
            Self::Parse(path, e) => Said::new("err.settings.parse").with("path", path.display()).with("detail", e),
            Self::TooNew(v) => Said::new("err.settings.version").with("version", v).with("max", CONFIG_VERSION),
            Self::Old(path) => {
                Said::new("err.settings.old").with("path", path.display()).with("program", crate::brand::BIN_NAME)
            }
            Self::Edit(said) => return said.text(lang),
        };
        said.text(lang)
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text(Lang::En))
    }
}

impl std::error::Error for ConfigError {}

/// Upgrade an older document. Version 1 had `[agent] profile` and
/// `[llm] provider/model`; version 2 has `[policy] profile` and `[model]`.
pub fn migrate(doc: &mut toml::Table) -> Result<bool, ConfigError> {
    let version = doc.get("version").and_then(|v| v.as_integer()).unwrap_or(CONFIG_VERSION);
    if version > CONFIG_VERSION {
        return Err(ConfigError::TooNew(version));
    }
    if version < 2 {
        if let Some(toml::Value::Table(llm)) = doc.remove("llm") {
            let model = doc.entry("model").or_insert_with(|| toml::Table::new().into());
            if let Some(m) = model.as_table_mut() {
                for (old, new) in [("provider", "provider"), ("model", "name")] {
                    if let Some(v) = llm.get(old) {
                        m.entry(new).or_insert_with(|| v.clone());
                    }
                }
            }
        }
        let profile = doc.get_mut("agent").and_then(|a| a.as_table_mut()).and_then(|a| a.remove("profile"));
        if let Some(p) = profile {
            let policy = doc.entry("policy").or_insert_with(|| toml::Table::new().into());
            if let Some(t) = policy.as_table_mut() {
                t.entry("profile").or_insert(p);
            }
        }
        doc.insert("version".into(), CONFIG_VERSION.into());
        return Ok(true);
    }
    Ok(false)
}

/// Updates of an installation with npm.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateConfig {
    /// `ask`: say that there is a new version and ask whether to install it.
    /// `auto`: install it when the program ends. `notify`: only say that there
    /// is one. `off`: do not look.
    pub mode: UpdateMode,
    /// Never install an older version than this. `minimumVersion` sets it too.
    pub minimum_version: String,
    /// Replace a daemon of an older version when nothing is in progress in it.
    /// Not with `mode` `off`.
    pub replace_daemon: bool,
}
impl Default for UpdateConfig {
    fn default() -> Self {
        Self { mode: UpdateMode::default(), minimum_version: String::new(), replace_daemon: true }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMode {
    #[default]
    Ask,
    Auto,
    Notify,
    Off,
}

impl Config {
    /// Load the settings, or defaults if there are none.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(s) => settings::parse(&s, path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let old = path.with_file_name("config.toml");
                if old.exists() {
                    // Its policy must not be dropped silently.
                    return Err(ConfigError::Old(old));
                }
                let mut c = Self::default();
                c.shared.base = path.parent().unwrap_or(Path::new("")).to_path_buf();
                Ok(c)
            }
            Err(e) => Err(ConfigError::Read(path.into(), e)),
        }
    }

    /// The format before `settings.json`: a TOML file with what is now under
    /// the key `healix`.
    pub fn parse_toml(src: &str, path: &Path) -> Result<Self, ConfigError> {
        let err = |e: toml::de::Error| ConfigError::Parse(path.into(), e.to_string());
        let src = src.trim_start_matches('\u{feff}');
        let mut doc: toml::Table = toml::from_str(src).map_err(err)?;
        if migrate(&mut doc)? {
            doc.try_into().map_err(err)
        } else {
            // Parse the original text so that errors carry line numbers.
            toml::from_str(src).map_err(err)
        }
    }

    /// A file in the format before `settings.json` as the new one.
    pub fn convert_toml(src: &str, path: &Path) -> Result<serde_json::Value, ConfigError> {
        Self::parse_toml(src, path)?;
        let err = |e: String| ConfigError::Parse(path.into(), e);
        let mut doc = toml::from_str(src.trim_start_matches('\u{feff}')).map_err(|e| err(e.to_string()))?;
        migrate(&mut doc)?;
        let own = serde_json::to_value(doc).map_err(|e| err(e.to_string()))?;
        Ok(serde_json::json!({ settings::OWN: own }))
    }

    /// Semantic problems that parsing cannot catch.
    pub fn validate(&self) -> Vec<String> {
        let mut out = self.shared.problems.clone();
        let mut bad = |m: String| out.push(m);
        for (key, v) in [
            ("interface", &self.language.interface),
            ("conversation", &self.language.conversation),
            ("notification", &self.language.notification),
            ("report", &self.language.report),
            ("fallback", &self.language.fallback),
        ] {
            // Conversation may be any language the model speaks.
            if key != "conversation" && v != "auto" && Lang::parse(v).is_none() {
                bad(format!("language.{key}: unsupported value {v:?} (use auto, en or ko)"));
            }
        }
        if !self.model.provider.is_empty() && !self.providers.contains_key(&self.model.provider) {
            bad(format!("model.provider: there is no healix.providers.{}", self.model.provider));
        }
        for m in self.model.fallback.iter().chain(self.model.tasks.values()) {
            let p = m.split_once('/').map_or(self.model.provider.as_str(), |(p, _)| p);
            if !self.providers.contains_key(p) {
                bad(format!("model reference {m:?}: unknown provider {p:?}"));
            }
        }
        for (name, p) in &self.providers {
            let url = p.address();
            if p.kind != ProviderKind::Mock && !url.starts_with("http://") && !url.starts_with("https://") {
                bad(format!("providers.{name}.base_url must be an http(s) URL"));
            }
            if let Some(k) = &p.api_key
                && let Err(e) = secret::validate_key(k)
            {
                bad(format!("providers.{name}.api_key: {e}"));
            }
            if p.kind == ProviderKind::Anthropic && p.reports_cost_usd == Some(true) {
                bad(format!("providers.{name}.reports_cost_usd: not for the kind anthropic"));
            }
        }
        if self.prices.values().any(|price| !price.valid()) {
            bad(crate::i18n::screen().t("cost.invalid"));
        }
        for p in self.search.problems() {
            bad(format!("search.{p}"));
        }
        for (key, action) in &self.ui.shortcuts {
            if !(1..=12).any(|n| *key == format!("F{n}"))
                || !matches!(action.as_str(), "status" | "help" | "context" | "activity" | "history" | "steps")
            {
                bad(crate::i18n::screen().t("chat.invalid_shortcuts"));
                break;
            }
        }
        for i in self.status_line.items.iter().filter(|i| !STATUS_ITEMS.contains(&i.as_str())) {
            bad(format!("status_line.items: there is no {i:?}; use {}", STATUS_ITEMS.join(", ")));
        }
        if !(0.1..=0.95).contains(&self.agent.compact_at) {
            bad("agent.compact_at must be between 0.1 and 0.95".into());
        }
        for r in &self.policy.commands {
            if parse_risk(&r.risk).is_none() {
                bad(format!("policy.commands: invalid risk {:?} for {}", r.risk, r.program));
            }
        }
        let mut names = std::collections::HashSet::new();
        for a in &self.remediation.actions {
            if !names.insert(&a.name) {
                bad(format!("remediation action {:?} is defined twice", a.name));
            }
            if a.command.is_empty() {
                bad(format!("remediation action {:?}: command is empty", a.name));
            }
            if a.verify.is_empty() {
                bad(format!(
                    "remediation action {:?}: verify is required; an unverified action cannot count as recovery",
                    a.name
                ));
            }
        }
        for (name, c) in &self.notifications.channels {
            if parse_severity(&c.min_severity).is_none() {
                bad(format!("notifications.channels.{name}.min_severity: use P0 to P4"));
            }
            let refs: Vec<&String> = match &c.kind {
                ChannelKind::Webhook { url, .. } | ChannelKind::Slack { url } | ChannelKind::Teams { url } => vec![url],
                ChannelKind::Telegram { token, .. } => vec![token],
                ChannelKind::Email { password: Some(p), .. } => vec![p],
                _ => vec![],
            };
            for r in refs {
                if let Err(e) = secret::validate(r) {
                    bad(format!("notifications.channels.{name}: {e}"));
                }
            }
        }
        for c in &self.notifications.escalation_channels {
            if !self.notifications.channels.contains_key(c) {
                bad(format!("notifications.escalation_channels: unknown channel {c:?}"));
            }
        }
        if !["auto", "standalone", "daemon"].contains(&self.execution.default_mode.as_str()) {
            bad("execution.default_mode must be auto, standalone or daemon".into());
        }
        if self.limits.reserved_tasks >= self.limits.max_running_tasks {
            bad("limits.reserved_tasks must be smaller than limits.max_running_tasks".into());
        }
        for (name, p) in &self.profiles {
            if let Some(m) = &p.model
                && !self.providers.contains_key(m.split_once('/').map_or(self.model.provider.as_str(), |(p, _)| p))
            {
                bad(format!("profiles.{name}.model: unknown provider in {m:?}"));
            }
        }
        let d = &self.dashboard;
        if !VIEWS.contains(&d.default_view.as_str()) {
            bad(format!("dashboard.default_view must be one of {}", VIEWS.join(", ")));
        }
        if !ENVIRONMENTS.contains(&d.local_environment.as_str()) {
            bad("dashboard.local_environment must be local, development, staging or production".into());
        }
        for g in &d.groups {
            for h in g.hosts.iter().filter(|h| *h != "local" && !self.remotes.contains_key(*h)) {
                bad(format!("dashboard group {:?}: unknown host {h:?}", g.name));
            }
        }
        for (name, r) in &self.remotes {
            if name == "local" || name.is_empty() || name.contains(|c: char| c == '/' || c.is_whitespace()) {
                bad(format!("remotes.{name}: this name cannot be used"));
            }
            for m in r.problems() {
                bad(format!("remotes.{name}: {m}"));
            }
        }
        for (name, m) in &self.mcp {
            for p in m.problems() {
                bad(format!("mcp.{name}: {p}"));
            }
        }
        for (name, a) in &self.a2a {
            if !tool_word(name) {
                bad(format!("a2a.{name}: use letters, digits, - and _ for the name"));
            }
            if !a.url.starts_with("https://") && !a.url.starts_with("http://") {
                bad(format!("a2a.{name}: url must start with https:// or http://"));
            }
            if parse_risk(&a.risk).is_none() {
                bad(format!("a2a.{name}: invalid risk {:?}", a.risk));
            }
            if let Some(Err(e)) = a.auth_token.as_deref().map(secret::validate) {
                bad(format!("a2a.{name}: auth_token: {e}"));
            }
        }
        out
    }

    /// All that the settings say, to look for variables in it. It can contain
    /// secrets, so it is for nobody to read.
    pub fn text(&self) -> String {
        format!("{} {}", serde_json::json!(self), serde_json::json!(self.shared))
    }

    /// Environment variables that hold credentials for this program.
    pub fn secret_env_names(&self) -> Vec<String> {
        self.secrets().into_iter().filter_map(secret::env_var).map(String::from).collect()
    }

    /// Files that hold credentials for this program, the key of the web listener among them.
    pub fn secret_files(&self) -> Vec<std::path::PathBuf> {
        let file = |r: &str| Some(r.strip_prefix("file:")?.split("#/").next()?.trim().into());
        self.secrets()
            .into_iter()
            .filter_map(file)
            .chain(self.web.tls_key.clone())
            .chain(self.web.given_key.clone())
            .collect()
    }

    fn secrets(&self) -> Vec<&str> {
        let mut refs: Vec<&str> = self.providers.values().filter_map(|p| p.api_key.as_deref()).collect();
        refs.extend(self.search.api_key.as_deref());
        refs.extend(self.mcp.values().filter_map(|m| m.auth_token.as_deref()));
        refs.extend(self.mcp.values().flat_map(|m| m.headers.values().map(String::as_str)));
        refs.extend(self.a2a.values().filter_map(|m| m.auth_token.as_deref()));
        refs.extend(self.a2a.values().flat_map(|m| m.headers.values().map(String::as_str)));
        for c in self.notifications.channels.values() {
            match &c.kind {
                ChannelKind::Webhook { url, .. } | ChannelKind::Slack { url } | ChannelKind::Teams { url } => {
                    refs.push(url)
                }
                ChannelKind::Telegram { token, .. } => refs.push(token),
                ChannelKind::Email { password: Some(p), .. } => refs.push(p),
                _ => {}
            }
        }
        refs
    }
}

impl RemoteConfig {
    pub fn problems(&self) -> Vec<String> {
        let mut out = vec![];
        // These become program arguments; a leading dash would make an option of them.
        for (k, v) in [
            ("host", &self.host),
            ("user", &self.user),
            ("jump_host", &self.jump_host),
            ("context", &self.context),
            ("namespace", &self.namespace),
            ("pod", &self.pod),
            ("container", &self.container),
            ("selector", &self.selector),
        ] {
            if v.starts_with('-') || v.contains(|c: char| c.is_whitespace() || c.is_control()) {
                out.push(format!("{k} contains characters that are not allowed"));
            }
        }
        match self.transport {
            RemoteTransport::Ssh if self.host.is_empty() => out.push("host is required".into()),
            RemoteTransport::Kubernetes if self.pod.is_empty() == self.selector.is_empty() => {
                out.push("set exactly one of pod or selector".into());
            }
            RemoteTransport::Command if self.command.is_empty() => out.push("command is required".into()),
            _ => {}
        }
        if !ENVIRONMENTS.contains(&self.environment.as_str()) {
            out.push("environment must be development, staging or production".into());
        }
        if !matches!(self.platform.as_str(), "" | "posix" | "windows") {
            out.push("platform must be posix or windows".into());
        }
        out
    }
}

pub fn parse_risk(s: &str) -> Option<u8> {
    level(s, 'R', 5)
}
pub fn parse_severity(s: &str) -> Option<u8> {
    level(s, 'P', 4)
}
fn level(s: &str, prefix: char, max: u8) -> Option<u8> {
    let rest = s.strip_prefix([prefix, prefix.to_ascii_lowercase()])?;
    rest.parse().ok().filter(|n| *n <= max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Config, ConfigError> {
        Config::parse_toml(s, Path::new("test.toml"))
    }

    #[test]
    fn the_currency_of_a_cost_is_known_or_told() {
        let of = |kind, url: &str, told| ProviderConfig {
            kind,
            base_url: url.into(),
            reports_cost_usd: told,
            ..Default::default()
        };
        let chat = ProviderKind::OpenaiCompatible;
        for url in ["https://openrouter.ai/api/v1", "https://OpenRouter.ai/api/v1/", "https://eu.openrouter.ai/api/v1"]
        {
            assert!(of(chat, url, None).costs_in_usd(), "{url}");
            assert!(of(ProviderKind::Openai, url, None).costs_in_usd(), "{url}");
            assert!(!of(chat, url, Some(false)).costs_in_usd(), "{url}");
        }
        for url in [
            "http://openrouter.ai/api/v1",
            "https://notopenrouter.ai/v1",
            "https://openrouter.ai.example.com/v1",
            "https://openrouter.ai@example.com/v1",
            "https://example.com/openrouter.ai",
            "http://localhost:8000/v1",
            "",
        ] {
            assert!(!of(chat, url, None).costs_in_usd(), "{url}");
            assert!(of(chat, url, Some(true)).costs_in_usd(), "{url}");
        }
        assert!(!of(ProviderKind::Openai, "", None).costs_in_usd());
        let mut c = Config::default();
        c.providers.insert("a".into(), of(ProviderKind::Anthropic, "", Some(true)));
        assert!(c.validate().iter().any(|p| p.contains("reports_cost_usd")), "{:?}", c.validate());
    }

    #[test]
    fn defaults_are_valid_and_round_trip() {
        let c = Config::default();
        assert!(c.validate().is_empty());
        let s = toml::to_string(&c).unwrap();
        assert!(parse(&s).unwrap().validate().is_empty());
    }

    #[test]
    fn migrates_version_one() {
        let c =
            parse("version = 1\n[llm]\nprovider='ds'\nmodel='m'\n[agent]\nprofile='read_only'\nmax_steps=5\n").unwrap();
        assert_eq!((c.model.provider.as_str(), c.model.name.as_str()), ("ds", "m"));
        assert_eq!(c.policy.profile, Profile::ReadOnly);
        assert_eq!((c.agent.max_steps, c.version), (5, CONFIG_VERSION));
        assert!(matches!(parse("version = 99"), Err(ConfigError::TooNew(99))));
    }

    #[test]
    fn rejects_unknown_keys_and_misplaced_secrets() {
        assert!(parse("[agent]\nmax_stepz = 1").is_err());
        let key = |k: &str| parse(&format!("[providers.x]\nbase_url='https://e.x'\napi_key='{k}'")).unwrap().validate();
        assert!(key("sk-raw-key-value").is_empty() && key("env:NAME").is_empty());
        for k in ["", "two words", "$NAME", "{env:NAME}", "env:"] {
            assert_eq!(key(k).len(), 1, "{k:?}");
        }
        let c = parse("[a2a.x]\nurl='https://e.x'\nauth_token='raw-token'").unwrap();
        assert!(c.validate().iter().any(|m| m.contains("raw secrets")));
    }

    #[test]
    fn a_search_service_needs_its_address_or_its_key() {
        let of = |s: &str| parse(&format!("[search]\n{s}")).unwrap();
        for good in [
            "",
            "kind='searxng'\nbase_url='http://localhost:8888/x/'",
            "kind='brave'\napi_key='env:BRAVE'",
            "kind='tavily'\napi_key='tvly-abc'\nbase_url='https://proxy.example'",
        ] {
            assert_eq!(of(good).validate(), Vec::<String>::new(), "{good}");
        }
        for bad in [
            "base_url='http://localhost:8888'",
            "api_key='env:X'",
            "kind='searxng'",
            "kind='searxng'\nbase_url='http://h'\napi_key='env:X'",
            "kind='searxng'\nbase_url='ftp://h'",
            "kind='searxng'\nbase_url='https://me:word@h'",
            "kind='searxng'\nbase_url='https://h/?key=word'",
            "kind='brave'",
            "kind='tavily'\napi_key='two words'",
        ] {
            let p = of(bad).validate();
            assert!(p.len() == 1 && p[0].starts_with("search.") && !p[0].contains("word@"), "{bad}: {p:?}");
        }
        assert!(parse("[search]\nkind='other'").is_err());
        assert_eq!(of("kind='brave'\napi_key='env:BRAVE'").secret_env_names(), ["BRAVE"]);
    }

    /// The sandbox closes these for commands of the agent.
    #[test]
    fn the_key_of_the_web_listener_is_a_secret_file() {
        let c = parse("[web]\ntls_cert='/etc/web/cert.pem'\ntls_key='/etc/web/key.pem'\n[search]\nkind='brave'\napi_key='file:/k'").unwrap();
        assert_eq!(c.secret_files(), [Path::new("/k"), Path::new("/etc/web/key.pem")]);
        let mut c = parse("[web]\ntls_cert='/c'\ntls_key='/k'").unwrap();
        c.web.given_key = Some("/given".into());
        assert_eq!(c.secret_files(), [Path::new("/k"), Path::new("/given")]);
        assert!(parse("").unwrap().secret_files().is_empty());
    }

    #[test]
    fn validates_channels_actions_and_mcp() {
        let c = parse(
            r#"
            [notifications.channels.ops]
            type = "slack"
            url = "env:SLACK_URL"
            min_severity = "P1"
            [notifications.channels.bad]
            type = "webhook"
            url = "https://raw"
            [[remediation.actions]]
            name = "a"
            command = ["true"]
            resource = "x"
            verify = []
            [mcp.both]
            "#,
        )
        .unwrap();
        let p = c.validate();
        assert_eq!(p.len(), 3, "{p:?}");
        assert_eq!(c.secret_env_names(), ["SLACK_URL"]);
    }
}
