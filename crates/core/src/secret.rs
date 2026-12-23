//! Where secrets come from. `api_key` of a provider may be the key itself;
//! everything else that is secret is a reference:
//!
//! * `env:NAME` reads an environment variable.
//! * `file:/path` reads a file and trims trailing whitespace.
//! * `file:/path#/a/b` reads the text at `a`, `b` in a JSON file, such as the
//!   one where another program keeps its keys.
//! * `command:prog arg ...` runs a program without a shell and uses its
//!   standard output. This is the bridge to OS credential stores, e.g.
//!   `command:secret-tool lookup service healix`.
use std::process::{Command, Stdio};

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("secret reference must start with env:, file: or command: (raw secrets are not accepted)")]
    BadReference,
    #[error("write the key itself, or where it is: env:NAME, file:/path or command:program args")]
    BadKey,
    #[error("environment variable {0} is not set")]
    MissingEnv(String),
    #[error("cannot read secret file {0}: {1}")]
    File(String, std::io::Error),
    #[error("there is no secret at {0}")]
    NotInFile(String),
    #[error("secret command {0} failed")]
    Command(String),
}

/// Check the form of a reference without resolving it.
pub fn validate(reference: &str) -> Result<(), SecretError> {
    match reference.split_once(':') {
        Some(("env" | "file" | "command", rest)) if !rest.trim().is_empty() => Ok(()),
        _ => Err(SecretError::BadReference),
    }
}

fn read(what: &str) -> Result<String, SecretError> {
    let open = |p: &str| std::fs::read_to_string(p).map_err(|e| SecretError::File(p.into(), e));
    // A file may have such a name itself.
    let Some(i) = what.rfind("#/").filter(|_| !std::path::Path::new(what).exists()) else { return open(what) };
    let none = || SecretError::NotInFile(what.into());
    let v = crate::foreign::jsonc(&open(&what[..i])?).map_err(|_| none())?;
    v.pointer(&what[i + 1..]).and_then(|v| v.as_str()).map(String::from).ok_or_else(none)
}

/// Whether a value with this name should not be written to a file.
pub fn looks_secret(name: &str, value: &str) -> bool {
    let n = name.to_lowercase();
    ["token", "secret", "password", "key", "authorization", "cookie", "credential"].iter().any(|w| n.contains(w))
        || crate::redact::redact(value) != value
}

/// Resolve a reference and register the value for redaction.
pub fn resolve(reference: &str) -> Result<String, SecretError> {
    validate(reference)?;
    let (kind, rest) = reference.split_once(':').ok_or(SecretError::BadReference)?;
    let rest = rest.trim();
    let value = match kind {
        "env" => std::env::var(rest).map_err(|_| SecretError::MissingEnv(rest.into()))?,
        "file" => read(rest)?,
        _ => {
            let mut parts = rest.split_whitespace();
            let prog = parts.next().ok_or(SecretError::BadReference)?;
            let out = Command::new(prog)
                .args(parts)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .map_err(|_| SecretError::Command(prog.into()))?;
            if !out.status.success() {
                return Err(SecretError::Command(prog.into()));
            }
            String::from_utf8_lossy(&out.stdout).into_owned()
        }
    };
    let value = value.trim().to_string();
    if value.is_empty() {
        return Err(SecretError::MissingEnv(rest.into()));
    }
    crate::redact::register(&value);
    Ok(value)
}

/// Whether `api_key` is the key itself and not a reference to it.
pub fn is_key(v: &str) -> bool {
    validate(v).is_err() && !v.starts_with(['$', '{'])
}

/// Check `api_key` of a provider: the key itself or a reference.
pub fn validate_key(v: &str) -> Result<(), SecretError> {
    let prefix = ["env:", "file:", "command:"].iter().any(|p| v.starts_with(p));
    if validate(v).is_ok() || !prefix && is_key(v) && !v.is_empty() && v.chars().all(|c| c.is_ascii_graphic()) {
        return Ok(());
    }
    Err(SecretError::BadKey)
}

/// The key that `api_key` stands for.
pub fn resolve_key(v: &str) -> Result<String, SecretError> {
    if validate(v).is_ok() {
        return resolve(v);
    }
    validate_key(v)?;
    register_key(v);
    Ok(v.into())
}

/// Local servers take any word as a key. Hiding such a word everywhere would
/// make text unreadable, and it is no secret.
pub fn register_key(v: &str) {
    if is_key(v) && v.len() >= 12 {
        crate::redact::register(v);
    }
}

/// Environment variable names used by `env:` references; these are removed
/// from the environment of processes started by the agent.
pub fn env_var(reference: &str) -> Option<&str> {
    reference.strip_prefix("env:").map(str::trim)
}
