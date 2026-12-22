//! Built-in tools. Operational tools are registered by the `ops` crate.
mod agent;
mod exec;
mod files;
mod net;

use crate::tool::Registry;

pub fn register(r: &Registry) {
    for t in files::tools().into_iter().chain(exec::tools()).chain(net::tools()).chain(agent::tools()) {
        r.add(t);
    }
}
