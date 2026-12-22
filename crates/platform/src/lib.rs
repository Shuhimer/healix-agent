//! Operating system abstraction. Everything that differs between Linux and
//! Windows is behind this crate.
pub mod exec;
pub mod host;
pub mod ipc;
pub mod process;
pub mod pty;
pub mod service;
pub mod shell;
pub mod sys;

pub use exec::{ExecOutput, ExecSpec};
pub use process::ProcessManager;
pub use shell::{Shell, which};
