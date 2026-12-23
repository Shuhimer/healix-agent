//! The single source of product naming. Renaming the project means editing
//! this file, the `[[bin]]` name in `crates/app/Cargo.toml` and `packaging/`.

/// Name shown to people.
pub const DISPLAY_NAME: &str = "HEALIX";
/// Executable, service, directory and socket name.
pub const BIN_NAME: &str = "healix";
/// Prefix of every environment variable the application reads.
pub const ENV_PREFIX: &str = "HEALIX";
/// Name of the service on macOS, where such names begin with a domain.
pub const SERVICE_LABEL: &str = "io.github.shuhimer.healix";
pub const SERVICE_DESCRIPTION: &str = "HEALIX autonomous operations agent";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `env_name("HOME")` is `HEALIX_HOME`.
pub fn env_name(suffix: &str) -> String {
    format!("{ENV_PREFIX}_{suffix}")
}

pub fn env(suffix: &str) -> Option<String> {
    std::env::var(env_name(suffix)).ok().filter(|v| !v.is_empty())
}

/// Set in every process the agent starts. Operator-only commands refuse to run
/// when it is present, so the agent cannot approve its own requests.
pub const AGENT_CHILD_SUFFIX: &str = "AGENT_CHILD";
