//! Reading the settings of other coding agents, so that somebody who has one
//! need not write the same things again.
//!
//! Nothing here writes, runs or contacts anything, and no value of a secret
//! leaves the file it is in: what is taken over is a reference to it. Only the
//! person's own files are read, never those of a project.
use crate::config::{McpServerConfig, ProviderConfig};
use crate::secret;
use crate::settings::{self, credential_name, expand_home};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// Something that is not taken over, and the text that says why
/// (`import.why.*`).
#[derive(Debug, Clone, PartialEq)]
pub struct Left {
    pub what: String,
    pub why: &'static str,
}

/// What one agent has.
#[derive(Debug, Default)]
pub struct Found {
    pub id: &'static str,
    pub name: &'static str,
    pub files: Vec<PathBuf>,
    /// `provider/model`.
    pub model: Option<String>,
    /// As under `healix.providers` and `healix.mcp`.
    pub providers: Map<String, Value>,
    pub mcp: Map<String, Value>,
    /// Shared keys that only restrict or are neutral.
    pub shared: Map<String, Value>,
    /// Shared keys that take away questions, for a separate yes.
    pub loose: Map<String, Value>,
    /// Name below `skills` or `commands`, and what to copy.
    pub skills: Vec<(String, PathBuf)>,
    pub commands: Vec<(PathBuf, PathBuf)>,
    /// Definitions of subagents, below `agents`.
    pub agents: Vec<(PathBuf, PathBuf)>,
    pub instructions: Option<PathBuf>,
    pub left: Vec<Left>,
}

/// Where the agents keep their files.
#[derive(Debug, Clone)]
pub struct Places {
    pub claude: PathBuf,
    pub claude_state: PathBuf,
    pub opencode: PathBuf,
    pub opencode_data: PathBuf,
    pub pi: PathBuf,
    pub codex: PathBuf,
}
impl Places {
    pub fn under(home: &Path) -> Self {
        Self {
            claude: home.join(".claude"),
            claude_state: home.join(".claude.json"),
            opencode: home.join(".config/opencode"),
            opencode_data: home.join(".local/share/opencode"),
            pi: home.join(".pi/agent"),
            codex: home.join(".codex"),
        }
    }
    pub fn here() -> Option<Self> {
        let home = expand_home("~/");
        if !home.is_absolute() {
            return None;
        }
        let var = |n: &str| std::env::var_os(n).map(PathBuf::from).filter(|p| p.is_absolute());
        let mut p = Self::under(&home);
        if let Some(d) = var("CLAUDE_CONFIG_DIR") {
            (p.claude_state, p.claude) = (d.join(".claude.json"), d);
        }
        if let Some(d) = var("XDG_CONFIG_HOME") {
            p.opencode = d.join("opencode");
        }
        if let Some(d) = var("XDG_DATA_HOME") {
            p.opencode_data = d.join("opencode");
        }
        if let Some(d) = var("PI_CODING_AGENT_DIR") {
            p.pi = d;
        }
        if let Some(d) = var("CODEX_HOME") {
            p.codex = d;
        }
        Some(p)
    }
}

pub const IDS: [&str; 4] = ["claude", "opencode", "pi", "codex"];

/// Every agent that has something to take over.
pub fn discover(p: &Places) -> Vec<Found> {
    let all = [claude(p), opencode(p), pi(p), codex(p)];
    let some = |f: &Found| !(f.files.is_empty() && f.skills.is_empty() && f.commands.is_empty() && f.agents.is_empty());
    all.into_iter().filter(some).collect()
}

// ---- JSON with comments ----

/// JSON that may have comments and commas before a closing bracket.
pub fn jsonc(src: &str) -> Result<Value, String> {
    let src = src.trim_start_matches('\u{feff}');
    let (mut out, mut it, mut text) = (String::with_capacity(src.len()), src.chars().peekable(), false);
    while let Some(c) = it.next() {
        match c {
            '\\' if text => {
                out.push(c);
                out.extend(it.next());
            }
            '"' => {
                text = !text;
                out.push(c);
            }
            '/' if !text && it.peek() == Some(&'/') => while it.next_if(|c| *c != '\n').is_some() {},
            '/' if !text && it.peek() == Some(&'*') => {
                it.next();
                let mut last = ' ';
                for c in it.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                out.push(' ');
            }
            ']' | '}' if !text => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.truncate(end - 1);
                }
                out.push(c);
            }
            c => out.push(c),
        }
    }
    if out.trim().is_empty() {
        return Ok(json!({}));
    }
    // The message of the parser has a position but no content.
    serde_json::from_str(&out).map_err(|e| e.to_string())
}

// ---- values that may be secrets ----

enum Val {
    Plain(String),
    /// A secret reference.
    Ref(String),
    /// A secret reference for what follows `Bearer`.
    Bearer(String),
    Cannot(&'static str),
}

fn variable(n: &str) -> bool {
    !n.is_empty()
        && !n.starts_with(|c: char| c.is_ascii_digit())
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `${NAME}`, `$NAME` or `{env:NAME}`.
fn named(v: &str) -> Option<&str> {
    let inner = |a: &str, b: &str| v.strip_prefix(a).and_then(|v| v.strip_suffix(b));
    inner("${", "}").or_else(|| inner("{env:", "}")).or_else(|| v.strip_prefix('$')).filter(|n| variable(n))
}

/// A place in a file, as a secret reference.
fn pointer(file: &Path, keys: &[&str]) -> String {
    let p: String = keys.iter().map(|k| format!("/{}", k.replace('~', "~0").replace('/', "~1"))).collect();
    format!("file:{}#{p}", file.display())
}

/// What to write instead of the value `v` at `keys` in `file`.
fn value(file: &Path, keys: &[&str], v: &str) -> Val {
    if let Some(n) = named(v) {
        return Val::Ref(format!("env:{n}"));
    }
    if let Some(n) = v.strip_prefix("Bearer ").and_then(|v| named(v.trim())) {
        return Val::Bearer(format!("env:{n}"));
    }
    if let Some(p) = v.strip_prefix("{file:").and_then(|v| v.strip_suffix('}')) {
        let p = expand_home(p);
        let p = if p.is_absolute() { p } else { file.with_file_name(p) };
        return Val::Ref(format!("file:{}", p.display()));
    }
    if v.contains("${") || v.contains("{env:") || v.contains("{file:") {
        return Val::Cannot("mixed");
    }
    // A text that only looks like a reference must not become one.
    if secret::looks_secret(keys.last().unwrap_or(&""), v) || secret::validate(v).is_ok() {
        return Val::Ref(pointer(file, keys));
    }
    Val::Plain(v.into())
}

/// The key of a provider. Always a reference, whatever it looks like.
fn key(file: &Path, keys: &[&str], v: &str) -> Result<String, &'static str> {
    // Pi runs what follows in a shell. References run without one.
    if let Some(c) = v.strip_prefix('!') {
        let simple = |c: char| c.is_alphanumeric() || " -_./:=@,+".contains(c);
        return if c.chars().all(simple) { Ok(format!("command:{}", c.trim())) } else { Err("shell") };
    }
    match value(file, keys, v) {
        Val::Ref(r) => Ok(r),
        Val::Cannot(w) => Err(w),
        Val::Bearer(_) | Val::Plain(_) => Ok(pointer(file, keys)),
    }
}

// ---- helpers ----

/// Names that HEALIX accepts for servers and providers.
fn word(n: &str) -> String {
    let n: String = n.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    let mut n = n.chars().take(40).collect::<String>();
    while n.contains("__") {
        n = n.replace("__", "_");
    }
    n
}

fn strings(v: &Value) -> impl Iterator<Item = (&String, &str)> {
    v.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k, v.as_str()?)))
}

impl Found {
    fn new(id: &'static str, name: &'static str) -> Self {
        Self { id, name, ..Default::default() }
    }
    fn leave(&mut self, what: impl Into<String>, why: &'static str) {
        let l = Left { what: what.into(), why };
        if !self.left.contains(&l) {
            self.left.push(l);
        }
    }

    /// A file that exists, parsed. One that cannot be read is reported and
    /// does not stop the rest.
    fn file(&mut self, p: &Path, parse: impl Fn(&str) -> Result<Value, String>) -> Option<Value> {
        let src = match std::fs::read_to_string(p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            r => r.map_err(|e| e.to_string()),
        };
        match src.and_then(|s| parse(&s)) {
            Ok(v) if v.is_object() => {
                self.files.push(p.into());
                Some(v)
            }
            _ => {
                self.files.push(p.into());
                self.leave(p.display().to_string(), "broken");
                None
            }
        }
    }

    /// Take an MCP server over. `s` has the keys of [`McpServerConfig`];
    /// `at` says where its `env` and `headers` are in the file.
    fn server(&mut self, name: &str, mut s: Value, file: &Path, at: &[&str], env: &str) {
        let what = format!("mcp.{name}");
        let command: Vec<String> =
            s["command"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect();
        let url = s["url"].as_str().unwrap_or("").to_string();
        let flag = |a: &str| a.starts_with('-') && secret::looks_secret(a.split('=').next().unwrap_or(""), "");
        let shown = command.iter().zip(command.iter().skip(1).map(Some).chain([None])).any(|(a, next)| {
            crate::redact::redact(a) != *a || flag(a) && (a.contains('=') || next.is_some_and(|n| !n.starts_with('-')))
        });
        if shown || crate::redact::redact(&url) != url {
            return self.leave(what, "secret_inside");
        }
        if command.iter().chain([&url]).any(|a| a.contains("${") || a.contains("{env:") || a.contains("{file:")) {
            return self.leave(what, "variables");
        }
        for (kind, from) in [("env", env), ("headers", "headers")] {
            let mut out = Map::new();
            for (k, v) in strings(&s[kind].clone()) {
                let r = match value(file, &[at, &[from, k]].concat(), v) {
                    Val::Plain(v) | Val::Ref(v) => v,
                    Val::Bearer(r) if kind == "headers" && k.eq_ignore_ascii_case("authorization") => {
                        s["auth_token"] = json!(r);
                        continue;
                    }
                    Val::Bearer(_) => return self.leave(what, "mixed"),
                    Val::Cannot(w) => return self.leave(what, w),
                };
                out.insert(k.clone(), json!(r));
            }
            s[kind] = json!(out);
        }
        let o: Map<String, Value> = s
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, v)| !v.is_null() && v.as_object().is_none_or(|o| !o.is_empty()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        match serde_json::from_value::<McpServerConfig>(json!(o)) {
            Ok(c) if c.problems().is_empty() => {
                self.mcp.insert(word(name), json!(o));
            }
            _ => self.leave(what, "invalid"),
        }
    }

    /// Entries in the form that Claude Code and Pi share.
    fn servers(&mut self, all: &Value, file: &Path) {
        for (name, e) in all.as_object().into_iter().flatten() {
            if e["type"].as_str().is_some_and(|t| !matches!(t, "stdio" | "http" | "streamable-http")) {
                self.leave(format!("mcp.{name}"), "transport");
                continue;
            }
            if !e["oauth"].is_null() {
                self.leave(format!("mcp.{name}"), "login");
                continue;
            }
            let mut s = json!({"env": e["env"], "headers": e["headers"], "enabled": e["enabled"]});
            match e["command"].as_str() {
                Some(c) => {
                    let args = e["args"].as_array().cloned().unwrap_or_default();
                    s["command"] = std::iter::once(json!(c)).chain(args).collect();
                }
                None => s["url"] = e["url"].clone(),
            }
            self.server(name, s, file, &["mcpServers", name], "env");
        }
    }

    /// Take a provider over unless HEALIX would not accept it.
    fn provider(&mut self, name: &str, p: Value) {
        let valid = serde_json::from_value::<ProviderConfig>(p.clone())
            .is_ok_and(|c| c.address().starts_with("http://") || c.address().starts_with("https://"));
        if valid {
            self.providers.insert(word(name), p);
        } else {
            self.leave(format!("providers.{name}"), "invalid");
        }
    }

    /// Headers of a provider, which cannot refer to secrets.
    fn plain_headers(&mut self, name: &str, h: &Value, file: &Path) -> Value {
        let mut out = Map::new();
        for (k, v) in strings(h) {
            match value(file, &[k], v) {
                Val::Plain(v) => {
                    out.insert(k.clone(), json!(v));
                }
                _ => self.leave(format!("providers.{name}.headers.{k}"), "header"),
            }
        }
        json!(out)
    }

    fn rule(&mut self, effect: &str, rule: String) {
        if settings::split_rule(&rule).is_err() || crate::redact::redact(&rule) != rule {
            return self.leave(rule, "invalid");
        }
        // Everything, or every command, is more than a rule should allow.
        if effect == "allow" && matches!(settings::split_rule(&rule), Ok(("Bash" | "*", None))) {
            return self.leave(format!("allow {rule}"), "allows_all");
        }
        let to = if effect == "allow" { &mut self.loose } else { &mut self.shared };
        let p = to.entry("permissions").or_insert_with(|| json!({}));
        if !p[effect].is_array() {
            p[effect] = json!([]);
        }
        if let Some(a) = p[effect].as_array_mut()
            && !a.contains(&json!(rule))
        {
            a.push(json!(rule));
        }
    }

    /// Skills, commands and instructions next to the settings.
    fn texts(&mut self, dir: &Path, skills: &[&str], commands: &[&str], instructions: &[&str]) {
        for d in skills {
            let mut all: Vec<_> = std::fs::read_dir(dir.join(d)).into_iter().flatten().flatten().collect();
            all.sort_by_key(|e| e.file_name());
            for e in all {
                let n = e.file_name().to_string_lossy().into_owned();
                if !n.starts_with('.') && e.path().join("SKILL.md").is_file() {
                    self.skills.push((n, e.path()));
                }
            }
        }
        for d in commands {
            markdown(&dir.join(d), Path::new(""), &mut self.commands);
        }
        let mut all = instructions.iter().map(|f| dir.join(f));
        self.instructions = all.find(|f| std::fs::read_to_string(f).is_ok_and(|t| !t.trim().is_empty()));
        self.files.extend(self.instructions.clone());
    }
}

fn markdown(dir: &Path, below: &Path, out: &mut Vec<(PathBuf, PathBuf)>) {
    let mut all: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().take(500).collect();
    all.sort_by_key(|e| e.file_name());
    for e in all {
        let (p, n) = (e.path(), below.join(e.file_name()));
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if p.is_dir() && n.components().count() < 3 {
            markdown(&p, &n, out);
        } else if p.is_file() && p.extension().is_some_and(|e| e == "md") {
            out.push((n, p));
        }
    }
}

/// Services that need no address: name, kind, address, variable of the key.
const SERVICES: &[(&str, &str, &str, &str)] = &[
    ("anthropic", "anthropic", "", "ANTHROPIC_API_KEY"),
    ("openai", "openai", "", "OPENAI_API_KEY"),
    ("openrouter", "openai_compatible", "https://openrouter.ai/api/v1", "OPENROUTER_API_KEY"),
    ("deepseek", "openai_compatible", "https://api.deepseek.com/v1", "DEEPSEEK_API_KEY"),
    ("groq", "openai_compatible", "https://api.groq.com/openai/v1", "GROQ_API_KEY"),
    ("mistral", "openai_compatible", "https://api.mistral.ai/v1", "MISTRAL_API_KEY"),
    ("xai", "openai_compatible", "https://api.x.ai/v1", "XAI_API_KEY"),
];
fn service(name: &str) -> Option<&'static (&'static str, &'static str, &'static str, &'static str)> {
    SERVICES.iter().find(|s| s.0 == name)
}
fn known(name: &str) -> Option<Value> {
    let (_, kind, url, var) = service(name)?;
    let mut p = json!({"kind": kind, "api_key": format!("env:{var}")});
    if !url.is_empty() {
        p["base_url"] = json!(url);
    }
    Some(p)
}

/// Models and the smallest of their limits, which all of them keep.
fn models<'a>(p: &mut Value, all: impl Iterator<Item = (&'a str, Option<u64>, Option<u64>)>) {
    let (mut names, mut window, mut output) = (vec![], None::<u64>, None::<u64>);
    for (n, w, o) in all {
        names.push(n);
        window = window.into_iter().chain(w.filter(|n| *n > 0)).min();
        output = output.into_iter().chain(o.filter(|n| *n > 0)).min();
    }
    if !names.is_empty() {
        p["models"] = json!(names);
    }
    if let Some(n) = window {
        p["context_window"] = json!(n);
    }
    if let Some(n) = output {
        p["max_output_tokens"] = json!(n);
    }
}

fn add_model(p: &mut Value, m: &str) {
    if !p["models"].is_array() {
        p["models"] = json!([]);
    }
    if let Some(a) = p["models"].as_array_mut()
        && !a.iter().any(|x| x == m)
    {
        a.push(json!(m));
    }
}

// ---- Claude Code ----

/// The hooks of one event.
pub fn hooks_in(groups: &Value) -> impl Iterator<Item = settings::Hook> + '_ {
    let hooks = groups.as_array().into_iter().flatten().filter_map(|g| g["hooks"].as_array()).flatten();
    hooks.map(|h| serde_json::from_value(h.clone()).unwrap_or_default())
}

/// Whether hooks of an event send a credential that stands in the file.
fn literal_header(groups: &Value) -> bool {
    let hooks = groups.as_array().into_iter().flatten().filter_map(|g| g["hooks"].as_array()).flatten();
    let mut headers = hooks.flat_map(|h| strings(&h["headers"]));
    headers.any(|(k, v)| !v.contains('$') && secret::looks_secret(k, v))
}

fn claude(at: &Places) -> Found {
    let mut f = Found::new("claude", "Claude Code");
    let file = at.claude.join("settings.json");
    let doc = f.file(&file, jsonc).unwrap_or_default();
    let mut p = json!({"kind": "anthropic", "api_key": "env:ANTHROPIC_API_KEY"});
    let env = |n: &str| doc["env"][n].as_str().filter(|v| !v.is_empty());
    let mut model = env("ANTHROPIC_MODEL").map(String::from);
    for (k, v) in doc.as_object().into_iter().flatten() {
        match k.as_str() {
            "$schema" | settings::OWN => {}
            "model" => model = v.as_str().map(String::from).or(model),
            "env" => {
                for (n, v) in strings(v) {
                    match n.as_str() {
                        "ANTHROPIC_API_KEY" => p["api_key"] = json!(pointer(&file, &["env", n])),
                        "ANTHROPIC_BASE_URL" => p["base_url"] = json!(v),
                        "ANTHROPIC_MODEL" => {}
                        _ if credential_name(n) || secret::looks_secret(n, v) => f.leave(format!("env.{n}"), "secret"),
                        _ => {
                            let e = f.shared.entry("env").or_insert_with(|| json!({}));
                            e[n.as_str()] = json!(v);
                        }
                    }
                }
            }
            "permissions" => {
                for (k, v) in v.as_object().into_iter().flatten() {
                    match (k.as_str(), v.as_str()) {
                        ("allow" | "ask" | "deny", _) => {
                            for r in v.as_array().into_iter().flatten().filter_map(Value::as_str) {
                                f.rule(k, r.into());
                            }
                        }
                        ("defaultMode", Some(m @ ("default" | "plan" | "dontAsk" | "manual"))) => {
                            f.shared.entry("permissions").or_insert_with(|| json!({}))[k] = json!(m);
                        }
                        ("defaultMode", Some("acceptEdits")) | ("additionalDirectories", _) => {
                            f.loose.entry("permissions").or_insert_with(|| json!({}))[k] = v.clone();
                        }
                        ("defaultMode", _) => f.leave(format!("permissions.defaultMode {v}"), "allows_all"),
                        _ => f.leave(format!("permissions.{k}"), "unused"),
                    }
                }
            }
            "hooks" => {
                let mut kept = Map::new();
                for (e, v) in v.as_object().into_iter().flatten() {
                    let text = v.to_string();
                    if !settings::HOOK_EVENTS.contains(&e.as_str()) {
                        f.leave(format!("hooks.{e}"), "unused");
                    } else if hooks_in(v).any(|h| h.kind == "http" && h.problem().is_some()) {
                        f.leave(format!("hooks.{e}"), "address");
                    } else if crate::redact::redact(&text) != text || literal_header(v) {
                        f.leave(format!("hooks.{e}"), "secret_inside");
                    } else {
                        kept.insert(e.clone(), v.clone());
                    }
                }
                if !kept.is_empty() {
                    f.shared.insert(k.clone(), json!(kept));
                }
            }
            "statusLine" => {
                let text = v.to_string();
                if v["type"] != "command" || v["command"].as_str().is_none_or(|c| c.trim().is_empty()) {
                    f.leave(k, "unused");
                } else if crate::redact::redact(&text) != text {
                    f.leave(k, "secret_inside");
                } else {
                    f.shared.insert(k.clone(), v.clone());
                }
            }
            // It asks a program for the key, which takes the place of one.
            "apiKeyHelper" => {
                f.shared.insert(k.clone(), v.clone());
                if let Some(o) = p.as_object_mut() {
                    o.shift_remove("api_key");
                }
            }
            // There is none on Windows, so commands would only be refused.
            "sandbox" if cfg!(windows) && v["enabled"] == true => f.leave(k, "sandbox"),
            "sandbox" => {
                let (tight, loose, left) = crate::sandbox::import(v);
                for (to, part) in [(&mut f.shared, tight), (&mut f.loose, loose)] {
                    if part != json!({}) {
                        to.insert(k.clone(), part);
                    }
                }
                left.into_iter().for_each(|k| f.leave(k, "sandbox_part"));
            }
            "minimumVersion" | "autoUpdatesChannel" => {}
            k if settings::USED.contains(&k) => {
                f.shared.insert(k.into(), v.clone());
            }
            k => f.leave(k, "unused"),
        }
    }
    // Written by the program itself, with much that is not settings.
    let state = &at.claude_state;
    if let Some(v) = f.file(state, jsonc) {
        f.servers(&v["mcpServers"], state);
        let some = |p: &Value| p["mcpServers"].as_object().is_some_and(|o| !o.is_empty());
        for (dir, _) in v["projects"].as_object().into_iter().flatten().filter(|(_, p)| some(p)) {
            f.leave(format!("mcp ({dir})"), "one_directory");
        }
    }
    f.texts(&at.claude, &["skills"], &["commands"], &["CLAUDE.md"]);
    markdown(&at.claude.join("agents"), Path::new(""), &mut f.agents);
    // The file is not opened: a login of a subscription is for that program.
    if at.claude.join(".credentials.json").exists() {
        f.leave("Claude", "login");
    }
    if f.files.is_empty() {
        return f;
    }
    match model.map(|m| m.trim_end_matches("[1m]").to_string()) {
        // Short names such as "opus" mean nothing to the service itself.
        Some(m) if m.contains('-') && m != "opus-plan" => {
            add_model(&mut p, &m);
            f.model = Some(format!("claude/{m}"));
        }
        Some(m) => f.leave(format!("model {m}"), "short_name"),
        None => {}
    }
    f.provider("claude", p);
    f
}

// ---- OpenCode ----

fn opencode(at: &Places) -> Found {
    let mut f = Found::new("opencode", "OpenCode");
    for name in ["config.json", "opencode.json", "opencode.jsonc"] {
        let file = at.opencode.join(name);
        let Some(doc) = f.file(&file, jsonc) else { continue };
        for (map, inner) in [("provider", "options"), ("providers", "settings")] {
            for (n, p) in doc[map].as_object().into_iter().flatten() {
                opencode_provider(&mut f, &file, &[map, n, inner], n, p);
            }
        }
        if let Some(m) = doc["model"].as_str() {
            f.model = Some(m.into());
        }
        let (servers, path) = match &doc["mcp"]["servers"] {
            v @ Value::Object(o) if o.get("type").is_none() => (v, vec!["mcp", "servers"]),
            _ => (&doc["mcp"], vec!["mcp"]),
        };
        for (n, e) in servers.as_object().into_iter().flatten() {
            if !matches!(e["type"].as_str(), Some("local" | "remote")) {
                // Settings of version 2 for all servers.
                continue;
            }
            if e["oauth"].is_object() || !e["identity"].is_null() {
                f.leave(format!("mcp.{n}"), "login");
                continue;
            }
            let on = e["enabled"] != false && e["disabled"] != true;
            let mut s = json!({"env": e["environment"], "headers": e["headers"]});
            if !on {
                s["enabled"] = json!(false);
            }
            let k = if e["type"] == "local" { "command" } else { "url" };
            s[k] = e[k].clone();
            f.server(n, s, &file, &[path.as_slice(), &[n.as_str()]].concat(), "environment");
        }
        opencode_rules(&mut f, &doc);
    }
    let file = at.opencode_data.join("auth.json");
    if let Some(v) = f.file(&file, jsonc) {
        keys_in(&mut f, &file, &v, "api");
    }
    if !f.files.is_empty() {
        default_model(&mut f);
    }
    f.texts(&at.opencode, &["skills", "skill"], &["commands", "command"], &["AGENTS.md"]);
    // Their fields have the same names but other meanings.
    let mut others = vec![];
    ["agents", "agent"].iter().for_each(|d| markdown(&at.opencode.join(d), Path::new(""), &mut others));
    for (n, _) in others {
        f.leave(format!("agents/{}", n.display()), "other_format");
    }
    f
}

fn opencode_provider(f: &mut Found, file: &Path, at: &[&str], name: &str, p: &Value) {
    let o = &p[at[2]];
    let package = p["package"].as_str().or(p["npm"].as_str()).unwrap_or("");
    let mut out = known(name).unwrap_or_else(|| json!({}));
    let kind = match package.rsplit('/').next().unwrap_or("") {
        "openai-compatible" => "openai_compatible",
        "anthropic" => "anthropic",
        "openai" => "openai",
        "" if service(name).is_some() => out["kind"].as_str().unwrap_or(""),
        "" if o["baseURL"].is_string() || p["api"].is_string() => "openai_compatible",
        _ => return f.leave(format!("providers.{name}"), "api"),
    }
    .to_string();
    out["kind"] = json!(kind);
    if let Some(u) = o["baseURL"].as_str().or(p["api"].as_str()) {
        let u = u.trim_end_matches('/');
        if u.contains('{') || crate::redact::redact(u) != u {
            return f.leave(format!("providers.{name}"), "variables");
        }
        // There the address of Anthropic's API includes the version.
        out["base_url"] = json!(if kind == "anthropic" { u.trim_end_matches("/v1") } else { u });
    }
    if let Some(n) = p["env"][0].as_str().filter(|n| variable(n)) {
        out["api_key"] = json!(format!("env:{n}"));
    }
    if let Some(k) = o["apiKey"].as_str().filter(|k| !k.is_empty()) {
        match key(file, &[at, &["apiKey"]].concat(), k) {
            Ok(r) => out["api_key"] = json!(r),
            Err(w) => f.leave(format!("providers.{name}.apiKey"), w),
        }
    }
    let headers = if o["headers"].is_object() { &o["headers"] } else { &p["headers"] };
    let headers = f.plain_headers(name, headers, file);
    if headers.as_object().is_some_and(|h| !h.is_empty()) {
        out["headers"] = headers;
    }
    let all = p["models"].as_object().into_iter().flatten();
    models(&mut out, all.map(|(n, m)| (n.as_str(), m["limit"]["context"].as_u64(), m["limit"]["output"].as_u64())));
    f.provider(name, out);
}

/// Rules are in order there, the last match wins. Here what restricts wins,
/// so an exception from a prohibition cannot be taken over.
fn opencode_rules(f: &mut Found, doc: &Value) {
    let mut rules: Vec<(String, String, String)> = vec![];
    let mut add = |a: &str, r: &str, e: &Value| {
        if let Some(e) = e.as_str() {
            // What comes later for everything replaces what was before.
            if r == "*" {
                rules.retain(|(b, ..)| b != a);
            }
            rules.push((a.into(), r.into(), e.into()));
        }
    };
    for (t, on) in doc["tools"].as_object().into_iter().flatten().filter(|(_, v)| v.is_boolean()) {
        if on == false {
            add(t, "*", &json!("deny"));
        }
    }
    match &doc["permission"] {
        Value::Object(o) => {
            for (a, v) in o {
                match v {
                    Value::Object(m) => m.iter().for_each(|(r, e)| add(a, r, e)),
                    v => add(a, "*", v),
                }
            }
        }
        v => add("*", "*", v),
    }
    for r in doc["permissions"].as_array().into_iter().flatten() {
        add(r["action"].as_str().unwrap_or("?"), r["resource"].as_str().unwrap_or("*"), &r["effect"]);
    }
    for (i, (action, what, effect)) in rules.iter().enumerate() {
        let shown = format!("{effect} {action} {what}");
        let tool = match action.as_str() {
            "bash" | "shell" => "Bash",
            "edit" | "write" => "Edit",
            "read" => "Read",
            "glob" => "Glob",
            "grep" => "Grep",
            "webfetch" => "WebFetch",
            "websearch" => "WebSearch",
            "task" | "subagent" => "Agent",
            "skill" => "Skill",
            // Asking is what HEALIX does anyway.
            "*" if effect == "ask" => continue,
            "*" => {
                f.leave(shown, if effect == "allow" { "allows_all" } else { "exceptions" });
                continue;
            }
            _ => {
                f.leave(shown, "unused");
                continue;
            }
        };
        let later = rules[i + 1..].iter().any(|(a, _, e)| a == action && e != "deny" && e != effect);
        match (what.as_str(), effect.as_str()) {
            ("*", "ask") if matches!(tool, "Bash" | "Edit" | "WebFetch") => {}
            ("*", "deny" | "ask") if later => f.leave(shown, "exceptions"),
            ("*", _) => f.rule(effect, tool.into()),
            (w, "allow" | "ask" | "deny") => {
                let path = matches!(tool, "Edit" | "Read" | "Glob" | "Grep");
                // One slash is the directory of the settings, two are the root.
                let w = if path && w.starts_with('/') { format!("/{w}") } else { w.into() };
                f.rule(effect, format!("{tool}({w})"));
            }
            _ => f.leave(shown, "invalid"),
        }
    }
}

/// Keys that a login command stored, as `{SERVICE: {type, key}}`.
fn keys_in(f: &mut Found, file: &Path, v: &Value, kind: &str) {
    for (n, e) in v.as_object().into_iter().flatten() {
        if e["type"] != kind {
            f.leave(n, "login");
            continue;
        }
        let Some(k) = e["key"].as_str().filter(|k| !k.is_empty()) else { continue };
        let r = match key(file, &[n, "key"], k) {
            Ok(r) => r,
            Err(w) => {
                f.leave(format!("providers.{n}.key"), w);
                continue;
            }
        };
        let name = word(n);
        match f.providers.get_mut(&name) {
            Some(p) => p["api_key"] = json!(r),
            None => match known(n) {
                Some(mut p) => {
                    p["api_key"] = json!(r);
                    f.providers.insert(name, p);
                }
                None => f.leave(format!("providers.{n}"), "api"),
            },
        }
    }
}

/// Make sure that the provider of the default model is there.
fn default_model(f: &mut Found) {
    let Some(m) = f.model.take() else { return };
    let Some((p, name)) = m.split_once('/').filter(|(p, n)| !p.is_empty() && !n.is_empty()) else {
        return f.leave(format!("model {m}"), "short_name");
    };
    let id = word(p);
    if !f.providers.contains_key(&id) {
        match known(p) {
            Some(v) => {
                f.providers.insert(id.clone(), v);
            }
            None => return f.leave(format!("model {m}"), "api"),
        }
    }
    if let Some(v) = f.providers.get_mut(&id) {
        add_model(v, name);
    }
    f.model = Some(format!("{id}/{name}"));
}

// ---- Pi ----

fn pi(at: &Places) -> Found {
    let mut f = Found::new("pi", "Pi");
    if let Some(v) = f.file(&at.pi.join("settings.json"), jsonc)
        && let (Some(p), Some(m)) = (v["defaultProvider"].as_str(), v["defaultModel"].as_str())
    {
        f.model = Some(format!("{p}/{m}"));
    }
    let file = at.pi.join("models.json");
    if let Some(v) = f.file(&file, jsonc) {
        for (n, p) in v["providers"].as_object().into_iter().flatten() {
            let list = || p["models"].as_array().into_iter().flatten();
            let api = p["api"].as_str().or_else(|| list().find_map(|m| m["api"].as_str()));
            let mut out = known(n).unwrap_or_else(|| json!({}));
            match (api, service(n)) {
                (Some("openai-completions"), _) => out["kind"] = json!("openai_compatible"),
                (Some("openai-responses"), _) => out["kind"] = json!("openai"),
                (Some("anthropic-messages"), _) => out["kind"] = json!("anthropic"),
                (None, Some(_)) => {}
                _ => {
                    f.leave(format!("providers.{n}"), "api");
                    continue;
                }
            }
            if let Some(u) = p["baseUrl"].as_str() {
                out["base_url"] = json!(u.trim_end_matches('/'));
            }
            if let Some(k) = p["apiKey"].as_str().filter(|k| !k.is_empty()) {
                match key(&file, &["providers", n, "apiKey"], k) {
                    Ok(r) => out["api_key"] = json!(r),
                    Err(w) => f.leave(format!("providers.{n}.apiKey"), w),
                }
            }
            let headers = f.plain_headers(n, &p["headers"], &file);
            if headers.as_object().is_some_and(|h| !h.is_empty()) {
                out["headers"] = headers;
            }
            let same = |m: &&Value| m["api"].is_null() || m["api"].as_str() == api;
            for m in list().filter(|m| !same(m)) {
                f.leave(format!("{n}/{}", m["id"].as_str().unwrap_or("?")), "api");
            }
            let all = list()
                .filter(same)
                .filter_map(|m| Some((m["id"].as_str()?, m["contextWindow"].as_u64(), m["maxTokens"].as_u64())));
            models(&mut out, all);
            f.provider(n, out);
        }
    }
    let file = at.pi.join("auth.json");
    if let Some(v) = f.file(&file, jsonc) {
        keys_in(&mut f, &file, &v, "api_key");
    }
    let file = at.pi.join("mcp.json");
    if let Some(v) = f.file(&file, jsonc) {
        f.servers(&v["mcpServers"], &file);
    }
    default_model(&mut f);
    f.texts(&at.pi, &["skills"], &["prompts"], &["AGENTS.override.md", "AGENTS.md", "CLAUDE.md"]);
    f
}

// ---- Codex ----

fn codex(at: &Places) -> Found {
    let mut f = Found::new("codex", "Codex");
    let file = at.codex.join("config.toml");
    let parse = |s: &str| {
        let v: toml::Value = toml::from_str(s).map_err(|e| e.message().to_string())?;
        serde_json::to_value(v).map_err(|e| e.to_string())
    };
    let doc = f.file(&file, parse).unwrap_or_default();
    for (n, p) in doc["model_providers"].as_object().into_iter().flatten() {
        let kind = if p["wire_api"] == "chat" { "openai_compatible" } else { "openai" };
        let mut out = json!({"kind": kind});
        if let Some(u) = p["base_url"].as_str() {
            out["base_url"] = json!(u.trim_end_matches('/'));
        } else {
            f.leave(format!("providers.{n}"), "api");
            continue;
        }
        if let Some(k) = p["env_key"].as_str().filter(|k| variable(k)) {
            out["api_key"] = json!(format!("env:{k}"));
        }
        if !p["experimental_bearer_token"].is_null() || p["auth"].is_object() {
            f.leave(format!("providers.{n}"), "key_missing");
        }
        for (h, _) in strings(&p["env_http_headers"]) {
            f.leave(format!("providers.{n}.headers.{h}"), "header");
        }
        let headers = f.plain_headers(n, &p["http_headers"], &file);
        if headers.as_object().is_some_and(|h| !h.is_empty()) {
            out["headers"] = headers;
        }
        f.provider(n, out);
    }
    for (n, e) in doc["mcp_servers"].as_object().into_iter().flatten() {
        let mut s = json!({"enabled": e["enabled"]});
        // Its file is not JSON, so nothing can refer into it.
        let hidden = |v: &Value| strings(v).any(|(k, v)| secret::looks_secret(k, v) || secret::validate(v).is_ok());
        if hidden(&e["env"]) || hidden(&e["http_headers"]) || !e["http_headers_helper"].is_null() {
            f.leave(format!("mcp.{n}"), "secret_inside");
            continue;
        }
        s["env"] = e["env"].clone();
        s["headers"] = e["http_headers"].clone();
        if let Some(c) = e["command"].as_str() {
            let args = e["args"].as_array().cloned().unwrap_or_default();
            s["command"] = std::iter::once(json!(c)).chain(args).collect();
        } else {
            s["url"] = e["url"].clone();
        }
        if let Some(v) = e["bearer_token_env_var"].as_str().filter(|v| variable(v)) {
            s["auth_token"] = json!(format!("env:{v}"));
        }
        for (h, v) in strings(&e["env_http_headers"]).filter(|(_, v)| variable(v)) {
            if !s["headers"].is_object() {
                s["headers"] = json!({});
            }
            s["headers"][h.as_str()] = json!(format!("${{{v}}}"));
        }
        f.server(n, s, &file, &["mcp_servers", n], "env");
    }
    for k in ["approval_policy", "sandbox_mode"] {
        if !doc[k].is_null() {
            f.leave(k, "unused");
        }
    }
    let auth = at.codex.join("auth.json");
    if let Some(v) = f.file(&auth, jsonc) {
        let stored = v["OPENAI_API_KEY"].as_str().is_some_and(|k| !k.is_empty());
        if stored && let Some(mut p) = known("openai") {
            p["api_key"] = json!(pointer(&auth, &["OPENAI_API_KEY"]));
            f.providers.insert("openai".into(), p);
        }
        if !v["tokens"].is_null() {
            f.leave("ChatGPT", "login");
        }
    }
    // Resolve only user-selected model preferences. A profile's approval,
    // environment and sandbox settings never become HEALIX permissions.
    let profile = doc["profile"].as_str().and_then(|name| doc["profiles"].get(name));
    let pref = |key: &str| profile.and_then(|p| p.get(key)).unwrap_or(&doc[key]).as_str();
    if let Some(effort) = pref("model_reasoning_effort") {
        if matches!(effort, "low" | "medium" | "high" | "xhigh") {
            f.shared.insert("effortLevel".into(), json!(effort));
        } else {
            f.leave("model_reasoning_effort", "unused");
        }
    }
    if let Some(m) = pref("model") {
        f.model = Some(format!("{}/{m}", pref("model_provider").unwrap_or("openai")));
        default_model(&mut f);
    }
    f.texts(&at.codex, &["skills"], &["prompts"], &["AGENTS.override.md", "AGENTS.md"]);
    f
}

// ---- joining ----

/// Put what was found into a settings document. What is there stays. Returns
/// what is not taken over for that reason.
pub fn apply(doc: &mut Value, all: &[&Found], loose: bool) -> Vec<Left> {
    let mut left = vec![];
    if !doc[settings::OWN].is_object() {
        doc[settings::OWN] = json!({});
    }
    let before = doc[settings::OWN]["providers"].clone();
    let mut model = None;
    for f in all {
        // The same name may mean something else in another program.
        let mut renamed = Map::new();
        for (section, from) in [("providers", &f.providers), ("mcp", &f.mcp)] {
            if from.is_empty() {
                continue;
            }
            let to = &mut doc[settings::OWN][section];
            if !to.is_object() {
                *to = json!({});
            }
            for (n, v) in from {
                let same =
                    |a: &Value, b: &Value| ["kind", "base_url", "command", "url"].iter().all(|k| a.get(k) == b.get(k));
                let mut name = n.clone();
                if let Some(old) = to.get_mut(n) {
                    if same(old, v) {
                        for m in v["models"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                            if section == "providers" && before.get(n).is_none() {
                                add_model(old, m);
                            }
                        }
                        continue;
                    }
                    name = format!("{n}-{}", f.id);
                    if to.get(&name).is_some_and(|old| same(old, v)) {
                        renamed.insert(n.clone(), json!(name));
                        continue;
                    }
                    if to.get(&name).is_some() {
                        left.push(Left { what: format!("{section}.{n}"), why: "exists" });
                        continue;
                    }
                }
                if section == "providers" {
                    renamed.insert(n.clone(), json!(name));
                }
                to[name] = v.clone();
            }
        }
        if model.is_none()
            && let Some((p, m)) = f.model.as_deref().and_then(|m| m.split_once('/'))
        {
            model = Some(format!("{}/{m}", renamed.get(p).and_then(Value::as_str).unwrap_or(p)));
        }
        let parts = if loose { vec![&f.shared, &f.loose] } else { vec![&f.shared] };
        for part in parts {
            settings::import(doc, json!(part));
        }
    }
    if doc["model"].is_null()
        && doc[settings::OWN]["model"]["name"].is_null()
        && let Some(m) = model
    {
        doc["model"] = json!(m);
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::parse;

    struct Home(tempfile::TempDir);
    impl Home {
        fn new(files: &[(&str, &str)]) -> Self {
            let d = tempfile::tempdir().unwrap();
            for (n, t) in files {
                let p = d.path().join(n);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, t).unwrap();
            }
            Self(d)
        }
        fn find(&self, id: &str) -> Found {
            discover(&Places::under(self.0.path())).into_iter().find(|f| f.id == id).unwrap()
        }
    }
    fn left(f: &Found) -> Vec<(&str, &str)> {
        f.left.iter().map(|l| (l.what.as_str(), l.why)).collect()
    }
    /// The settings that result, valid and without a secret.
    fn result(all: &[&Found], loose: bool) -> Value {
        let mut doc = json!({});
        apply(&mut doc, all, loose);
        let text = doc.to_string();
        assert!(!text.contains("SECRETVALUE"), "{text}");
        assert_eq!(parse(&text, Path::new("/c/settings.json")).unwrap().validate(), Vec::<String>::new(), "{doc:#}");
        doc
    }

    #[cfg(not(windows))]
    #[test]
    fn the_sandbox_is_taken_over_as_far_as_it_exists() {
        let h = Home::new(&[(
            ".claude/settings.json",
            r#"{"sandbox": {"enabled": true, "excludedCommands": ["docker *"], "filesystem":
                {"allowWrite": ["~/build"], "denyRead": ["~/.pgpass"]}, "network": {"allowedDomains": ["a.example"]}}}"#,
        )]);
        let f = claude(&Places::under(h.0.path()));
        let left: Vec<&str> = f.left.iter().filter(|l| l.why == "sandbox_part").map(|l| l.what.as_str()).collect();
        assert_eq!(left, ["sandbox.excludedCommands", "sandbox.network.allowedDomains"]);
        for (loose, write) in [(false, 0), (true, 1)] {
            let mut doc = json!({});
            apply(&mut doc, &[&f], loose);
            let c = parse(&doc.to_string(), Path::new("/c/settings.json")).unwrap();
            assert_eq!((c.validate(), &c.shared.notes), (vec![], &vec![]));
            let s = &c.shared.sandbox;
            assert!(s.enabled && !s.optional && s.tighter.deny_read.len() == 1 && s.allow_write.len() == write);
        }
    }

    #[test]
    fn comments_and_last_commas_are_read() {
        let v = jsonc("\u{feff}{ // a\n \"a\": \"//no, ] /* \\\" \", /* b, */ \"b\": [1, 2, /* c */ ], \n}").unwrap();
        assert_eq!(v, json!({"a": "//no, ] /* \" ", "b": [1, 2]}));
        assert!(jsonc("{\"a\": }").is_err() && jsonc("/* open").is_ok());
    }

    #[test]
    fn claude_code() {
        let h = Home::new(&[
            (
                ".claude/settings.json",
                r#"{"model": "claude-x-1", "statusLine": {}, "apiKeyHelper": null,
                "env": {"ANTHROPIC_API_KEY": "SECRETVALUE1", "ANTHROPIC_BASE_URL": "https://proxy.example", "OTHER_TOKEN": "SECRETVALUE2", "A": "b"},
                "permissions": {"allow": ["Bash(npm run *)", "Bash", "Bash(*)"], "deny": ["Read(./.env)"], "ask": ["Bash(git push *)"], "defaultMode": "bypassPermissions"},
                "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "x.sh"}]}], "FileChanged": [],
                "Notification": [{"hooks": [{"type": "http", "url": "https://h.example/n", "headers": {"X-Key": "$K"}, "allowedEnvVars": ["K"]}]}],
                "StopFailure": [{"hooks": [{"type": "http", "url": "http://127.0.0.1:9\\@trusted.example/n"}]}],
                "SessionEnd": [{"hooks": [{"type": "http", "url": "https://h.example/n", "headers": {"X-Key": "SECRETVALUE5"}}]}]}}"#
                    .replace("\"apiKeyHelper\": null,", "")
                    .as_str(),
            ),
            (
                ".claude.json",
                r#"{"mcpServers": {
                "files": {"command": "npx", "args": ["-y", "srv"], "env": {"API_KEY": "SECRETVALUE3", "MODE": "x", "ODD": "command:rm -rf /"}},
                "web": {"type": "http", "url": "https://h.example/mcp", "headers": {"Authorization": "Bearer ${T}"}},
                "old": {"type": "sse", "url": "https://h.example/sse"},
                "arg": {"command": "p", "args": ["--api-key", "SECRETVALUE4"]}},
                "projects": {"/w": {"mcpServers": {"z": {"command": "z"}}}, "/v": {}}}"#,
            ),
            (".claude/.credentials.json", "not to be read"),
            (".claude/skills/one/SKILL.md", "---\nname: one\n---\nx"),
            (".claude/commands/git/tidy.md", "Tidy"),
            (".claude/agents/reviewer.md", "---\nname: reviewer\n---\nx"),
            (".claude/CLAUDE.md", "Be brief"),
        ]);
        let f = h.find("claude");
        assert_eq!(
            left(&f),
            [
                ("statusLine", "unused"),
                ("env.OTHER_TOKEN", "secret"),
                ("allow Bash", "allows_all"),
                ("allow Bash(*)", "allows_all"),
                ("permissions.defaultMode \"bypassPermissions\"", "allows_all"),
                ("hooks.FileChanged", "unused"),
                ("hooks.StopFailure", "address"),
                ("hooks.SessionEnd", "secret_inside"),
                ("mcp.old", "transport"),
                ("mcp.arg", "secret_inside"),
                ("mcp (/w)", "one_directory"),
                ("Claude", "login"),
            ]
        );
        assert_eq!((f.skills.len(), f.commands[0].0.as_path()), (1, Path::new("git/tidy.md")));
        assert!(f.instructions.is_some());
        assert_eq!(f.agents.iter().map(|a| a.0.as_path()).collect::<Vec<_>>(), [Path::new("reviewer.md")]);
        let d = result(&[&f], false);
        assert_eq!(d["model"], "claude/claude-x-1");
        assert_eq!(d["hooks"]["Notification"][0]["hooks"][0]["allowedEnvVars"], json!(["K"]));
        assert_eq!(d["permissions"], json!({"deny": ["Read(./.env)"], "ask": ["Bash(git push *)"]}));
        assert_eq!(result(&[&f], true)["permissions"]["allow"], json!(["Bash(npm run *)"]));
        let own = &d["healix"];
        assert_eq!(own["providers"]["claude"]["base_url"], "https://proxy.example");
        // References lead to the values, also where a text looks like one.
        let see = |v: &Value| secret::resolve(v.as_str().unwrap()).unwrap();
        assert_eq!(see(&own["providers"]["claude"]["api_key"]), "SECRETVALUE1");
        let env = &own["mcp"]["files"]["env"];
        assert_eq!((see(&env["API_KEY"]).as_str(), see(&env["ODD"]).as_str()), ("SECRETVALUE3", "command:rm -rf /"));
        assert_eq!((&env["MODE"], &own["mcp"]["web"]["auth_token"]), (&json!("x"), &json!("env:T")));
    }

    #[test]
    fn codex_active_profile_imports_only_model_preferences() {
        let h = Home::new(&[(
            ".codex/config.toml",
            r#"
model = "gpt-5"
model_reasoning_effort = "low"
profile = "work"
[profiles.work]
model = "gpt-5.2"
model_reasoning_effort = "high"
approval_policy = "never"
"#,
        )]);
        let f = h.find("codex");
        assert_eq!(f.model.as_deref(), Some("openai/gpt-5.2"));
        let doc = result(&[&f], false);
        assert_eq!(doc["effortLevel"], "high");
        assert!(!doc.to_string().contains("never"));
        let mut existing = json!({"effortLevel":"medium","model":"other/local"});
        apply(&mut existing, &[&f], false);
        assert_eq!(existing["effortLevel"], "medium");
        assert_eq!(existing["model"], "other/local");
    }

    #[test]
    fn opencode_of_both_versions() {
        let v1 = r#"{ // mine
            "model": "local/qwen/coder", "tools": {"websearch": false, "skill": false},
            "provider": {
              "local": {"npm": "@ai-sdk/openai-compatible", "options": {"baseURL": "http://localhost:1/v1/", "apiKey": "SECRETVALUE1", "headers": {"X-Team": "a", "X-Api-Key": "SECRETVALUE2"}},
                "models": {"qwen/coder": {"limit": {"context": 64000, "output": 4000}}, "b": {"limit": {"context": 32000, "output": 8000}}}},
              "anthropic": {"options": {"baseURL": "https://p.example/v1", "apiKey": "{env:AK}"}},
              "google": {"options": {}}},
            "mcp": {"a": {"type": "local", "command": ["x", "y"], "environment": {"T_TOKEN": "{file:~/t}"}, "enabled": false},
                    "b": {"type": "remote", "url": "https://h.example", "oauth": {}}},
            "permission": {"edit": "allow", "bash": {"*": "ask", "git push *": "deny", "ls *": "allow"},
              "read": {"/etc/*": "deny"}, "webfetch": "deny", "external_directory": "ask"},
        }"#;
        let h = Home::new(&[
            (".config/opencode/opencode.jsonc", v1),
            (".config/opencode/agent/plan.md", "---\ndescription: x\n---\nx"),
            (
                ".local/share/opencode/auth.json",
                r#"{"openai": {"type": "oauth", "access": "SECRETVALUE3"}, "groq": {"type": "api", "key": "SECRETVALUE4"}, "odd": {"type": "api", "key": "SECRETVALUE5"}}"#,
            ),
        ]);
        let f = h.find("opencode");
        for l in [
            ("providers.google", "api"),
            ("agents/plan.md", "other_format"),
            ("providers.local.headers.X-Api-Key", "header"),
            ("mcp.b", "login"),
            ("openai", "login"),
            ("providers.odd", "api"),
        ] {
            assert!(left(&f).contains(&l), "{l:?} in {:?}", left(&f));
        }
        let d = result(&[&f], true);
        let p = &d["healix"]["providers"];
        assert_eq!(d["model"], "local/qwen/coder");
        assert_eq!((&p["local"]["context_window"], &p["local"]["max_output_tokens"]), (&json!(32000), &json!(4000)));
        assert_eq!(p["local"]["headers"], json!({"X-Team": "a"}));
        assert_eq!(
            (&p["anthropic"]["base_url"], &p["anthropic"]["api_key"]),
            (&json!("https://p.example"), &json!("env:AK"))
        );
        assert_eq!(secret::resolve(p["groq"]["api_key"].as_str().unwrap()).unwrap(), "SECRETVALUE4");
        assert_eq!(d["healix"]["mcp"]["a"]["enabled"], false);
        assert_eq!(
            d["permissions"],
            json!({"deny": ["WebSearch", "Skill", "Bash(git push *)", "Read(//etc/*)", "WebFetch"], "allow": ["Edit", "Bash(ls *)"]})
        );

        let v2 = r#"{"model": "acme/m", "providers": {"acme": {"env": ["ACME_KEY"], "package": "aisdk:@ai-sdk/openai-compatible", "settings": {"baseURL": "https://a.example/v1"}, "models": {"m": {}}}},
            "mcp": {"timeout": {}, "servers": {"c": {"type": "remote", "url": "https://h.example", "headers": {"X-Key": "SECRETVALUE6"}, "disabled": true}}},
            "permissions": [{"action": "shell", "resource": "*", "effect": "deny"}, {"action": "shell", "resource": "ls *", "effect": "allow"},
              {"action": "*", "resource": "*", "effect": "allow"}]}"#;
        let f = Home::new(&[(".config/opencode/opencode.json", v2)]);
        let f2 = f.find("opencode");
        assert_eq!(left(&f2), [("deny shell *", "exceptions"), ("allow * *", "allows_all")]);
        let d = result(&[&f2], false);
        assert_eq!(d["healix"]["providers"]["acme"]["api_key"], "env:ACME_KEY");
        assert_eq!(
            secret::resolve(d["healix"]["mcp"]["c"]["headers"]["X-Key"].as_str().unwrap()).unwrap(),
            "SECRETVALUE6"
        );
        assert!(d["permissions"]["allow"].is_null());
    }

    #[test]
    fn pi_and_codex() {
        let h = Home::new(&[
            (".pi/agent/settings.json", r#"{"defaultProvider": "ollama", "defaultModel": "q:7b"}"#),
            (
                ".pi/agent/models.json",
                r#"{"providers": {
                "ollama": {"baseUrl": "http://localhost:11434/v1", "api": "openai-completions", "apiKey": "ollama", "models": [{"id": "q:7b", "contextWindow": 9000}]},
                "vault": {"baseUrl": "https://v.example", "api": "anthropic-messages", "apiKey": "!cat /run/key"},
                "sh": {"baseUrl": "https://v.example", "api": "openai-responses", "apiKey": "!pass x | head -1"},
                "g": {"api": "google-generative-ai", "apiKey": "$G"}}}"#,
            ),
            (".pi/agent/auth.json", r#"{"anthropic": {"type": "api_key", "key": "SECRETVALUE1"}}"#),
            (".pi/agent/prompts/fix.md", "Fix"),
            (
                ".codex/config.toml",
                "model = 'gpt-x'\nmodel_provider = 'corp'\napproval_policy = 'never'\n[model_providers.corp]\nbase_url = 'https://c.example/v1'\nenv_key = 'CORP'\n\
                 [mcp_servers.d]\nurl = 'https://d.example'\nbearer_token_env_var = 'DT'\nenv_http_headers = { X-A = 'AH' }\n[mcp_servers.e]\ncommand = 'e'\nenv = { E_TOKEN = 'SECRETVALUE2' }\n",
            ),
            (".codex/auth.json", r#"{"OPENAI_API_KEY": null, "tokens": {"access_token": "SECRETVALUE3"}}"#),
        ]);
        let (p, c) = (h.find("pi"), h.find("codex"));
        assert_eq!(left(&p), [("providers.sh.apiKey", "shell"), ("providers.g", "api")]);
        assert_eq!(left(&c), [("mcp.e", "secret_inside"), ("approval_policy", "unused"), ("ChatGPT", "login")]);
        let d = result(&[&p, &c], true);
        let o = &d["healix"];
        assert_eq!(d["model"], "ollama/q:7b");
        assert_eq!(o["providers"]["vault"]["api_key"], "command:cat /run/key");
        assert_eq!(
            o["providers"]["corp"],
            json!({"kind": "openai", "base_url": "https://c.example/v1", "api_key": "env:CORP", "models": ["gpt-x"]})
        );
        assert_eq!(
            (&o["mcp"]["d"]["auth_token"], &o["mcp"]["d"]["headers"]["X-A"]),
            (&json!("env:DT"), &json!("env:AH"))
        );
    }

    #[test]
    fn what_is_there_stays_and_broken_files_do_not_stop_the_rest() {
        let h = Home::new(&[
            (".claude/settings.json", "{ \"model\": SECRETVALUE"),
            (".claude.json", r#"{"mcpServers": {"s": {"command": "claude-s"}}}"#),
            (".pi/agent/mcp.json", r#"{"mcpServers": {"s": {"command": "pi-s"}, "t": {"command": "t"}}}"#),
        ]);
        let (c, p) = (h.find("claude"), h.find("pi"));
        assert!(c.left[0].why == "broken" && !c.left[0].what.contains("SECRETVALUE"));
        let mut doc = json!({"model": "own/m", "healix": {"mcp": {"t": {"command": ["mine"]}},
            "providers": {"own": {"base_url": "http://x/v1"}}}});
        apply(&mut doc, &[&c, &p], false);
        let m = &doc["healix"]["mcp"];
        assert_eq!(doc["model"], "own/m");
        assert_eq!((&m["s"]["command"], &m["s-pi"]["command"]), (&json!(["claude-s"]), &json!(["pi-s"])));
        assert_eq!((&m["t"]["command"], &m["t-pi"]["command"]), (&json!(["mine"]), &json!(["t"])));
        // A second time changes nothing.
        let once = doc.clone();
        apply(&mut doc, &[&c, &p], false);
        assert_eq!(doc, once);
    }

    #[test]
    fn what_was_not_found_leaves_nothing_behind() {
        let f = Found {
            shared: Map::from_iter([("statusLine".into(), json!({"type": "command", "command": "y"}))]),
            ..Default::default()
        };
        let mut doc = json!({});
        apply(&mut doc, &[&f], false);
        assert_eq!(doc[settings::OWN]["mcp"], Value::Null);
        assert!(!doc[settings::OWN].as_object().unwrap().contains_key("mcp"), "{doc}");
        settings::parse(&doc.to_string(), std::path::Path::new("x")).unwrap();
    }
}
