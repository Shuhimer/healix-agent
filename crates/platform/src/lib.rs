//! Operating system abstraction. Everything that differs between Linux, macOS
//! and Windows is behind this crate.
pub mod clipboard;
pub mod exec;
pub mod file;
pub mod host;
pub mod ipc;
#[cfg_attr(not(target_os = "macos"), allow(dead_code, unused_imports))]
mod launchd;
pub mod paths;
pub mod process;
pub mod pty;
pub mod sandbox;
pub mod service;
pub mod shell;
pub mod sys;

pub use exec::{ExecOutput, ExecSpec};
pub use process::ProcessManager;
pub use shell::{Shell, which};
