//! The coding agent: tool registry, policy, sessions, context management and
//! the execution loop.
pub mod a2a;
pub mod agents;
pub mod aside;
pub mod attach;
pub mod command;
pub mod context;
pub mod custom;
pub mod external;
pub mod find;
mod hook_files;
pub mod hooks;
pub mod image;
pub mod instructions;
pub mod mcp;
pub mod memory;
pub mod policy;
pub mod project_hooks;
pub mod prompt;
pub mod rewind;
pub mod rules;
pub mod runtime;
pub mod session;
pub mod skills;
pub mod steps;
pub mod subagent;
pub mod title;
pub mod tool;
pub mod tools;
pub mod ui;
pub mod undo;

pub use policy::{Assessment, Decision, PolicyEngine, Risk};
pub use runtime::{Runtime, StopKind, TurnOutcome};
pub use session::{SessionInfo, Sessions};
pub use tool::{Registry, Tool, ToolCtx, ToolOutput};
pub use ui::{AgentEvent, Approval, ApprovalRequest, PlanAnswer, QuietUi, Ui};
