//! Secrets are referenced, never stored in configuration.
//!
//! * `env:NAME` reads an environment variable.
//! * `file:/path` reads a file and trims trailing whitespace.
//! * `command:prog arg ...` runs a program without a shell and uses its
//!   standard output. This is the bridge to OS credential stores, e.g.
//!   `command:secret-tool lookup service healix`.
use std::process::{Command, Stdio};

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("secret reference must start with env:, file: or command: (raw secrets are not accepted)")]
    BadReference,
    #[error("environment variable {0} is not set")]
    MissingEnv(String),
    #[error("cannot read secret file {0}: {1}")]
    File(String, std::io::Error),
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

/// Resolve a reference and register the value for redaction.
pub fn resolve(reference: &str) -> Result<String, SecretError> {
    validate(reference)?;
    let (kind, rest) = reference.split_once(':').ok_or(SecretError::BadReference)?;
    let rest = rest.trim();
    let value = match kind {
        "env" => std::env::var(rest).map_err(|_| SecretError::MissingEnv(rest.into()))?,
        "file" => std::fs::read_to_string(rest).map_err(|e| SecretError::File(rest.into(), e))?,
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

/// Environment variable names used by `env:` references; these are removed
/// from the environment of processes started by the agent.
pub fn env_var(reference: &str) -> Option<&str> {
    reference.strip_prefix("env:").map(str::trim)
}
