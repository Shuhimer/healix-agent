//! Built-in tools. Operational tools are registered by the `ops` crate.
pub(crate) mod agent;
mod exec;
pub(crate) mod files;
mod net;
pub mod plan;

pub use exec::quote;
pub use exec::{assess_exec, assess_shell};
pub use net::checked_client;

use crate::tool::Registry;

/// Scope of an approval that covers edits of files.
pub const FILE_EDITS: &str = "file edits";

pub fn register(r: &Registry) {
    for t in
        files::tools().into_iter().chain(exec::tools()).chain(net::tools()).chain(agent::tools()).chain([plan::tool()])
    {
        r.add(t);
    }
}
