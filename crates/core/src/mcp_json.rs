//! `.mcp.json`: the MCP servers that a project proposes.
//!
//! The file belongs to the project, and whoever can change the project can
//! change it. What it says is a proposal: a person looks at an entry before it
//! is used, and their answer counts for exactly that entry.
use crate::config::McpServerConfig;
use crate::i18n::{Problem, Said};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE: &str = ".mcp.json";

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    /// As in the file, with its variables not filled in.
    pub raw: Value,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Raw {
    r#type: Option<String>,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    url: String,
    headers: BTreeMap<String, String>,
}

fn document(src: &str) -> Result<Value, String> {
    let src = src.trim_start_matches('\u{feff}');
    let v: Value =
        if src.trim().is_empty() { json!({}) } else { serde_json::from_str(src).map_err(|e| e.to_string())? };
    if !v.is_object() || !(v["mcpServers"].is_object() || v["mcpServers"].is_null()) {
        return Err("mcpServers must be an object".into());
    }
    Ok(v)
}

pub fn parse(src: &str) -> Result<Vec<Entry>, String> {
    let v = document(src)?;
    Ok(v["mcpServers"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(n, raw)| Entry { name: n.clone(), raw: raw.clone() })
        .collect())
}

/// The servers of a project; none if it has no such file.
pub fn load(workspace: &Path) -> Result<Vec<Entry>, String> {
    match std::fs::read_to_string(workspace.join(FILE)) {
        Ok(s) => parse(&s).map_err(|e| format!("{FILE}: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(format!("{FILE}: {e}")),
    }
}

/// The same value for the same content, whatever the order of its keys.
pub fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(o) => {
            let m: BTreeMap<_, _> = o.iter().map(|(k, v)| (k.clone(), sorted(v))).collect();
            Value::Object(m.into_iter().collect::<Map<_, _>>())
        }
        Value::Array(a) => a.iter().map(sorted).collect(),
        v => v.clone(),
    }
}

/// Fill in `${NAME}` and `${NAME:-default}`.
fn expand(s: &str, var: &dyn Fn(&str) -> Option<String>) -> Result<String, Problem> {
    let (mut out, mut rest) = (String::new(), s);
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let Some(end) = rest[i..].find('}') else {
            // Only the name: around it may stand a secret written out.
            let name = rest[i + 2..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').take(40);
            let text = format!("${{{}", name.collect::<String>());
            return Err(Said::new("e.mcp_open_brace").with("text", text).into());
        };
        let inner = &rest[i + 2..i + end];
        let (name, default) = inner.split_once(":-").map_or((inner, None), |(n, d)| (n, Some(d)));
        match var(name).filter(|v| !v.is_empty()).or(default.map(String::from)) {
            Some(v) => out.push_str(&v),
            None => return Err(Said::new("e.mcp_variable_unset").with("name", name).into()),
        }
        rest = &rest[i + end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

impl Entry {
    /// The same for the same content, whatever the order of its keys.
    pub fn fingerprint(&self) -> String {
        crate::sha256_hex(json!([self.name, sorted(&self.raw)]).to_string())
    }

    /// What it would start or contact, for people.
    pub fn target(&self) -> String {
        let args = self.raw["args"].as_array().into_iter().flatten().filter_map(Value::as_str);
        match self.raw["command"].as_str() {
            Some(c) => std::iter::once(c).chain(args).collect::<Vec<_>>().join(" "),
            None => self.raw["url"].as_str().unwrap_or("").into(),
        }
    }

    pub fn config(&self, var: &dyn Fn(&str) -> Option<String>) -> Result<McpServerConfig, Problem> {
        let r: Raw = serde_json::from_value(self.raw.clone()).map_err(|e| e.to_string())?;
        if let Some(t) = r.r#type.as_deref().filter(|t| !matches!(*t, "stdio" | "http" | "streamable-http")) {
            return Err(Said::new("e.mcp_transport").with("transport", format!("{t:?}")).into());
        }
        let all = |m: &BTreeMap<String, String>| -> Result<BTreeMap<String, String>, Problem> {
            m.iter().map(|(k, v)| Ok((k.clone(), expand(v, var)?))).collect()
        };
        let command = if r.command.is_empty() { vec![] } else { [vec![r.command], r.args].concat() };
        let c = McpServerConfig {
            command: command.iter().map(|a| expand(a, var)).collect::<Result<_, _>>()?,
            url: expand(&r.url, var)?,
            env: all(&r.env)?,
            headers: all(&r.headers)?,
            ..Default::default()
        };
        match c.problems().first() {
            Some(p) => Err(p.clone().into()),
            None => Ok(c),
        }
    }
}

/// Add, replace or, without a value, remove one server.
pub fn change(src: &str, name: &str, server: Option<Value>) -> Result<String, String> {
    let mut v = document(src)?;
    let all = v.as_object_mut().ok_or("not an object")?.entry("mcpServers").or_insert_with(|| json!({}));
    if all.is_null() {
        *all = json!({});
    }
    let all = all.as_object_mut().ok_or("mcpServers must be an object")?;
    match server {
        Some(s) => {
            all.insert(name.into(), s);
        }
        None => {
            all.shift_remove(name).ok_or(format!("there is no server {name:?} in {FILE}"))?;
        }
    }
    Ok(serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_read_and_variables_filled_in() {
        let src = r#"{"mcpServers":{"a":{"command":"npx","args":["-y","${PKG:-x}"],"env":{"T":"${TOKEN}"}},
            "b":{"type":"http","url":"https://h/${V}","headers":{"X":"${TOKEN}"}},"c":{"type":"sse","url":"https://h"},"d":{}}}"#;
        let var = |n: &str| (n != "PKG" && n != "V").then(|| format!("<{n}>"));
        let v = parse(src).unwrap();
        let a = v[0].config(&var).unwrap();
        assert_eq!((a.command, a.env["T"].as_str()), (vec!["npx".into(), "-y".into(), "x".to_string()], "<TOKEN>"));
        assert_eq!(v[0].target(), "npx -y ${PKG:-x}", "a person sees what the file says");
        assert!(v[1].config(&var).unwrap_err().contains("V is not set"));
        assert!(v[2].config(&var).is_err() && v[3].config(&var).is_err());
        assert!(parse("[]").is_err() && parse("").unwrap().is_empty());
    }

    #[test]
    fn a_missing_brace_shows_only_the_name() {
        let v = parse(r#"{"mcpServers":{"a":{"url":"https://x","headers":{"A":"hunter2-${KEY:-hunter3"}}}}"#).unwrap();
        let e = v[0].config(&|_| None).err().unwrap().text;
        assert!(e.contains("${KEY:") && !e.contains("hunter"), "{e}");
    }

    #[test]
    fn an_answer_counts_for_one_content() {
        let f = |s: &str| parse(s).unwrap()[0].fingerprint();
        let a = f(r#"{"mcpServers":{"a":{"command":"x","args":["1"]}}}"#);
        assert_eq!(a, f(r#"{"mcpServers":{"a":{"args":["1"],"command":"x"}}}"#));
        assert_ne!(a, f(r#"{"mcpServers":{"a":{"args":["2"],"command":"x"}}}"#));
        assert_ne!(a, f(r#"{"mcpServers":{"b":{"args":["1"],"command":"x"}}}"#));
    }

    #[test]
    fn changes_keep_the_rest() {
        let s = change(r#"{"other":1,"mcpServers":{"a":{"command":"x"}}}"#, "b", Some(json!({"url": "u"}))).unwrap();
        let s = change(&s, "a", None).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&s).unwrap(), json!({"other": 1, "mcpServers": {"b": {"url": "u"}}}));
        assert!(change(&s, "a", None).is_err());
    }
}
