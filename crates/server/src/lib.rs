//! The session server. Every interface (terminal, dashboard, one-shot
//! command, remote client) is a client of it, whether it runs inside the
//! same process or in a daemon.
mod back;
mod commands;
mod grants;
mod hub;
mod ops;
mod plan;
mod retire;
mod rpc;
mod server;
mod slots;
mod steps;
mod tasks;
mod tools;
mod workspace;

pub use hub::Hub;
pub use retire::Started;
pub use rpc::CAPABILITIES;
pub use server::{CreateSession, Mode, Options, Server, server_id};
pub use tasks::Submit;
