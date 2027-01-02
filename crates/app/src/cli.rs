//! Command line grammar. [`Op`] commands act on a session server, local or
//! remote, and are also available as slash commands inside a session.
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(name = healix_core::brand::BIN_NAME, version, about = "Local-first coding and operations agent for the terminal",
    after_help = "Without a command, an interactive session starts in the current directory.")]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(flatten)]
    pub start: Start,
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

#[derive(Debug, Args, Clone, Default)]
pub struct Global {
    /// Print JSON instead of text
    #[arg(long, global = true)]
    pub json: bool,
    /// Do not use colors
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Data and configuration directory
    #[arg(long, global = true, value_name = "DIR")]
    pub home: Option<PathBuf>,
    /// Act on a configured remote, or on USER@HOST over SSH
    #[arg(long, short = 'r', global = true, value_name = "REMOTE")]
    pub remote: Option<String>,
    /// Run in this process, without a daemon
    #[arg(long, global = true, conflicts_with = "remote")]
    pub standalone: bool,
    /// More log output on standard error (repeat for more)
    #[arg(long, short, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,
}

/// Options of the session that starts when no command is given.
#[derive(Debug, Args, Clone, Default)]
pub struct Start {
    /// Review auto-approval for this new chat
    #[arg(long, conflicts_with_all = ["continue", "resume", "dashboard", "json"])]
    pub auto_approve: bool,
    /// Open the dashboard instead of a session
    #[arg(long, conflicts_with_all = ["continue", "resume", "NewSession"])]
    pub dashboard: bool,
    /// Continue the latest session of this directory
    #[arg(long, short = 'c', conflicts_with = "NewSession")]
    pub r#continue: bool,
    /// Continue this session, or choose one from a list
    #[arg(long, value_name = "SESSION", num_args = 0..=1, conflicts_with_all = ["continue", "NewSession"])]
    pub resume: Option<Option<String>>,
    #[command(flatten)]
    pub new: NewSession,
}

#[derive(Debug, Args, Clone, Default)]
pub struct NewSession {
    /// Session profile: coding, operations, investigation, …
    #[arg(long)]
    pub profile: Option<String>,
    /// Model as PROVIDER/MODEL or MODEL
    #[arg(long, short)]
    pub model: Option<String>,
    /// Reasoning effort for supported models
    #[arg(long, value_parser = ["low", "medium", "high", "xhigh"])]
    pub effort: Option<String>,
    /// Permission: read_only, interactive, supervised or autonomous (never more than the policy allows)
    #[arg(long)]
    pub permission: Option<String>,
    /// Working directory
    #[arg(long, short = 'C', value_name = "DIR")]
    pub cwd: Option<String>,
    /// Registered workspace instead of a directory
    #[arg(long, short = 'w', conflicts_with = "cwd")]
    pub workspace: Option<String>,
    /// Work on this branch in an isolated git worktree
    #[arg(long, value_name = "BRANCH")]
    pub worktree: Option<String>,
}

impl NewSession {
    /// The options that were given.
    pub fn given(&self) -> Vec<&'static str> {
        let all = [
            ("--profile", &self.profile),
            ("--model", &self.model),
            ("--effort", &self.effort),
            ("--permission", &self.permission),
            ("--cwd", &self.cwd),
            ("--workspace", &self.workspace),
            ("--worktree", &self.worktree),
        ];
        all.into_iter().filter(|o| o.1.is_some()).map(|o| o.0).collect()
    }
    /// Take what was written before the command. Nothing wins silently.
    fn take(&mut self, before: Self) -> Result<(), Conflict> {
        let (old, own) = (before.given(), self.given());
        if let Some(o) = old.iter().find(|o| own.contains(o)) {
            return Err((o, (*o).into()));
        }
        for (a, b) in [("--cwd", "--workspace"), ("--workspace", "--cwd")] {
            if old.contains(&a) && own.contains(&b) {
                return Err((a, b.into()));
            }
        }
        *self = Self {
            profile: before.profile.or(self.profile.take()),
            model: before.model.or(self.model.take()),
            effort: before.effort.or(self.effort.take()),
            permission: before.permission.or(self.permission.take()),
            cwd: before.cwd.or(self.cwd.take()),
            workspace: before.workspace.or(self.workspace.take()),
            worktree: before.worktree.or(self.worktree.take()),
        };
        Ok(())
    }
}

/// An option, and what it cannot be used with. With itself: it was given twice.
pub type Conflict = (&'static str, String);

impl Cli {
    /// Options before a command that starts a session count as if they stood
    /// after it. No command ignores one: somebody may rely on it. `command` is
    /// its name as it was written.
    pub fn settle(&mut self, command: &str) -> Result<(), Conflict> {
        let Some(cmd) = &mut self.cmd else { return Ok(()) };
        let Start { auto_approve, dashboard, r#continue, resume, new } = std::mem::take(&mut self.start);
        let starts = [
            ("--auto-approve", auto_approve),
            ("--dashboard", dashboard),
            ("--continue", r#continue),
            ("--resume", resume.is_some()),
        ];
        if let Some(o) = starts.iter().find(|o| o.1) {
            return Err((o.0, command.into()));
        }
        match cmd {
            Cmd::Run(r) => {
                r.new.take(new)?;
                // A model can be chosen for one prompt. The rest the session has.
                match r.new.given().into_iter().find(|o| r.session.is_some() && !matches!(*o, "--model" | "--effort")) {
                    Some(o) => Err((o, "--session".into())),
                    None => Ok(()),
                }
            }
            Cmd::Op(Op::Session { cmd: SessionCmd::Create { new: own, .. } }) => own.take(new),
            _ => new.given().first().map_or(Ok(()), |o| Err((o, command.into()))),
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Run one prompt and print the result
    #[command(visible_alias = "exec", short_flag = 'p')]
    Run(Run),
    /// Continue the latest session of this directory
    Continue,
    /// Continue an earlier session; without a name, choose, rename, copy or delete in a list
    Resume { session: Option<String> },
    /// Connect to a session and follow it live
    Attach(Attach),
    /// Dashboard of all hosts and sessions
    #[command(visible_aliases = ["top", "tui"])]
    Dashboard(Dashboard),
    /// Serve the session protocol in a browser
    Web(crate::web::Args),
    /// Manage the background daemon
    Daemon {
        #[command(subcommand)]
        cmd: DaemonCmd,
    },
    /// Register the daemon with systemd, launchd or the Windows service manager
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
    /// Create a configuration, asking for what is needed
    Init(Init),
    /// Show and check the configuration
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Check this installation and its environment
    Doctor {
        /// Check readiness for a specific use
        #[arg(long = "for", value_name = "PURPOSE", value_parser = ["coding", "web", "daemon", "monitoring", "sandbox"])]
        purpose: Option<String>,
        /// Also contact the configured model providers
        #[arg(long)]
        online: bool,
    },
    /// Install the newest version, if this one came from npm
    Update {
        /// Only say whether there is one
        #[arg(long)]
        check: bool,
        /// Stop a running daemon first and start the new one; its work continues
        #[arg(long)]
        restart: bool,
    },
    /// Print version details
    Version,
    /// Model providers
    Provider {
        #[command(subcommand)]
        cmd: ProviderCmd,
    },
    /// Models
    Model {
        #[command(subcommand)]
        cmd: ModelCmd,
    },
    /// Skills available to the agent
    Skill {
        #[command(subcommand)]
        cmd: SkillCmd,
    },
    /// Agents elsewhere that speak the Agent2Agent protocol
    A2a {
        #[command(subcommand)]
        cmd: A2aCmd,
    },
    /// Remote daemons
    Remote {
        #[command(subcommand)]
        cmd: RemoteCmd,
    },
    /// Back up, restore, check and export stored data
    Data {
        #[command(subcommand)]
        cmd: DataCmd,
    },
    /// Print a completion script
    Completions { shell: clap_complete::Shell },
    /// Carry the session protocol on standard streams (used by remote connections)
    #[command(hide = true)]
    Bridge {
        #[arg(long)]
        stdio: bool,
        #[arg(long)]
        start_daemon: bool,
        #[arg(long, requires = "stdio", conflicts_with_all = ["start_daemon", "remote"])]
        embedded: bool,
    },
    #[command(flatten)]
    Op(Op),
}

#[derive(Debug, Subcommand)]
pub enum A2aCmd {
    /// Agents that are registered
    List,
    /// Register an agent by its address
    Add {
        name: String,
        url: String,
        /// Where its token is: env:NAME, file:PATH or command:PROGRAM
        #[arg(long, value_name = "REFERENCE")]
        token: Option<String>,
        /// Sent with every request; the value may be a reference like --token
        #[arg(long, short = 'H', value_name = "NAME=VALUE", value_parser = pair)]
        header: Vec<(String, String)>,
        /// When to use it, for the model
        #[arg(long)]
        description: Option<String>,
        /// R0 to R4: how careful to be with messages to it
        #[arg(long, default_value = "R3")]
        risk: String,
    },
    Remove {
        name: String,
    },
    /// Ask the agent what it is and what it can do
    Show {
        name: String,
    },
    /// Send it a message yourself
    Send {
        name: String,
        #[arg(required = true)]
        message: Vec<String>,
        /// Continue this task
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        context: Option<String>,
        /// How long to wait for the end
        #[arg(long, value_parser = duration, default_value = "2m")]
        wait: u64,
    },
    /// Look at a task of the agent
    Task {
        name: String,
        task: String,
        /// Ask the agent to stop it
        #[arg(long)]
        cancel: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum Scope {
    /// Your settings, for every directory
    User,
    /// .mcp.json of this directory, for everybody who works here
    Project,
}

#[derive(Debug, Subcommand, Clone)]
pub enum McpCmd {
    /// Authorize a user HTTP server for one session of this local daemon
    Login {
        name: String,
        /// Session name or ID. If omitted, prompt for it.
        #[arg(long)]
        session: Option<String>,
        /// Registered public OAuth client ID. Otherwise request dynamic registration.
        #[arg(long)]
        client_id: Option<String>,
    },
    /// Forget an HTTP server's authorization in this local daemon
    Logout {
        name: String,
    },
    /// Servers for this directory and their state
    List,
    Show {
        name: String,
    },
    /// Register a server: a program to start, or an address
    #[command(
        after_help = "Options for the program go after `--`:\n  healix mcp add files -- npx -y some-server --root ."
    )]
    Add {
        name: String,
        /// Program with its arguments, or http(s) address
        #[arg(required = true, trailing_var_arg = true)]
        target: Vec<String>,
        #[arg(long, short, value_enum, default_value = "user")]
        scope: Scope,
        /// Variable for the program; the value may be a reference like --token
        #[arg(long, short, value_name = "NAME=VALUE", value_parser = pair)]
        env: Vec<(String, String)>,
        /// Sent to an address with every request; the value may be a reference
        #[arg(long, short = 'H', value_name = "NAME=VALUE", value_parser = pair)]
        header: Vec<(String, String)>,
        /// Where the token for an address is: env:NAME, file:PATH or command:PROGRAM
        #[arg(long, value_name = "REFERENCE")]
        token: Option<String>,
        /// R0 to R4: how careful to be with its tools
        #[arg(long, default_value = "R3")]
        risk: String,
    },
    Remove {
        name: String,
        #[arg(long, short, value_enum, default_value = "user")]
        scope: Scope,
    },
    /// Start or contact a server now and list its tools
    Test {
        name: String,
    },
    /// Allow a server that the project proposes in .mcp.json
    Approve {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// Refuse a server that the project proposes
    Deny {
        name: String,
    },
}

#[derive(Debug, Subcommand, Clone)]
pub enum HooksCmd {
    /// Hooks for this directory, and which of them run
    List,
    /// Let the hooks run that the settings of this project contain
    Allow {
        #[arg(long)]
        yes: bool,
    },
    /// Refuse the hooks of this project
    Forbid,
}

/// `NAME=VALUE` or, as headers are written, `NAME: VALUE`.
fn pair(s: &str) -> Result<(String, String), String> {
    let at = s.find(['=', ':']).filter(|i| *i > 0).ok_or_else(|| crate::view::t("err.name_value"))?;
    Ok((s[..at].trim().into(), s[at + 1..].trim().into()))
}

#[derive(Debug, Args, Clone)]
pub struct Run {
    /// Prompt. What is piped in is added to it; `-` at the end waits for that, and alone or without a prompt it is the prompt
    pub prompt: Vec<String>,
    /// Use an existing session
    #[arg(long, short)]
    pub session: Option<String>,
    /// Return at once and let the daemon do the work
    #[arg(long, short)]
    pub background: bool,
    /// Print events as JSON lines
    #[arg(long, conflicts_with = "background")]
    pub stream: bool,
    /// When nobody can answer here, wait for an approval from another client instead of declining
    #[arg(long)]
    pub wait_approvals: bool,
    #[command(flatten)]
    pub task: TaskOpts,
    #[command(flatten)]
    pub new: NewSession,
}

#[derive(Debug, Args, Clone, Default)]
pub struct TaskOpts {
    /// critical, high, normal, low or background
    #[arg(long)]
    pub priority: Option<String>,
    /// Stop after this time, e.g. 30m
    #[arg(long, value_parser = duration)]
    pub timeout: Option<u64>,
    /// Do not start before this time (RFC 3339) or delay, e.g. 2h
    #[arg(long, value_parser = moment)]
    pub at: Option<String>,
    /// Fail if not finished by this time (RFC 3339) or delay
    #[arg(long, value_parser = moment)]
    pub deadline: Option<String>,
    /// Wait for these tasks to complete first
    #[arg(long, value_name = "TASK")]
    pub after: Vec<String>,
    /// Attempts if the model or the runtime fails
    #[arg(long)]
    pub attempts: Option<u32>,
    #[arg(long)]
    pub max_steps: Option<u32>,
    #[arg(long)]
    pub label: Vec<String>,
    /// Send a notification when the task ends
    #[arg(long)]
    pub notify: bool,
}

#[derive(Debug, Args, Clone, Default)]
pub struct Attach {
    /// Session name or id; the only or latest one if omitted
    pub session: Option<String>,
    #[arg(long = "session", short, value_name = "SESSION", conflicts_with = "session")]
    pub name: Option<String>,
    /// Watch without being able to type
    #[arg(long)]
    pub readonly: bool,
    /// Print events as they happen, without an interface
    #[arg(long)]
    pub follow: bool,
    /// Take control away from another client
    #[arg(long)]
    pub takeover: bool,
    /// Number of past events to show
    #[arg(long, default_value_t = 200)]
    pub tail: u64,
    /// Show events since a time or age, e.g. 10m
    #[arg(long, value_parser = past)]
    pub since: Option<String>,
}

#[derive(Debug, Args, Clone, Default)]
pub struct Dashboard {
    /// Only the local daemon
    #[arg(long)]
    pub local: bool,
    /// Only the hosts of a group
    #[arg(long)]
    pub group: Option<String>,
    /// Every configured host, even those marked as disabled
    #[arg(long)]
    pub all: bool,
    /// First view: overview, hosts, sessions, tasks, monitors, incidents, approvals, events, resources, agents
    #[arg(long)]
    pub view: Option<String>,
    /// Ask every daemon for observer rights only
    #[arg(long)]
    pub readonly: bool,
    /// Interval of resource figures, e.g. 5s
    #[arg(long, value_parser = duration)]
    pub refresh: Option<u64>,
    /// Show stored information without connecting anywhere
    #[arg(long)]
    pub offline: bool,
}

#[derive(Debug, Subcommand)]
pub enum DaemonCmd {
    /// Start in the background
    Start,
    /// End running tasks in a resumable state and stop
    Stop,
    Restart,
    /// Put this version in the place of an older daemon if nothing is in progress in it. After an update
    #[command(hide = true)]
    Replace,
    /// Exit status: 0 healthy or not checked yet, 1 not healthy (for example safe mode), 4 not running
    Status {
        /// Only ask whether the daemon answers, in whatever condition; for liveness probes
        #[arg(long)]
        alive: bool,
    },
    /// Run in this terminal or container
    Run {
        /// Also log to standard error
        #[arg(long)]
        foreground: bool,
        /// Answer clients but run no tasks, monitors or schedules
        #[arg(long)]
        safe_mode: bool,
        /// Started in the background by the program itself
        #[arg(long, hide = true)]
        detached: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ServiceCmd {
    Install {
        /// Machine-wide instead of for this user (Linux, macOS)
        #[arg(long)]
        system: bool,
        /// Account to run as. Kept from the last installation if not given
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        no_start: bool,
        /// Print what would be registered and do nothing
        #[arg(long)]
        dry_run: bool,
    },
    Uninstall {
        #[arg(long)]
        system: bool,
    },
    Start {
        #[arg(long)]
        system: bool,
    },
    Stop {
        #[arg(long)]
        system: bool,
    },
    Status {
        #[arg(long)]
        system: bool,
        /// Succeed only if this service runs the daemon that commands here talk
        /// to. For the installer
        #[arg(long, hide = true)]
        daemon: bool,
    },
    #[command(hide = true)]
    Run,
}

#[derive(Debug, Args, Clone, Default)]
pub struct Init {
    /// Do not ask anything
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// claude, openai, openai-compatible, ollama, lmstudio, vllm, openrouter, deepseek, groq, mistral, xai or none
    #[arg(long)]
    pub provider: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub base_url: Option<String>,
    /// The key, or where it is: env:NAME, file:/path or command:prog args
    #[arg(long)]
    pub api_key: Option<String>,
    /// en or ko
    #[arg(long)]
    pub language: Option<String>,
    /// read_only, plan, interactive, supervised or autonomous
    #[arg(long)]
    pub policy: Option<String>,
    /// Take over settings of claude, opencode, pi, codex or all
    #[arg(long, value_delimiter = ',')]
    pub import: Vec<String>,
    /// Do not look for other agents
    #[arg(long, conflicts_with = "import")]
    pub no_import: bool,
    /// Replace an existing configuration (a copy is kept)
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args, Clone, Default)]
pub struct Import {
    /// A settings file in the format of Claude Code, or an old config.toml.
    /// Default: an old config.toml if there is one, or the agents installed here
    pub file: Option<PathBuf>,
    /// claude, opencode, pi, codex or all
    #[arg(long, value_delimiter = ',', conflicts_with = "file")]
    pub from: Vec<String>,
    /// Only show what would be taken over
    #[arg(long, conflicts_with = "file")]
    pub dry_run: bool,
    /// Also take over what allows actions without a question
    #[arg(long, conflicts_with = "file")]
    pub allow_rules: bool,
    /// Do not ask anything
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCmd {
    /// Print the effective configuration
    Show,
    Validate,
    Path,
    /// Change one value: config set permissions.defaultMode plan. `null` removes it
    Set {
        key: String,
        value: String,
    },
    /// Take over settings of other coding agents: Claude Code, OpenCode, Pi, Codex
    Import(Import),
}

#[derive(Debug, Subcommand)]
pub enum ProviderCmd {
    List,
    /// Send a small request and report what works
    Test {
        name: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum ModelCmd {
    List,
    /// Make PROVIDER/MODEL the default
    Select {
        model: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillCmd {
    List,
    Show {
        name: String,
    },
    /// Check a skill file
    Validate {
        path: PathBuf,
    },
    /// Judge what a skill says: steps, verification, commands within its risk
    Test {
        name: String,
    },
    Install {
        path: PathBuf,
    },
    Enable {
        name: String,
    },
    Disable {
        name: String,
    },
    /// Return to the previously installed version
    Rollback {
        name: String,
    },
}

#[derive(Debug, Args, Clone, Default)]
pub struct RemoteSpec {
    /// SSH target: [USER@]HOST[:PORT] or an alias from the SSH configuration
    #[arg(long, group = "target")]
    pub ssh: Option<String>,
    /// Kubernetes pod
    #[arg(long, group = "target")]
    pub pod: Option<String>,
    /// Kubernetes label selector matching one pod
    #[arg(long, group = "target")]
    pub selector: Option<String>,
    /// Program that carries the protocol
    #[arg(long, group = "target", value_name = "PROGRAM [ARG…]")]
    pub command: Option<String>,
    #[arg(long)]
    pub identity_file: Option<String>,
    #[arg(long)]
    pub jump_host: Option<String>,
    /// The remote login shell is cmd or PowerShell
    #[arg(long)]
    pub windows: bool,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub namespace: Option<String>,
    #[arg(long)]
    pub container: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    /// Path of the program on the remote host
    #[arg(long)]
    pub executable: Option<String>,
    #[arg(long)]
    pub remote_home: Option<String>,
    #[arg(long)]
    pub default_session: Option<String>,
    /// Start the remote daemon when connecting if it is not running
    #[arg(long)]
    pub start_daemon: bool,
    /// development, staging or production
    #[arg(long)]
    pub environment: Option<String>,
    #[arg(long)]
    pub description: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum RemoteCmd {
    List,
    Show {
        name: String,
    },
    Add {
        name: String,
        #[command(flatten)]
        spec: Box<RemoteSpec>,
    },
    /// Change the given settings
    Edit {
        name: String,
        #[command(flatten)]
        spec: Box<RemoteSpec>,
    },
    Remove {
        name: String,
    },
    /// Connect once and report what is found
    Test {
        name: String,
    },
    /// Sessions of a remote
    Sessions {
        name: String,
    },
    Status {
        name: String,
    },
    /// Accept a different daemon under this name from now on
    Trust {
        name: String,
    },
    Enable {
        name: String,
    },
    Disable {
        name: String,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum TranscriptTarget {
    /// Move previously compacted messages only
    Compacted,
    /// Move all existing messages to files and use files for new messages
    Files,
    /// Return all messages and future writes to SQLite
    Inline,
}

#[derive(Debug, Subcommand)]
pub enum DataCmd {
    /// Convert conversation storage with the daemon stopped
    Transcripts {
        #[arg(value_enum)]
        target: TranscriptTarget,
    },
    Backup {
        path: Option<PathBuf>,
    },
    /// Replace the database with a backup; the daemon must be stopped
    Restore {
        path: PathBuf,
    },
    /// Check the database and the audit log
    Check,
    /// Write everything as JSON
    Export {
        path: PathBuf,
    },
    /// Apply the retention settings now
    Prune,
    /// Forget where commands in the sandbox could write. Look first for links there that you did not make
    ForgetPlaces,
}

// ---- commands of a session server ----

#[derive(Debug, Parser)]
#[command(name = "", no_binary_name = true, disable_help_flag = false, disable_version_flag = true)]
pub struct Slash {
    #[command(subcommand)]
    pub op: Op,
}

#[derive(Debug, Subcommand, Clone)]
pub enum Op {
    /// Overview of the daemon
    Status,
    /// Manage sessions
    Session {
        #[command(subcommand)]
        cmd: SessionCmd,
    },
    /// List tasks
    Tasks(TaskList),
    /// Manage tasks
    Task {
        #[command(subcommand)]
        cmd: TaskCmd,
    },
    /// Connected clients
    Clients {
        #[arg(long, short)]
        session: Option<String>,
    },
    /// Requests that need a decision
    Approval {
        #[command(subcommand)]
        cmd: ApprovalCmd,
    },
    /// Approval in advance: list, give and withdraw it
    Grant {
        #[command(subcommand)]
        cmd: GrantCmd,
    },
    /// Directories with coordination rules
    Workspace {
        #[command(subcommand)]
        cmd: WorkspaceCmd,
    },
    /// Background processes of sessions
    Process {
        #[command(subcommand)]
        cmd: ProcessCmd,
    },
    /// Subagents
    Agent {
        #[command(subcommand)]
        cmd: AgentCmd,
    },
    /// Persistent monitors
    Monitor {
        #[command(subcommand)]
        cmd: MonitorCmd,
    },
    /// Scheduled work
    Schedule {
        #[command(subcommand)]
        cmd: ScheduleCmd,
    },
    /// Incidents
    #[command(visible_alias = "incidents")]
    Incident {
        #[command(subcommand)]
        cmd: IncidentCmd,
    },
    /// Generate and read reports
    Report(Report),
    /// Notification history and channel tests
    Notification {
        #[command(subcommand)]
        cmd: NotificationCmd,
    },
    /// Experiences, runbook candidates and improvement proposals
    Learning {
        #[command(subcommand)]
        cmd: LearningCmd,
    },
    /// Emergency pause and remediation switch
    Policy {
        #[command(subcommand)]
        cmd: PolicyCmd,
    },
    /// Search or delete stored memories
    Memory {
        #[command(subcommand)]
        cmd: MemoryCmd,
    },
    /// Servers that give the agent more tools (Model Context Protocol)
    Mcp {
        #[command(subcommand)]
        cmd: McpCmd,
    },
    /// Programs and addresses that hear of events, yours and those of a project
    Hooks {
        #[command(subcommand)]
        cmd: Option<HooksCmd>,
    },
    /// Commands you can use in a conversation, your own included
    Commands,
    /// Tools the agent has
    Tools,
    /// Model usage and provider measurements
    Usage,
    /// Audit log
    Audit {
        #[arg(long, short = 'n', default_value_t = 50)]
        limit: u64,
    },
    /// Daemon log
    Logs {
        #[arg(long, short = 'n', default_value_t = 100)]
        limit: u64,
    },
    /// Stored events
    Events(EventArgs),
}

#[derive(Debug, Args, Clone, Default)]
pub struct EventArgs {
    #[arg(long, short)]
    pub session: Option<String>,
    /// Event kind, or a prefix such as task.
    #[arg(long, short)]
    pub kind: Vec<String>,
    #[arg(long, value_parser = past)]
    pub since: Option<String>,
    #[arg(long, short)]
    pub follow: bool,
    #[arg(long, short = 'n', default_value_t = 50)]
    pub limit: u64,
}

#[derive(Debug, Subcommand, Clone)]
pub enum SessionCmd {
    List {
        /// Include archived sessions and subagents
        #[arg(long)]
        all: bool,
        /// Limit the number of matching sessions
        #[arg(long, short = 'n')]
        limit: Option<usize>,
        /// Search session names, titles and IDs
        #[arg(long)]
        search: Option<String>,
        /// Match a session directory
        #[arg(long, value_name = "DIR")]
        cwd: Option<String>,
        /// Only work in progress or waiting for input or approval
        #[arg(long)]
        running: bool,
    },
    Create {
        name: Option<String>,
        #[command(flatten)]
        new: NewSession,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        label: Vec<String>,
        #[arg(long)]
        instructions: Option<String>,
        #[arg(long)]
        priority: Option<String>,
        /// Tool name patterns; only these are available
        #[arg(long)]
        tool: Vec<String>,
        /// Total tokens the session may use
        #[arg(long)]
        token_budget: Option<u64>,
    },
    Show {
        session: String,
    },
    /// A single word becomes the name for commands, several words the title
    Rename {
        session: String,
        #[arg(required = true)]
        name: Vec<String>,
    },
    /// Change settings of a session
    Set {
        session: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        permission: Option<String>,
        #[arg(long)]
        priority: Option<String>,
        #[arg(long)]
        instructions: Option<String>,
        #[arg(long)]
        label: Option<Vec<String>>,
        /// 0 removes the limit
        #[arg(long)]
        token_budget: Option<u64>,
        #[arg(long)]
        notify: Option<bool>,
    },
    /// Check every stored message without changing the conversation
    Check {
        session: String,
    },
    /// Verify restored messages and lift isolation without resuming work
    Recover {
        session: String,
    },
    /// Continue a paused or stopped session
    Resume {
        session: String,
    },
    /// Stop between two steps and start nothing new
    Pause {
        session: String,
    },
    /// Cancel its work and its processes
    Stop {
        session: String,
    },
    Restart {
        session: String,
    },
    /// Cancel what the session is doing now
    Interrupt {
        session: String,
    },
    /// Copy the conversation into a new session
    Fork {
        session: String,
        #[arg(long)]
        name: Option<String>,
        /// Copy settings only
        #[arg(long)]
        empty: bool,
    },
    /// Continue in another session with a structured record
    Handoff {
        session: String,
        /// Existing session; a new one is created otherwise
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        /// Start working on this
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        note: Option<String>,
        /// Only show the record
        #[arg(long)]
        preview: bool,
    },
    Export {
        session: String,
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Readable text instead of JSON
        #[arg(long)]
        markdown: bool,
    },
    /// Files the agent changed, compared with before
    Changes {
        session: String,
        /// Only the latest prompt that changed files
        #[arg(long)]
        latest: bool,
        /// Review one file from that prompt by workspace-relative path
        #[arg(long)]
        file: Option<String>,
    },
    /// Take back the file changes of the latest prompt that made any
    Undo {
        session: String,
        /// Undo just this file from that prompt, preserving other edits
        #[arg(long, conflicts_with_all = ["force", "leave_files"])]
        file: Option<String>,
        /// Confirm this file without prompting
        #[arg(long, requires = "file")]
        yes: bool,
        /// Also if that discards changes made outside the agent's file tools; redo brings them back
        #[arg(long)]
        force: bool,
        /// Only end a going back that was interrupted, and leave the files as they are
        #[arg(long, conflicts_with = "force")]
        leave_files: bool,
    },
    /// Do again what was undone
    Redo {
        session: String,
    },
    /// Shorten the context the model sees
    Compact {
        session: String,
        /// What the summary should keep above all
        focus: Vec<String>,
    },
    /// What the model remembers of the shortened part; change it yourself
    Summary {
        session: String,
        /// Open it in $VISUAL or $EDITOR
        #[arg(long, conflicts_with = "set")]
        edit: bool,
        /// Replace it with the contents of a file; `-` is standard input
        #[arg(long)]
        set: Option<PathBuf>,
    },
    History {
        session: String,
        #[arg(long, short = 'n', default_value_t = 50)]
        limit: u64,
    },
    Archive {
        session: String,
    },
    Restore {
        session: String,
    },
    /// Delete the conversation; files stay
    Delete {
        session: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Args, Clone, Default)]
pub struct TaskList {
    #[arg(long, short)]
    pub session: Option<String>,
    /// A state, or `active`
    #[arg(long)]
    pub state: Option<String>,
    #[arg(long, short = 'n', default_value_t = 50)]
    pub limit: u64,
}

#[derive(Debug, Subcommand, Clone)]
pub enum TaskCmd {
    /// Check a request without repeating it
    Receipt {
        request: String,
    },
    List(TaskList),
    /// Give a session work to do in the background
    Submit {
        #[arg(long, short)]
        session: String,
        prompt: Vec<String>,
        #[command(flatten)]
        opts: TaskOpts,
    },
    Show {
        id: String,
    },
    Logs {
        id: String,
        #[arg(long, short)]
        follow: bool,
        #[arg(long, value_parser = past)]
        since: Option<String>,
    },
    /// Stop between two steps
    Pause {
        id: String,
    },
    Resume {
        id: String,
        /// Confirm the numbered attempt after checking a loop or timeout
        #[arg(long)]
        reviewed_attempt: Option<u64>,
    },
    Cancel {
        id: String,
    },
    /// Ask an interrupted task's verified command to stop
    StopCommand {
        id: String,
        command: String,
    },
    /// Submit a failed or cancelled task again
    Retry {
        id: String,
    },
    /// Wait until the task ends
    Wait {
        id: String,
        #[arg(long, value_parser = duration)]
        timeout: Option<u64>,
    },
    Priority {
        id: String,
        priority: String,
    },
}

#[derive(Debug, Subcommand, Clone)]
pub enum ApprovalCmd {
    List {
        #[arg(long)]
        all: bool,
    },
    Show {
        id: String,
    },
    Approve {
        id: String,
        /// Also similar actions for the rest of the session
        #[arg(long)]
        remember: bool,
        /// Do not show the request and ask again
        #[arg(long)]
        yes: bool,
    },
    Deny {
        id: String,
    },
}

#[derive(Debug, Subcommand, Clone)]
pub enum GrantCmd {
    /// What is approved in advance, and lists that wait for a choice
    List {
        #[arg(long, short)]
        session: Option<String>,
        /// Also those that have ended
        #[arg(long)]
        all: bool,
    },
    Show {
        id: String,
    },
    /// Approve a command before it is needed
    Add {
        /// For this session
        #[arg(long, short, conflicts_with = "workspace")]
        session: Option<String>,
        /// For all work in a directory
        #[arg(long)]
        workspace: Option<String>,
        #[command(flatten)]
        terms: Terms,
        /// Also commands that begin in the same way
        #[arg(long)]
        similar: bool,
        /// Do not show the operation and ask
        #[arg(long)]
        yes: bool,
        #[arg(required = true, trailing_var_arg = true)]
        command: Vec<String>,
    },
    /// Choose from a list that the agent has proposed
    Choose {
        list: String,
        /// Numbers of operations; none approves nothing
        items: Vec<u64>,
        /// Numbers for which similar operations are approved too
        #[arg(long, value_delimiter = ',')]
        similar: Vec<u64>,
        /// Numbers that are refused; what is not named goes on waiting
        #[arg(long, value_delimiter = ',')]
        refuse: Vec<u64>,
        #[command(flatten)]
        terms: Terms,
        /// Do not show the list and ask
        #[arg(long)]
        yes: bool,
    },
    /// End an approval at once
    Withdraw {
        #[arg(required_unless_present = "all")]
        id: Option<String>,
        #[arg(long, conflicts_with = "id")]
        all: bool,
        /// With --all, only what holds for this session
        #[arg(long, short)]
        session: Option<String>,
    },
    /// What ran by an approval in advance, what waits and what was not done
    Report {
        #[arg(long, short)]
        session: Option<String>,
        #[arg(long, value_parser = past, default_value = "24h")]
        since: String,
    },
}

/// How long and how far an approval holds.
#[derive(Debug, Args, Clone)]
pub struct Terms {
    /// Such as 8h; without it, for this work
    #[arg(long = "for", value_parser = duration, conflicts_with_all = ["until", "until_withdrawn"])]
    pub time: Option<u64>,
    #[arg(long, value_parser = moment, conflicts_with = "until_withdrawn")]
    pub until: Option<String>,
    #[arg(long)]
    pub until_withdrawn: bool,
    /// Work it holds for; workspace includes schedules and monitors
    #[arg(long, value_parser = ["session", "subagents", "workspace"])]
    pub reach: Option<String>,
}

#[derive(Debug, Subcommand, Clone)]
pub enum WorkspaceCmd {
    List,
    Add {
        name: String,
        path: String,
        /// exclusive, coordinated or read_only
        #[arg(long, default_value = "coordinated")]
        policy: String,
    },
    Show {
        name: String,
    },
    Status {
        session: String,
    },
    Remove {
        name: String,
    },
}

#[derive(Debug, Subcommand, Clone)]
pub enum ProcessCmd {
    List,
    Output { id: String },
    Stop { id: String },
}

#[derive(Debug, Subcommand, Clone)]
pub enum AgentCmd {
    List,
    /// Subagents that files of this project or your own describe
    Definitions,
    Show {
        id: String,
    },
    Cancel {
        id: String,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum OnEvent {
    Record,
    Notify,
    Incident,
    Investigate,
}

#[derive(Debug, Args, Clone, Default)]
pub struct MonitorSpecArgs {
    /// Program with arguments, run at every interval
    #[arg(long, group = "check", num_args = 1.., allow_hyphen_values = true, value_terminator = ";")]
    pub command: Option<Vec<String>>,
    /// Shell script, run at every interval
    #[arg(long, group = "check")]
    pub shell: Option<String>,
    /// Long-running program whose output lines are events
    #[arg(long, group = "check", num_args = 1.., allow_hyphen_values = true, value_terminator = ";")]
    pub stream: Option<Vec<String>>,
    /// Process whose name or command line contains this
    #[arg(long, group = "check")]
    pub process: Option<String>,
    /// File or directory to watch for changes
    #[arg(long, group = "check")]
    pub file: Option<String>,
    /// Log file whose new lines are events
    #[arg(long, group = "check")]
    pub log: Option<String>,
    #[arg(long, group = "check")]
    pub http: Option<String>,
    /// HOST:PORT
    #[arg(long, group = "check")]
    pub tcp: Option<String>,
    #[arg(long, group = "check")]
    pub websocket: Option<String>,
    /// CPU, memory and disk of this host; limits default to 95, 90 and 90 percent
    #[arg(long, group = "check")]
    pub resources: bool,
    /// Let the agent look at something at every interval
    #[arg(long, group = "check")]
    pub prompt: Option<String>,
    /// Complete definition as a TOML or JSON file
    #[arg(long, group = "check")]
    pub spec: Option<PathBuf>,
    /// Time between checks, e.g. 30s
    #[arg(long, value_parser = duration)]
    pub interval: Option<u64>,
    #[arg(long, value_parser = duration)]
    pub timeout: Option<u64>,
    /// Only lines matching this regular expression count
    #[arg(long)]
    pub filter: Option<String>,
    #[arg(long)]
    pub exclude: Option<String>,
    /// Text an HTTP or WebSocket answer must contain
    #[arg(long)]
    pub contains: Option<String>,
    #[arg(long)]
    pub status: Option<u16>,
    /// Percent
    #[arg(long)]
    pub cpu: Option<f64>,
    #[arg(long)]
    pub memory: Option<f64>,
    #[arg(long)]
    pub disk: Option<f64>,
    /// Consecutive failures before an event
    #[arg(long)]
    pub failures: Option<u32>,
    /// P0 to P4
    #[arg(long)]
    pub severity: Option<String>,
    /// Quiet time after an event
    #[arg(long, value_parser = duration)]
    pub cooldown: Option<u64>,
    #[arg(long, value_enum)]
    pub on_event: Option<OnEvent>,
    /// Working directory
    #[arg(long, short = 'C', value_name = "DIR", requires = "on_event")]
    pub cwd: Option<String>,
    /// Name of a remediation action to run
    #[arg(long)]
    pub remediate: Option<String>,
    #[arg(long)]
    pub service: Option<String>,
    #[arg(long)]
    pub max_runs: Option<u64>,
    #[arg(long, value_parser = moment)]
    pub expires: Option<String>,
    #[arg(long)]
    pub description: Option<String>,
}

#[derive(Debug, Subcommand, Clone)]
pub enum MonitorCmd {
    List,
    Add {
        name: String,
        #[command(flatten)]
        spec: Box<MonitorSpecArgs>,
    },
    Show {
        name: String,
    },
    Enable {
        name: String,
    },
    Disable {
        name: String,
    },
    Remove {
        name: String,
    },
    /// Recorded events
    Logs {
        name: String,
        #[arg(long, short = 'n', default_value_t = 50)]
        limit: u64,
    },
    /// Check now
    Run {
        name: String,
    },
}

#[derive(Debug, Args, Clone, Default)]
pub struct ScheduleSpecArgs {
    /// Five-field cron expression
    #[arg(long, group = "when")]
    pub cron: Option<String>,
    #[arg(long, group = "when", value_parser = duration)]
    pub every: Option<u64>,
    /// Once, at a time (RFC 3339) or after a delay
    #[arg(long, group = "when", value_parser = moment)]
    pub at: Option<String>,
    /// IANA name such as Asia/Seoul
    #[arg(long)]
    pub timezone: Option<String>,
    /// Prompt for the agent
    #[arg(long, group = "what")]
    pub prompt: Option<String>,
    /// Session that receives the prompt; otherwise the schedule has its own
    #[arg(long, requires = "prompt")]
    pub session: Option<String>,
    /// daily, weekly, monthly, resources, activity or improvement
    #[arg(long, group = "what")]
    pub report: Option<String>,
    /// Remediation action to run
    #[arg(long, group = "what")]
    pub action: Option<String>,
    #[arg(long, short = 'C')]
    pub cwd: Option<String>,
    /// After downtime: `skip` missed runs, or `once` to catch up with one
    #[arg(long)]
    pub misfire: Option<String>,
    #[arg(long)]
    pub retries: Option<u32>,
    #[arg(long, value_parser = moment)]
    pub expires: Option<String>,
}

#[derive(Debug, Subcommand, Clone)]
pub enum ScheduleCmd {
    List,
    Show {
        name: String,
    },
    Add {
        name: String,
        #[command(flatten)]
        spec: Box<ScheduleSpecArgs>,
    },
    Remove {
        name: String,
    },
    Enable {
        name: String,
    },
    Disable {
        name: String,
    },
    /// Run now, in addition to the schedule
    Run {
        name: String,
    },
    /// Past runs
    History {
        name: String,
    },
}

#[derive(Debug, Subcommand, Clone)]
pub enum IncidentCmd {
    List {
        /// Include resolved ones
        #[arg(long)]
        all: bool,
        #[arg(long)]
        severity: Option<String>,
    },
    Show {
        id: String,
    },
    Create {
        title: String,
        #[arg(long, default_value = "P3")]
        severity: String,
        #[arg(long, default_value = "")]
        service: String,
        #[arg(long, default_value = "")]
        description: String,
    },
    #[command(visible_alias = "ack")]
    Acknowledge {
        id: String,
    },
    Resolve {
        id: String,
        #[arg(long)]
        note: Option<String>,
        /// Verified root cause
        #[arg(long)]
        cause: Option<String>,
        #[arg(long)]
        false_positive: bool,
    },
    Note {
        id: String,
        text: String,
    },
    /// Start an agent session on it
    Investigate {
        id: String,
    },
}

#[derive(Debug, Args, Clone)]
pub struct Report {
    /// daily, weekly, monthly, incident, resources, activity, improvement, custom or list
    pub kind: String,
    /// Incident for `incident`, report for `show`
    pub id: Option<String>,
    #[arg(long, value_parser = past)]
    pub from: Option<String>,
    #[arg(long, value_parser = past)]
    pub to: Option<String>,
    /// md, html or json
    #[arg(long, default_value = "md")]
    pub format: String,
    #[arg(long, short)]
    pub output: Option<PathBuf>,
    /// en or ko
    #[arg(long)]
    pub language: Option<String>,
}

#[derive(Debug, Subcommand, Clone)]
pub enum NotificationCmd {
    List,
    /// Send a test message through a channel
    Test {
        channel: String,
    },
}

#[derive(Debug, Subcommand, Clone)]
pub enum LearningCmd {
    /// Experiences, skill versions and proposals
    List,
    Show {
        id: String,
    },
    /// Look for recurring problems and new candidates now
    Run,
    /// Evaluate a candidate skill in isolation
    Validate {
        name: String,
    },
    Approve {
        name: String,
    },
    Activate {
        name: String,
    },
    Reject {
        name: String,
    },
    Deprecate {
        name: String,
    },
    Rollback {
        name: String,
    },
    Metrics,
}

#[derive(Debug, Subcommand, Clone)]
pub enum PolicyCmd {
    Status,
    /// Stop every action of every agent at once
    Pause,
    Resume,
    /// Switch automatic remediation on or off
    Remediation {
        state: Switch,
    },
}
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Switch {
    On,
    Off,
}

#[derive(Debug, Subcommand, Clone)]
pub enum MemoryCmd {
    /// Files with instructions here: what is read, what is not and why
    Files,
    /// Let a file outside the project that it names be read as instructions
    Allow {
        path: String,
        #[arg(long)]
        yes: bool,
    },
    /// Refuse a file outside the project that it names
    Deny {
        path: String,
    },
    Search {
        query: Vec<String>,
    },
    Show {
        id: String,
    },
    /// Remember something for all sessions
    Add {
        #[arg(required = true)]
        text: Vec<String>,
    },
    /// Open a memory in $VISUAL or $EDITOR
    Edit {
        id: String,
    },
    Delete {
        id: String,
    },
}

/// `90`, `30s`, `5m`, `2h`, `1d`.
pub fn duration(s: &str) -> Result<u64, String> {
    let (n, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: u64 = n.parse().map_err(|_| crate::view::tf("err.duration", &[("value", &format!("{s:?}"))]))?;
    let f = match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return Err(crate::view::tf("err.duration_unit", &[("value", &format!("{s:?}"))])),
    };
    n.checked_mul(f).filter(|n| *n < 1 << 40).ok_or_else(|| crate::view::t("err.too_long"))
}
fn time(s: &str, sign: i64) -> Result<String, String> {
    if let Some(t) = healix_core::parse_time(s) {
        return Ok(healix_core::fmt_time(t));
    }
    let d = duration(s).map_err(|_| crate::view::tf("err.moment", &[("value", &format!("{s:?}"))]))?;
    Ok(healix_core::fmt_time(chrono::Utc::now() + chrono::Duration::seconds(sign * d as i64)))
}
pub fn moment(s: &str) -> Result<String, String> {
    time(s, 1)
}
pub fn past(s: &str) -> Result<String, String> {
    time(s, -1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn auto_approve_only_starts_a_new_chat() {
        assert!(Cli::try_parse_from(["healix", "--auto-approve", "-m", "test"]).is_ok());
        for opt in ["--continue", "--resume", "--dashboard", "--json"] {
            assert!(Cli::try_parse_from(["healix", "--auto-approve", opt]).is_err(), "{opt}");
        }
        let mut c = Cli::try_parse_from(["healix", "--auto-approve", "run", "test"]).unwrap();
        assert_eq!(c.settle("run"), Err(("--auto-approve", "run".into())));
    }

    #[test]
    fn grammar_is_consistent() {
        Cli::command().debug_assert();
        Slash::command().debug_assert();
        let c = Cli::try_parse_from([
            "healix",
            "monitor",
            "add",
            "web",
            "--command",
            "curl",
            "-f",
            "x",
            ";",
            "--interval",
            "5m",
        ]);
        let Ok(Cli { cmd: Some(Cmd::Op(Op::Monitor { cmd: MonitorCmd::Add { spec, .. } })), .. }) = c else {
            panic!("{c:?}")
        };
        assert_eq!((spec.command.unwrap().len(), spec.interval), (3, Some(300)));
        assert!(matches!(Slash::try_parse_from(["task", "show", "x"]).unwrap().op, Op::Task { .. }));
        assert!(duration("5x").is_err() && duration("한").is_err() && past("10m").is_ok());
    }
}
