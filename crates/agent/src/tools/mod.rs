//! Built-in tools. Operational tools are registered by the `ops` crate.
mod agent;
mod approval;
pub(crate) mod body;
pub(crate) mod exec;
pub(crate) mod files;
pub(crate) mod named;
mod net;
pub mod plan;
pub mod search;

pub use exec::quote;
pub use exec::{as_meant, assess_exec, assess_shell, shell_kind};
pub(crate) use net::{Near, near};
pub use net::{checked_addrs, checked_client, forbidden as forbidden_address, forbidden_name};

use crate::tool::Registry;

/// Scope of an approval that covers edits of files.
pub const FILE_EDITS: &str = "file edits";

/// `web_search` exists only where a service for it is configured.
pub fn register(r: &Registry, config: &healix_core::Config) {
    for t in files::tools()
        .into_iter()
        .chain(exec::tools())
        .chain(net::tools())
        .chain(search::tool(config))
        .chain(agent::tools())
        .chain([plan::tool(), approval::tool()])
    {
        r.add(t);
    }
}
