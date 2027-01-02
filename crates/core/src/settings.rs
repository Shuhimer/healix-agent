//! `settings.json`, in the format of Claude Code. Keys that mean the same
//! there have the same name and form here; everything that only this program
//! knows is under one key, `healix`.
use crate::config::{CONFIG_VERSION, Config, ConfigError, Profile, ProviderKind};
use crate::i18n::Said;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use url::Url;

/// The key with the settings of this program.
pub const OWN: &str = "healix";

/// Settings shared with Claude Code that have no place in [`Config`] itself.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Shared {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    /// Refuse what would need approval instead of asking.
    pub dont_ask: bool,
    /// Added to the environment of programs the agent starts.
    #[serde(skip)]
    pub env: BTreeMap<String, String>,
    pub hooks: BTreeMap<String, Vec<HookGroup>>,
    /// `disableAllHooks`, which also counts for those of a project.
    #[serde(skip)]
    pub hooks_off: bool,
    /// A program whose output is shown under the input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_line: Option<StatusCommand>,
    #[serde(skip)]
    pub sandbox: crate::sandbox::Sandbox,
    /// Directory that rules beginning with one slash refer to.
    #[serde(skip)]
    pub base: PathBuf,
    /// What has no effect here, and why.
    #[serde(skip)]
    pub notes: Vec<String>,
    /// `defaultMode` is `plan`, and nothing says that plans are carried out.
    #[serde(skip)]
    pub plans_only: bool,
    /// What must be corrected before the file can be used.
    #[serde(skip)]
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HookGroup {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    pub hooks: Vec<Hook>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hook {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// Of the type `http`: where the event is sent.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// The only variables that `headers` may refer to.
    #[serde(rename = "allowedEnvVars", skip_serializing_if = "Vec::is_empty")]
    pub env_vars: Vec<String>,
    /// Runs beside the work and decides nothing.
    #[serde(rename = "async", skip_serializing_if = "std::ops::Not::not")]
    pub aside: bool,
    /// Seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// A permission rule; the hook only runs for calls that it matches.
    #[serde(rename = "if", skip_serializing_if = "Option::is_none")]
    pub only_if: Option<String>,
}

impl Hook {
    /// Why it cannot be used.
    pub fn problem(&self) -> Option<String> {
        match self.kind.as_str() {
            "command" if !self.command.trim().is_empty() => None,
            "http" => self.address().err(),
            "command" => Some("a hook of the type command needs a command".into()),
            k => Some(format!("only hooks of the types command and http are supported, not {k:?}")),
        }
    }

    /// Where a hook of the type `http` sends the event, as the request reads it.
    /// What people and programs could read in different ways is refused.
    pub fn address(&self) -> Result<Url, String> {
        let odd = |c: char| c == '\\' || c.is_control() || c.is_whitespace();
        if self.url.contains(odd) || crate::text::unseen(&self.url).is_some() {
            return Err("the url of a hook contains a character that does not belong there".into());
        }
        let u = Url::parse(&self.url).map_err(|e| format!("the url of a hook cannot be read: {e}"))?;
        if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(str::is_empty) {
            return Err("a hook of the type http needs an http(s) url".into());
        }
        if !u.username().is_empty() || u.password().is_some() {
            return Err("the url of a hook may not contain a user or password; use headers".into());
        }
        Ok(u)
    }

    /// Whether it sends the value of a variable where others can read along.
    pub fn sends_in_the_clear(&self) -> bool {
        let Ok(u) = self.address() else { return false };
        let here = match u.host() {
            Some(url::Host::Domain(d)) => d == "localhost" || d.ends_with(".localhost"),
            Some(url::Host::Ipv4(a)) => a.is_loopback(),
            Some(url::Host::Ipv6(a)) => a.is_loopback(),
            None => false,
        };
        self.kind == "http" && u.scheme() == "http" && !here && self.headers.values().any(|v| v.contains('$'))
    }

    /// What it does, for people and records: without credentials, which an
    /// address may contain in any of its parts.
    pub fn runs(&self) -> String {
        if self.kind == "http" {
            return crate::redact::redact(&self.sends_to().0);
        }
        let args = self.args.iter().flatten().map(String::as_str);
        crate::redact::redact(&std::iter::once(self.command.as_str()).chain(args).collect::<Vec<_>>().join(" "))
    }

    /// The address without what may be a credential, and whether that is less
    /// than all of it.
    fn sends_to(&self) -> (String, bool) {
        let Ok(u) = self.address() else { return ("POST ?".into(), true) };
        let long = |p: &&str| p.len() > 15;
        let masked = u.query().is_some() || u.fragment().is_some() || u.path().split('/').any(|p| long(&p));
        let path: Vec<&str> = u.path().split('/').map(|p| if long(&p) { "…" } else { p }).collect();
        let port = u.port().map_or(String::new(), |p| format!(":{p}"));
        (format!("POST {}://{}{port}{}", u.scheme(), u.host_str().unwrap_or("?"), path.join("/")), masked)
    }

    /// All that it does, for a person who decides about it, and whether
    /// something had to be left out. Nothing that a shell would act on is.
    pub fn in_full(&self) -> (String, bool) {
        if self.kind == "http" {
            return self.sends_to();
        }
        let plain = |a: &String| !a.is_empty() && !a.contains(|c: char| c.is_whitespace() || "\"'\\".contains(c));
        let mut all = self.command.clone();
        for a in self.args.iter().flatten() {
            all.push(' ');
            all.push_str(&if plain(a) { a.clone() } else { format!("{a:?}") });
        }
        crate::redact::known(&all)
    }

    /// As in the file, without what is nobody's business.
    pub fn shown(&self) -> Value {
        let mut v = json!(self);
        if self.kind == "http" {
            v["url"] = json!(self.runs().trim_start_matches("POST "));
            for h in v["headers"].as_object_mut().into_iter().flat_map(Map::values_mut) {
                *h = json!("[REDACTED]");
            }
        }
        v
    }
}

/// `statusLine`: gets facts about the conversation as JSON and prints lines.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusCommand {
    #[serde(rename = "type")]
    pub kind: String,
    pub command: String,
    /// Columns to indent it by.
    pub padding: u8,
    /// Seconds after which it runs again although nothing happened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_interval: Option<u64>,
}

impl StatusCommand {
    fn from_value(v: &Value) -> Option<Self> {
        let command = v["command"].as_str().filter(|c| v["type"] == "command" && !c.trim().is_empty())?;
        Some(Self {
            kind: "command".into(),
            command: command.into(),
            padding: v["padding"].as_f64().map_or(0, |p| p.clamp(0.0, 100.0) as u8),
            refresh_interval: v["refreshInterval"].as_f64().map(|s| s.ceil().clamp(1.0, 86_400.0) as u64),
        })
    }
}

pub const HOOK_EVENTS: [&str; 15] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "PermissionDenied",
    "PostToolUse",
    "PostToolUseFailure",
    "Notification",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "StopFailure",
    "PreCompact",
    "PostCompact",
    "SessionEnd",
];

/// Drop what cannot run, and say so. What concerns a guard goes to `problems`,
/// because one that never runs must not go unnoticed.
fn usable(hooks: &mut BTreeMap<String, Vec<HookGroup>>, notes: &mut Vec<String>, problems: &mut Vec<String>) {
    hooks.retain(|e, groups| {
        if !HOOK_EVENTS.contains(&e.as_str()) {
            notes.push(format!("hooks.{e} has no effect here"));
            return false;
        }
        for h in groups.iter_mut() {
            h.hooks.retain(|h| {
                let why = h.problem().map(|p| format!("hooks.{e}: {p}"));
                let ok = why.is_none();
                if e == "PreToolUse" {
                    problems.extend(why)
                } else {
                    notes.extend(why)
                }
                ok
            });
        }
        true
    });
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Permissions {
    allow: Vec<String>,
    ask: Vec<String>,
    deny: Vec<String>,
    default_mode: Option<String>,
    additional_directories: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct File {
    healix: Config,
    model: Option<String>,
    fallback_model: Option<OneOrMany>,
    effort_level: Option<String>,
    language: Option<String>,
    env: BTreeMap<String, String>,
    permissions: Permissions,
    hooks: BTreeMap<String, Vec<HookGroup>>,
    status_line: Option<Value>,
    disable_all_hooks: bool,
    cleanup_period_days: Option<u32>,
    default_shell: Option<String>,
    api_key_helper: Option<String>,
    sandbox: crate::sandbox::Raw,
    minimum_version: Option<String>,
    auto_updates_channel: Option<String>,
}

/// Keys with an effect, here or in `File`.
pub(crate) const USED: &[&str] = &[
    OWN,
    "$schema",
    "model",
    "fallbackModel",
    "effortLevel",
    "language",
    "env",
    "permissions",
    "hooks",
    "statusLine",
    "disableAllHooks",
    "cleanupPeriodDays",
    "defaultShell",
    "apiKeyHelper",
    "sandbox",
    "minimumVersion",
    "autoUpdatesChannel",
];
const USED_PERMISSIONS: &[&str] = &["allow", "ask", "deny", "defaultMode", "additionalDirectories"];

/// Whether a variable of this name usually holds a credential.
pub fn credential_name(name: &str) -> bool {
    let n = name.to_uppercase();
    ["_KEY", "_TOKEN", "_SECRET", "_PASSWORD", "_CREDENTIALS"].iter().any(|e| n.ends_with(e)) || n.contains("_SECRET_")
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

/// The host account's default directory for sessions without an explicit path.
pub fn session_home() -> Option<PathBuf> {
    home().or_else(|| std::env::current_dir().ok())
}

/// `~/x` as an absolute path.
pub fn expand_home(p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), home()) {
        (Some(rest), Some(h)) => h.join(rest),
        _ => p.into(),
    }
}

pub fn parse(src: &str, path: &Path) -> Result<Config, ConfigError> {
    // Windows editors commonly write a byte order mark.
    let src = src.trim_start_matches('\u{feff}');
    let src = if src.trim().is_empty() { "{}" } else { src };
    let err = |e: serde_json::Error| ConfigError::Parse(path.into(), e.to_string());
    let all: Value = serde_json::from_str(src).map_err(err)?;
    let version = all[OWN]["version"].as_i64().unwrap_or(CONFIG_VERSION);
    if version > CONFIG_VERSION {
        return Err(ConfigError::TooNew(version));
    }
    // From the text again, so that errors carry line numbers.
    let f: File = serde_json::from_str(src).map_err(err)?;
    let mut c = apply(f);
    let mode = &all["permissions"]["defaultMode"];
    if mode == "plan" && all[OWN]["policy"]["plan"] != true && all[OWN]["policy"]["profile"] != "read_only" {
        // Up to 0.1.3 this mode meant that nothing may be changed, whatever the
        // profile was. No file from then has the other key, so only that one
        // says that somebody knows what a yes to a plan leads to.
        c.policy.profile = Profile::ReadOnly;
        c.shared.plans_only = true;
        let m = format!(
            "permissions.defaultMode: \"plan\" alone permits no changes, even after a yes to a plan, whatever \
             {OWN}.policy.profile is; to have plans carried out with that profile, set {OWN}.policy.plan to true"
        );
        c.shared.notes.push(m);
    }
    // From here on the keys do not appear in anything that is shown or stored.
    let keys = c.providers.values().filter_map(|p| p.api_key.as_deref());
    keys.chain(c.search.api_key.as_deref()).for_each(crate::secret::register_key);
    c.shared.base = path.parent().unwrap_or(Path::new("")).to_path_buf();
    let unused = |v: &Value, used: &[&str], prefix: &str| -> Vec<String> {
        let keys = v.as_object().into_iter().flat_map(Map::keys);
        keys.filter(|k| !used.contains(&k.as_str())).map(|k| format!("{prefix}{k} has no effect here")).collect()
    };
    c.shared.notes.extend(unused(&all, USED, ""));
    c.shared.notes.extend(unused(&all["permissions"], USED_PERMISSIONS, "permissions."));
    Ok(c)
}

fn apply(f: File) -> Config {
    let mut c = f.healix;
    let (mut notes, mut problems) = (vec![], vec![]);
    if let Some(m) = f.model {
        match m.split_once('/').filter(|(p, _)| c.providers.contains_key(*p)) {
            Some((p, m)) => (c.model.provider, c.model.name) = (p.into(), m.into()),
            None => c.model.name = m,
        }
        if c.model.provider.is_empty() {
            match c.providers.keys().next() {
                Some(p) if c.providers.len() == 1 => c.model.provider = p.clone(),
                Some(_) => problems.push("model: write PROVIDER/MODEL, because there are several providers".into()),
                None => notes.push(format!("model has no effect without a provider in {OWN}.providers")),
            }
        }
    }
    match f.fallback_model {
        Some(OneOrMany::One(m)) => c.model.fallback = vec![m],
        Some(OneOrMany::Many(m)) => c.model.fallback = m,
        None => {}
    }
    if let Some(e) = f.effort_level {
        for p in c.providers.values_mut() {
            let key = match p.kind {
                ProviderKind::Anthropic => "output_config",
                ProviderKind::Openai => "reasoning",
                ProviderKind::OpenaiCompatible => {
                    if !p.extra_body.contains_key("reasoning_effort") {
                        p.inherited_effort = Some(e.clone());
                    }
                    continue;
                }
                ProviderKind::Mock => continue,
            };
            let o = p.extra_body.entry(key).or_insert_with(|| json!({}));
            if let Some(o) = o.as_object_mut()
                && !o.contains_key("effort")
            {
                p.inherited_effort = Some(e.clone());
                o.insert("effort".into(), json!(e));
            }
        }
    }
    if let Some(h) = f.api_key_helper {
        for p in c.providers.values_mut().filter(|p| p.kind == ProviderKind::Anthropic && p.api_key.is_none()) {
            p.api_key = Some(format!("command:{}", expand_home(&h).display()));
        }
    }
    if let Some(l) = f.language {
        c.language.conversation = l;
    }
    if let Some(d) = f.cleanup_period_days {
        c.storage.session_retention_days = d;
    }
    if let Some(s) = f.default_shell {
        c.execution.shell = s;
    }
    if let Some(v) = f.minimum_version {
        c.updates.minimum_version = v;
    }
    // Only finished versions are ever offered, so both names mean the same.
    if let Some(ch) = f.auto_updates_channel.filter(|c| !matches!(c.as_str(), "latest" | "stable")) {
        notes.push(format!("autoUpdatesChannel: there is no channel {ch:?}; finished versions are used"));
    }
    let (sandbox, more, wrong) = crate::sandbox::read(f.sandbox, c.execution.sandbox_network);
    // A project can switch it on, and then these say what it does too. But
    // nobody has to correct what is not in use.
    if sandbox.enabled {
        notes.extend(more);
        problems.extend(wrong);
    }
    let mut env = f.env;
    env.retain(|k, _| {
        let secret = credential_name(k);
        if secret {
            notes.push(format!("env.{k} is ignored: put the key into api_key of the provider"));
        }
        !secret
    });
    let p = f.permissions;
    for r in p.allow.iter().chain(&p.ask).chain(&p.deny) {
        if let Err(e) = split_rule(r) {
            problems.push(format!("permissions: {e}"));
        }
    }
    let for_files =
        |r: &&String| split_rule(r).is_ok_and(|(t, what)| what.is_some() && matches!(t, "Read" | "Edit" | "Write"));
    if sandbox.enabled && p.deny.iter().any(|r| for_files(&r)) {
        notes.push(
            "permissions.deny: rules for files are no limits of the sandbox; for those use sandbox.filesystem.denyRead \
             and denyWrite"
                .into(),
        );
    }
    let mut dont_ask = false;
    if let Some(m) = &p.default_mode {
        c.policy.profile = match m.as_str() {
            "default" | "manual" | "acceptEdits" | "dontAsk" => Profile::Interactive,
            // What applies after planning is said in our own part, see `parse`.
            "plan" => c.policy.profile,
            "auto" => Profile::Autonomous,
            "bypassPermissions" => {
                notes
                    .push("permissions.defaultMode: bypassPermissions works like auto; risky actions still ask".into());
                Profile::Autonomous
            }
            _ => {
                problems.push(format!(
                    "permissions.defaultMode: unknown mode {m:?}; use default, acceptEdits, plan, auto or dontAsk"
                ));
                Profile::ReadOnly
            }
        };
        c.policy.auto_accept_edits |= m == "acceptEdits";
        c.policy.plan |= m == "plan";
        dont_ask = m == "dontAsk";
    }
    for d in &p.additional_directories {
        let d = expand_home(d);
        if d.is_absolute() {
            c.policy.write_paths.push(d);
        } else {
            notes.push(format!("permissions.additionalDirectories: {} is ignored; use an absolute path", d.display()));
        }
    }
    let status_line = f.status_line.and_then(|v| {
        // Looks are no reason to refuse the file.
        let s = StatusCommand::from_value(&v);
        if s.is_none() {
            notes.push("statusLine has no effect here without the type command and a command".into());
        }
        // They are programs to run at certain moments, just like hooks.
        s.filter(|_| !f.disable_all_hooks)
    });
    let mut hooks = if f.disable_all_hooks { BTreeMap::new() } else { f.hooks };
    usable(&mut hooks, &mut notes, &mut problems);
    c.shared = Shared {
        allow: p.allow,
        ask: p.ask,
        deny: p.deny,
        dont_ask,
        env,
        hooks,
        hooks_off: f.disable_all_hooks,
        status_line,
        sandbox,
        notes,
        problems,
        ..Default::default()
    };
    c
}

/// `Tool` or `Tool(what)`; an empty `what` and `*` mean everything.
pub fn split_rule(rule: &str) -> Result<(&str, Option<&str>), String> {
    let r = rule.trim();
    let (tool, what) = match r.split_once('(') {
        None => (r, None),
        Some((t, rest)) => {
            (t, Some(rest.strip_suffix(')').ok_or(format!("{rule:?}: the closing parenthesis is missing"))?))
        }
    };
    if tool.is_empty() || tool.contains(|c: char| c.is_whitespace() || c == ')') {
        return Err(format!("{rule:?}: write Tool or Tool(what)"));
    }
    Ok((tool, what.map(str::trim).filter(|w| !w.is_empty() && *w != "*")))
}

/// Permission rules of a file in a project. A project is not trusted to
/// allow anything, only to forbid or to ask.
pub fn project_rules(src: &str) -> Result<(Vec<String>, Vec<String>), String> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct P {
        permissions: Permissions,
    }
    let src = src.trim_start_matches('\u{feff}');
    let p: P = serde_json::from_str(if src.trim().is_empty() { "{}" } else { src }).map_err(|e| e.to_string())?;
    p.permissions.deny.iter().chain(&p.permissions.ask).try_for_each(|r| split_rule(r).map(drop))?;
    Ok((p.permissions.deny, p.permissions.ask))
}

/// Hooks that one settings file of a project proposes.
#[derive(Debug, Default)]
pub struct ProjectHooks {
    pub hooks: BTreeMap<String, Vec<HookGroup>>,
    /// As in the file, also what is not used.
    pub raw: Value,
    pub off: bool,
    pub notes: Vec<String>,
}

pub fn project_hooks(src: &str) -> Result<ProjectHooks, String> {
    let src = src.trim_start_matches('\u{feff}');
    let all: Value = serde_json::from_str(if src.trim().is_empty() { "{}" } else { src }).map_err(|e| e.to_string())?;
    let mut p = ProjectHooks { off: all["disableAllHooks"] == true, raw: all["hooks"].clone(), ..Default::default() };
    if !p.raw.is_null() {
        p.hooks = serde_json::from_value(p.raw.clone()).map_err(|e| format!("hooks: {e}"))?;
    }
    let mut problems = vec![];
    usable(&mut p.hooks, &mut p.notes, &mut problems);
    p.notes.extend(problems);
    p.hooks.retain(|_, g| g.iter().any(|g| !g.hooks.is_empty()));
    Ok(p)
}

/// The complete path of a key as people write it: `policy.profile` is short
/// for `healix.policy.profile`.
pub fn full_key(key: &str) -> Vec<String> {
    let mut k: Vec<String> = key.split('.').map(String::from).collect();
    let own = serde_json::to_value(Config::default()).is_ok_and(|v| v.get(&k[0]).is_some());
    // `model` and `language` exist in both places, with parts only in ours.
    let shared = USED.contains(&k[0].as_str()) && (k.len() == 1 || !own);
    if own && !shared {
        k.insert(0, OWN.into());
    }
    k
}

/// Set one value; `null` removes it.
pub fn set(doc: &mut Value, key: &[String], v: Value) -> Result<(), ConfigError> {
    let (last, parents) = key.split_last().ok_or_else(|| ConfigError::Edit(Said::new("err.settings.empty")))?;
    let mut at = doc;
    for (i, p) in parents.iter().enumerate() {
        let o = at
            .as_object_mut()
            .ok_or_else(|| ConfigError::Edit(Said::new("err.settings.object").with("key", key[..i].join("."))))?;
        at = o.entry(p.as_str()).or_insert_with(|| json!({}));
    }
    let o = at
        .as_object_mut()
        .ok_or_else(|| ConfigError::Edit(Said::new("err.settings.object").with("key", parents.join("."))))?;
    if v.is_null() {
        o.shift_remove(last);
    } else if parents == ["env"] && (v.is_number() || v.is_boolean()) {
        // `set env.NAME 1` means the text "1".
        o.insert(last.clone(), json!(v.to_string()));
    } else {
        o.insert(last.clone(), v);
    }
    Ok(())
}

/// The person has just chosen to begin with planning, or takes it over from a
/// program where that leads to work after a yes. So `doc` must also say that
/// this is meant. `before` is what `defaultMode` was: if it was there already,
/// it may mean that nothing is to be changed. Returns whether something was added.
pub fn carry_out_plans(doc: &mut Value, before: &Value) -> bool {
    let chosen = doc["permissions"]["defaultMode"] == "plan" && before != "plan";
    if !chosen || doc[OWN]["policy"]["plan"] == true {
        return false;
    }
    doc[OWN]["policy"]["plan"] = json!(true);
    true
}

/// Take over the shared settings of another file, such as the one of Claude
/// Code. What is already set stays; lists of rules and hooks are joined.
/// Returns what was left out.
pub fn import(mine: &mut Value, other: Value) -> Vec<String> {
    let mut left = vec![];
    let Some(mine) = mine.as_object_mut() else { return left };
    for (k, v) in other.as_object().cloned().unwrap_or_default() {
        if k == OWN || !USED.contains(&k.as_str()) {
            left.push(format!("{k} has no effect here"));
            continue;
        }
        match (k.as_str(), v) {
            // Short names such as "opus" mean nothing to the service itself.
            ("model" | "fallbackModel", v) if v.as_str().is_none_or(|m| !m.contains(['-', '/'])) => {
                left.push(format!("{k} is not the full name of a model"));
            }
            ("env", Value::Object(o)) => {
                let to = mine.entry("env").or_insert_with(|| json!({}));
                for (n, v) in o {
                    if credential_name(&n) {
                        left.push(format!("env.{n} looks like a credential"));
                    } else if to.get(&n).is_none() {
                        to[n] = v;
                    }
                }
            }
            (_, v) => join(mine.entry(k).or_insert(Value::Null), v),
        }
    }
    left
}

fn join(to: &mut Value, from: Value) {
    match (to, from) {
        (to @ Value::Null, v) => *to = v,
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                join(a.entry(k).or_insert(Value::Null), v);
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for v in b {
                if !a.contains(&v) {
                    a.push(v);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(v: Value) -> Config {
        parse(&v.to_string(), Path::new("/c/settings.json")).unwrap()
    }

    #[test]
    fn imported_effort_is_a_preference_and_does_not_imply_support() {
        let c = read(json!({"effortLevel":"high","healix":{"providers":{
            "chat":{"kind":"openai_compatible","base_url":"https://example.invalid"},
            "responses":{"kind":"openai"},
            "proxy":{"kind":"openai_compatible","supports_effort":true,"base_url":"https://example.invalid"},
            "claude":{"kind":"anthropic"},
            "explicit":{"kind":"anthropic","extra_body":{"output_config":{"effort":"max"}}}
        }}}));
        for name in ["chat", "responses"] {
            let p = &c.providers[name];
            assert_eq!(p.effort("gpt-5.2-2025-12-11"), Some("high"));
            assert_eq!(p.effort("gpt-5-incompatible"), None);
            assert_eq!(p.effort("gpt-4o"), None);
        }
        assert_eq!(c.providers["claude"].effort("claude-opus-4-5-20251101"), Some("high"));
        assert_eq!(c.providers["claude"].effort("claude-haiku-4-5"), None);
        assert_eq!(c.providers["proxy"].effort("custom"), Some("high"));
        assert_eq!(c.providers["explicit"].effort("claude-opus-4-6"), Some("max"));
    }

    #[test]
    fn a_file_of_claude_code_works_as_it_is() {
        let docs = if cfg!(windows) { "D:\\docs" } else { "/data/docs" };
        let c = read(json!({
            "$schema": "https://json.schemastore.org/claude-code-settings.json",
            "model": "claude-x-1", "language": "korean", "cleanupPeriodDays": 20, "effortLevel": "high",
            "env": {"NODE_ENV": "test", "ANTHROPIC_API_KEY": "sk-raw"},
            "permissions": {"allow": ["Bash(npm run *)"], "ask": ["Bash(git push *)"], "deny": ["Read(./.env)"],
                "defaultMode": "acceptEdits", "additionalDirectories": [docs, "../x"], "disableAutoMode": "disable"},
            "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "x.sh", "timeout": 5}]}],
                "FileChanged": [{"hooks": []}]},
            "statusLine": {"type": "command", "command": "y"},
            "healix": {"providers": {"claude": {"kind": "anthropic", "api_key": "env:K"}}},
        }));
        assert_eq!(c.validate(), Vec::<String>::new());
        assert_eq!((c.model.provider.as_str(), c.model.name.as_str()), ("claude", "claude-x-1"));
        assert_eq!((c.language.conversation.as_str(), c.storage.session_retention_days), ("korean", 20));
        assert!(c.policy.auto_accept_edits && c.policy.profile == Profile::Interactive);
        assert_eq!(c.policy.write_paths.len(), 1);
        assert_eq!(c.providers["claude"].extra_body["output_config"]["effort"], "high");
        assert_eq!(c.shared.env.keys().collect::<Vec<_>>(), ["NODE_ENV"]);
        assert_eq!(c.shared.hooks.len(), 1);
        assert_eq!(c.shared.status_line.as_ref().unwrap().command, "y");
        let v = json!({"disableAllHooks": true, "statusLine": {"type": "command", "command": "y"}});
        assert!(read(v).shared.status_line.is_none(), "it is a program like a hook");
        for odd in [json!({"type": "http"}), json!("x"), json!({"type": "command", "command": 1})] {
            let c = read(json!({"statusLine": odd}));
            assert!(c.shared.status_line.is_none() && c.shared.notes[0].contains("statusLine"));
        }
        assert!(read(json!({"statusLine": null})).shared.notes.is_empty());
        for (padding, interval, want) in [
            (json!(-1), json!(0.5), (0, Some(1))),
            (json!(null), json!(null), (0, None)),
            (json!(3), json!(u64::MAX), (3, Some(86_400))),
        ] {
            let v = json!({"type": "command", "command": "y", "padding": padding, "refreshInterval": interval});
            let s = read(json!({"statusLine": v})).shared.status_line.unwrap();
            assert_eq!((s.padding, s.refresh_interval), want);
        }
        for what in ["ANTHROPIC_API_KEY", "../x", "hooks.FileChanged", "permissions.disableAutoMode"] {
            assert!(c.shared.notes.iter().any(|n| n.contains(what)), "{what}: {:?}", c.shared.notes);
        }
        assert!(!format!("{:?}", c.shared).contains("sk-raw"));
    }

    #[test]
    fn plan_alone_permits_no_more_than_it_did() {
        let c = read(json!({"permissions": {"defaultMode": "plan"}}));
        assert!(c.policy.plan && c.policy.profile == Profile::ReadOnly);
        assert!(c.shared.notes.iter().any(|n| n.contains("healix.policy.plan")), "{:?}", c.shared.notes);
        let with = |own: Value| read(json!({"permissions": {"defaultMode": "plan"}, "healix": {"policy": own}}));
        // As 0.1.3 read it: the mode was stronger than the profile.
        for profile in ["interactive", "supervised", "autonomous"] {
            for own in [json!({"profile": profile}), json!({"profile": profile, "plan": false})] {
                let c = with(own);
                assert!(
                    c.policy.plan && c.policy.profile == Profile::ReadOnly && c.shared.notes.len() == 1,
                    "{profile}"
                );
            }
            let c = with(json!({"profile": profile, "plan": true}));
            assert!(c.policy.plan && c.policy.profile != Profile::ReadOnly && c.shared.notes.is_empty(), "{profile}");
        }
        assert_eq!(with(json!({"plan": true})).policy.profile, Profile::Interactive);
        for own in [json!({"profile": "read_only"}), json!({"profile": "read_only", "plan": true})] {
            let c = with(own);
            assert!(c.policy.profile == Profile::ReadOnly && c.shared.notes.is_empty(), "it says so itself");
        }
        assert!(!read(json!({"permissions": {"defaultMode": "default"}})).policy.plan);
    }

    #[test]
    fn who_chooses_planning_wants_plans_carried_out() {
        let plan = json!({"permissions": {"defaultMode": "plan"}});
        let mut doc = plan.clone();
        assert!(carry_out_plans(&mut doc, &Value::Null));
        assert_eq!(doc["healix"]["policy"], json!({"plan": true}));
        assert!(!carry_out_plans(&mut doc, &Value::Null), "it is there already");
        assert!(!carry_out_plans(&mut plan.clone(), &json!("plan")), "it was there and may mean never");
        let mut doc = plan;
        doc["healix"] = json!({"policy": {"profile": "read_only"}});
        assert!(carry_out_plans(&mut doc, &Value::Null));
        assert_eq!(doc["healix"]["policy"]["profile"], "read_only", "that stays the most");
        assert!(!carry_out_plans(&mut json!({}), &Value::Null));
    }

    #[test]
    fn protection_that_does_not_exist_here_is_an_error() {
        for v in [
            json!({"sandbox": {"enabled": true, "filesystem": {"ask": {"write": ["/x"]}}}}),
            json!({"hooks": {"PreToolUse": [{"hooks": [{"type": "http", "url": "x"}]}]}}),
            json!({"permissions": {"defaultMode": "delegate"}}),
        ] {
            assert_eq!(read(v.clone()).validate().len(), 1, "{v}");
        }
    }

    #[test]
    fn hooks_over_http_show_no_credentials() {
        let h = |url: &str| Hook { kind: "http".into(), url: url.into(), ..Default::default() };
        for (url, want) in [
            ("https://h.example:8443/a/b?key=v#x", "POST https://h.example:8443/a/b"),
            ("http://2130706433/x", "POST http://127.0.0.1/x"),
            (
                "https://hooks.example/services/T0001/abcdefghijklmnopqrstuvwx",
                "POST https://hooks.example/services/T0001/…",
            ),
            ("http://127.0.0.1:9?token=v", "POST http://127.0.0.1:9/"),
        ] {
            assert_eq!(h(url).runs(), want);
        }
        let v = json!({"hooks": {"Stop": [{"hooks": [{"type": "http", "url": "https://h.example/x?k=hush", "async": true,
            "headers": {"X-Key": "literal-value", "Authorization": "Bearer $T"}, "allowedEnvVars": ["T"]}]}]}});
        let c = read(v);
        assert!(c.validate().is_empty());
        let h = &c.shared.hooks["Stop"][0].hooks[0];
        assert!(h.aside && h.env_vars == ["T"] && h.headers["Authorization"] == "Bearer $T");
        let t = h.shown().to_string();
        assert!(!t.contains("literal-value") && !t.contains("hush") && t.contains("allowedEnvVars"), "{t}");
    }

    #[test]
    fn an_address_that_can_be_misread_is_refused() {
        let h = |url: &str| Hook { kind: "http".into(), url: url.into(), ..Default::default() };
        for url in [
            r"http://127.0.0.1:9\@trusted.example/hook",
            r"http:\\h.example/x",
            "https://trusted.example@evil.example/",
            "https://me:pw123@h.example/",
            "https://h.example/a\nb",
            "https://h.example/\u{202e}a",
            " https://h.example/",
            "https://",
            "https://h.example:99999/",
            "file:///etc/passwd",
        ] {
            assert!(h(url).problem().is_some(), "{url}");
            assert!(!h(url).runs().contains("example") && !h(url).runs().contains("pw123"), "{url}");
        }
        assert!(h("https://h.example/hook").problem().is_none());
    }

    #[test]
    fn a_header_in_the_clear_is_noticed() {
        let h = |url: &str, v: &str| Hook {
            kind: "http".into(),
            url: url.into(),
            headers: [("X-Key".to_string(), v.to_string())].into(),
            ..Default::default()
        };
        assert!(h("http://h.example/", "$KEY").sends_in_the_clear());
        for (u, v) in [
            ("https://h.example/", "$KEY"),
            ("http://127.1.2.3/", "$KEY"),
            ("http://[::1]:8/", "$KEY"),
            ("http://localhost/", "$KEY"),
            ("http://h.example/", "x"),
        ] {
            assert!(!h(u, v).sends_in_the_clear(), "{u}");
        }
    }

    #[test]
    fn who_decides_sees_all_of_a_command() {
        let c = |command: &str, args: Option<&[&str]>| {
            let args = args.map(|a| a.iter().map(|a| a.to_string()).collect());
            Hook { kind: "command".into(), command: command.into(), args, ..Default::default() }.in_full()
        };
        let sly = "API_KEY=$(touch${IFS}PWNED) true";
        assert_eq!(c(sly, None), (sly.into(), false));
        assert_eq!(c("node", Some(&["a b", "", "c"])), (r#"node "a b" "" c"#.into(), false));
        crate::redact::register("known-value-77");
        assert_eq!(c("x known-value-77", None), ("x [REDACTED]".into(), true));
        crate::redact::register("$(known-value-78)");
        assert_eq!(c("x $(known-value-78)", None), ("x $(known-value-78)".into(), false));
    }

    #[test]
    fn hooks_of_a_project_are_read_by_themselves() {
        let p = project_hooks(
            &json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "x"}, {"type": "prompt"}]}], "Odd": []}})
                .to_string(),
        )
        .unwrap();
        assert_eq!((p.hooks.len(), p.hooks["Stop"][0].hooks.len(), p.notes.len(), p.off), (1, 1, 2, false));
        assert!(project_hooks("").unwrap().hooks.is_empty() && project_hooks("{").is_err());
        assert!(project_hooks(r#"{"hooks": {"Stop": 1}}"#).is_err());
        assert!(project_hooks(r#"{"disableAllHooks": true}"#).unwrap().off);
    }

    #[test]
    fn errors_name_the_line() {
        let e = parse("{\n\"healix\": {\n\"polizy\": 1}}", Path::new("s.json")).unwrap_err().to_string();
        assert!(e.contains("polizy") && e.contains("line 3"), "{e}");
        assert!(matches!(parse(r#"{"healix":{"version":99}}"#, Path::new("s")), Err(ConfigError::TooNew(99))));
        assert!(parse("\u{feff}", Path::new("s")).is_ok());
    }

    #[test]
    fn several_providers_need_a_choice() {
        let two = json!({"a": {"kind": "mock"}, "b": {"kind": "mock"}});
        assert_eq!(read(json!({"model": "m", "healix": {"providers": two}})).validate().len(), 1);
        let c = read(json!({"model": "b/x/y", "fallbackModel": ["a/z"], "healix": {"providers": two}}));
        assert!(c.validate().is_empty());
        assert_eq!((c.model.provider.as_str(), c.model.name.as_str()), ("b", "x/y"));
    }

    #[test]
    fn keys_have_short_forms() {
        assert_eq!(full_key("policy.profile").join("."), "healix.policy.profile");
        assert_eq!(full_key("language.interface").join("."), "healix.language.interface");
        for k in ["model", "language", "permissions.defaultMode", "env.X", "healix.agent.max_steps"] {
            assert_eq!(full_key(k).join("."), k);
        }
        let mut v = json!({"z": 1, "a": 2});
        set(&mut v, &full_key("agent.max_steps"), json!(5)).unwrap();
        set(&mut v, &full_key("a"), Value::Null).unwrap();
        assert_eq!(v.to_string(), r#"{"z":1,"healix":{"agent":{"max_steps":5}}}"#, "the order is kept");
        assert!(set(&mut v, &full_key("z.y"), json!(5)).is_err());
    }

    #[test]
    fn import_adds_and_never_replaces() {
        let mut mine = json!({"model": "p/mine", "permissions": {"allow": ["A"], "defaultMode": "plan"}});
        let left = import(
            &mut mine,
            json!({"model": "opus", "permissions": {"allow": ["A", "B"], "defaultMode": "auto"}, "theme": "x",
                "env": {"A": "1", "MY_TOKEN": "raw"}, "healix": {"x": 1}}),
        );
        assert_eq!(
            mine,
            json!({"model": "p/mine", "permissions": {"allow": ["A", "B"], "defaultMode": "plan"}, "env": {"A": "1"}})
        );
        assert_eq!(left.len(), 4, "{left:?}");
        assert!(!format!("{left:?}").contains("raw"));
    }

    #[test]
    fn the_examples_are_valid_and_used_completely() {
        let whole = include_str!("../../../examples/settings.json");
        let pod = include_str!("../../../examples/kubernetes/statefulset.yaml");
        let pod = pod.split_once("settings.json: |").unwrap().1.split_once("---").unwrap().0;
        for src in [whole, pod] {
            let c = parse(src, Path::new("settings.json")).unwrap();
            assert_eq!((c.validate(), &c.shared.notes), (vec![], &vec![]));
            assert!(c.model.name == "your-model");
        }
    }
}
