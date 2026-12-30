//! Tool definition and registry.
use crate::policy::{Assessment, Risk};
use crate::runtime::Runtime;
use crate::session::Session;
use crate::ui::Ui;
use anyhow::Result;
use futures::future::BoxFuture;
use healix_core::config::Profile;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Everything a tool may use while running. Cheap to clone.
#[derive(Clone)]
pub struct ToolCtx {
    pub rt: Arc<Runtime>,
    pub session: Arc<Session>,
    pub ui: Arc<dyn Ui>,
    pub cancel: CancellationToken,
    pub call_id: String,
}

impl ToolCtx {
    /// Resolve a path argument against the session's workspace.
    pub fn path(&self, p: &str) -> PathBuf {
        resolve(&self.session.workspace, p)
    }
    pub fn profile(&self) -> Profile {
        self.session.permission()
    }
    pub fn actor(&self) -> String {
        format!("agent:{}", self.session.id)
    }
}

pub fn resolve(workspace: &Path, p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/").or(p.strip_prefix("~\\"))
        && let Some(h) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        return PathBuf::from(h).join(rest);
    }
    workspace.join(p)
}

#[derive(Debug, Clone, Default)]
pub struct ToolOutput {
    /// Text for the model.
    pub text: String,
    pub is_error: bool,
    /// Byte offset of the stderr section in a sanitized program result.
    pub stderr_at: Option<usize>,
    /// Content came from outside: files, processes, networks, other systems.
    pub untrusted: bool,
    /// The result in a few words, for people. May be empty.
    pub brief: String,
    /// What changed in a file, for people.
    pub diff: String,
    /// The text is a part of a file.
    pub page: Option<crate::tools::body::Page>,
}

impl ToolOutput {
    /// Keep both ends of each pipe, even if the other pipe alone fills the budget.
    pub fn program_preview(&self, max: usize) -> (String, Option<usize>) {
        use healix_core::text::truncate_middle;
        let Some((stdout, stderr)) = self.stderr_at.and_then(|at| self.text.split_at_checked(at)) else {
            return (truncate_middle(&self.text, max).0, None);
        };
        let first = stdout.len().min((max / 2).max(max.saturating_sub(stderr.len())));
        let mut preview = truncate_middle(stdout, first).0;
        let at = preview.len();
        preview.push_str(&truncate_middle(stderr, max - first).0);
        (preview, Some(at))
    }

    pub fn brief(mut self, s: impl Into<String>) -> Self {
        self.brief = s.into();
        self
    }
    /// Show people a change instead of the text for the model.
    pub fn change(mut self, old: &str, new: &str) -> Self {
        self.diff = crate::tools::files::unified_diff(old, new, "before", "after");
        self.brief = crate::tools::files::changed_lines(&self.diff);
        self
    }
    pub fn text(s: impl Into<String>) -> Self {
        Self { text: s.into(), ..Default::default() }
    }
    pub fn external(s: impl Into<String>) -> Self {
        Self { text: s.into(), untrusted: true, ..Default::default() }
    }
    pub fn json(v: &impl serde::Serialize) -> Self {
        Self::text(serde_json::to_string_pretty(v).unwrap_or_default())
    }
    pub fn error(mut self, yes: bool) -> Self {
        self.is_error = yes;
        self
    }
}

type AssessFn = Box<dyn Fn(&Value, &ToolCtx) -> Assessment + Send + Sync>;
type RunFn = Box<dyn Fn(Value, ToolCtx) -> BoxFuture<'static, Result<ToolOutput>> + Send + Sync>;

pub struct Tool {
    pub name: String,
    pub description: String,
    pub category: &'static str,
    pub schema: Value,
    /// What the result looks like.
    pub output: &'static str,
    /// Lowest risk this tool can have; `assess` may raise it.
    pub base_risk: Risk,
    /// Sent with every request instead of on demand.
    pub core: bool,
    /// Calls in one answer run one after another, although they change nothing
    /// outside.
    pub in_order: bool,
    pub timeout: Duration,
    /// Exists only for sessions in this directory.
    pub workspace: Option<PathBuf>,
    assess: Option<AssessFn>,
    run: RunFn,
}

impl Tool {
    /// `props` lists the parameters; names ending in `?` are optional.
    pub fn new(category: &'static str, name: impl Into<String>, description: impl Into<String>, props: Value) -> Self {
        let mut properties = serde_json::Map::new();
        let mut required = vec![];
        for (k, v) in props.as_object().cloned().unwrap_or_default() {
            match k.strip_suffix('?') {
                Some(k) => properties.insert(k.into(), v),
                None => {
                    required.push(k.clone());
                    properties.insert(k, v)
                }
            };
        }
        Self {
            name: name.into(),
            description: description.into(),
            category,
            schema: json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false}),
            output: "text",
            base_risk: Risk::R0,
            core: false,
            in_order: false,
            timeout: Duration::from_secs(120),
            workspace: None,
            assess: None,
            run: Box::new(|_, _| Box::pin(async { anyhow::bail!("not implemented") })),
        }
    }
    /// Use a complete JSON Schema from elsewhere, e.g. an MCP server.
    pub fn with_schema(mut self, schema: Value) -> Self {
        self.schema = schema;
        self
    }
    pub fn output(mut self, contract: &'static str) -> Self {
        self.output = contract;
        self
    }
    pub fn risk(mut self, r: Risk) -> Self {
        self.base_risk = r;
        self
    }
    pub fn only_in(mut self, workspace: Option<PathBuf>) -> Self {
        self.workspace = workspace;
        self
    }
    pub fn core(mut self) -> Self {
        self.core = true;
        self
    }
    pub fn in_order(mut self) -> Self {
        self.in_order = true;
        self
    }
    pub fn timeout(mut self, secs: u64) -> Self {
        self.timeout = Duration::from_secs(secs);
        self
    }
    pub fn assess(mut self, f: impl Fn(&Value, &ToolCtx) -> Assessment + Send + Sync + 'static) -> Self {
        self.assess = Some(Box::new(f));
        self
    }
    pub fn run<F>(mut self, f: impl Fn(Value, ToolCtx) -> F + Send + Sync + 'static) -> Self
    where
        F: Future<Output = Result<ToolOutput>> + Send + 'static,
    {
        self.run = Box::new(move |a, c| Box::pin(f(a, c)));
        self
    }

    pub fn assessment(&self, args: &Value, ctx: &ToolCtx) -> Assessment {
        match &self.assess {
            Some(f) => {
                let mut a = f(args, ctx);
                a.risk = a.risk.max(self.base_risk);
                if !a.commands.is_empty() || a.script.is_some() {
                    a.cwd = opt(args, "cwd").map(|d| ctx.path(d));
                }
                a
            }
            None => Assessment::new(self.base_risk, summarize(&self.name, args)),
        }
    }

    pub fn call(&self, args: Value, ctx: ToolCtx) -> BoxFuture<'static, Result<ToolOutput>> {
        (self.run)(args, ctx)
    }

    pub fn validate(&self, args: &Value) -> Result<(), String> {
        let v = jsonschema::validator_for(&self.schema).map_err(|e| format!("tool schema is invalid: {e}"))?;
        let errors: Vec<String> =
            v.iter_errors(args).take(5).map(|e| format!("{e} (at {:?})", e.instance_path().to_string())).collect();
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }

    pub fn spec(&self) -> healix_providers::ToolSpec {
        healix_providers::ToolSpec {
            name: self.name.clone(),
            description: self.description.clone(),
            schema: self.schema.clone(),
        }
    }

    /// Full contract for `/tools` and documentation.
    pub fn describe(&self) -> Value {
        json!({"name": self.name, "category": self.category, "description": self.description, "risk": self.base_risk,
            "output": self.output, "timeout_secs": self.timeout.as_secs(), "loaded": if self.core { "always" } else { "on demand" },
            "input_schema": self.schema})
    }
}

/// `name key=value ...`, for display.
pub fn summarize(name: &str, args: &Value) -> String {
    let mut s = name.to_string();
    for (k, v) in args.as_object().into_iter().flatten() {
        let v = v.as_str().map_or_else(|| v.to_string(), String::from);
        s.push_str(&format!(" {k}={}", healix_core::text::fit(&v, 60)));
    }
    healix_core::text::fit(&s, 160)
}

type Key = (String, Option<PathBuf>);

#[derive(Default)]
pub struct Registry {
    tools: RwLock<BTreeMap<Key, Arc<Tool>>>,
}

impl Registry {
    pub fn add(&self, t: Tool) {
        let k = (t.name.clone(), t.workspace.clone());
        self.tools.write().unwrap_or_else(|e| e.into_inner()).insert(k, Arc::new(t));
    }
    pub fn remove_prefix(&self, prefix: &str, workspace: Option<&Path>) {
        let mut all = self.tools.write().unwrap_or_else(|e| e.into_inner());
        all.retain(|k, _| !(k.0.starts_with(prefix) && k.1.as_deref() == workspace));
    }
    /// A tool as a session in this directory sees it. General ones come first.
    pub fn get(&self, name: &str, workspace: &Path) -> Option<Arc<Tool>> {
        let all = self.tools.read().unwrap_or_else(|e| e.into_inner());
        all.get(&(name.into(), None)).or_else(|| all.get(&(name.into(), Some(workspace.into())))).cloned()
    }
    /// Every tool of every directory.
    pub fn every(&self) -> Vec<Arc<Tool>> {
        self.tools.read().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
    }
    /// What a session in this directory has.
    pub fn all(&self, workspace: &Path) -> Vec<Arc<Tool>> {
        let mut v = self.every();
        v.retain(|t| t.workspace.as_deref().is_none_or(|w| w == workspace));
        // The general one of two with the same name stands first.
        v.dedup_by(|b, a| a.name == b.name);
        v
    }

    /// Tools matching free text, best first.
    pub fn search(&self, query: &str, limit: usize, workspace: &Path) -> Vec<Arc<Tool>> {
        let words: Vec<String> = query
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 1)
            .map(String::from)
            .collect();
        let mut hits: Vec<(usize, Arc<Tool>)> = self
            .all(workspace)
            .into_iter()
            .map(|t| {
                let (name, desc) = (t.name.to_lowercase(), format!("{} {}", t.category, t.description).to_lowercase());
                let score = words
                    .iter()
                    .map(|w| {
                        if name == *w {
                            10
                        } else if name.contains(w) {
                            4
                        } else {
                            usize::from(desc.contains(w))
                        }
                    })
                    .sum::<usize>()
                    + if name == query.trim().to_lowercase() { 100 } else { 0 };
                (score, t)
            })
            .filter(|(s, _)| *s > 0)
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        hits.into_iter().take(limit).map(|(_, t)| t).collect()
    }
}

// Argument access; the schema has already been checked.
pub fn s<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or("")
}
pub fn opt<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str().filter(|s| !s.is_empty())
}
pub fn strings(args: &Value, key: &str) -> Vec<String> {
    args[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
}
