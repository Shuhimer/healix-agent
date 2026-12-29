//! Foundation types shared by every other crate. Contains no I/O beyond
//! reading configuration files and resolving secret references.
pub mod brand;
pub mod config;
pub mod cost;
pub mod foreign;
pub mod i18n;
pub mod mcp_json;
pub mod paths;
pub mod redact;
pub mod sandbox;
pub mod secret;
pub mod settings;
pub mod surroundings;
pub mod text;
pub mod version;

pub use config::Config;
pub use i18n::Lang;
pub use paths::Paths;

/// Time-ordered unique identifier with a short type prefix, e.g. `inc_0198...`.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::now_v7().simple())
}

/// Current UTC time as fixed-width RFC 3339 text, which sorts chronologically.
pub fn now() -> String {
    fmt_time(chrono::Utc::now())
}

pub fn fmt_time(t: chrono::DateTime<chrono::Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn parse_time(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&chrono::Utc))
}

pub fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data.as_ref()).iter().map(|b| format!("{b:02x}")).collect()
}
