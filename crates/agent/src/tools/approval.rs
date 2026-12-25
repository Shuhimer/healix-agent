//! Proposing what to approve in advance. The policy works out what a call is;
//! only a person grants anything.
use crate::grants::MAX_ITEMS;
use crate::policy::{Assessment, Risk};
use crate::tool::{Tool, ToolOutput};
use anyhow::bail;
use serde_json::{Value, json};

pub const PROPOSE: &str = "approval_propose";
const WAIT_SECS: u64 = 24 * 3600;

/// The calls that a list is made of.
pub(super) fn calls(why: &str) -> Value {
    json!({"type": "array", "maxItems": MAX_ITEMS, "description": why, "items": {
        "type": "object",
        "properties": {
            "tool": {"type": "string"},
            "arguments": {"type": "object", "description": "Exactly as you will call it"},
            "reason": {"type": "string", "description": "Why the work needs it, for the operator"},
        },
        "required": ["tool", "arguments", "reason"],
        "additionalProperties": false,
    }})
}

pub fn tool() -> Tool {
    Tool::new(
        "interaction",
        PROPOSE,
        "At the start of longer work, and whenever the operator leaves or asks what will need approval: propose the calls \
         that will need it, so that the operator can approve them in advance and need not be there. A list in your answer \
         cannot be approved. Only what you can already say exactly. What is not approved is asked about when you call it.",
        json!({"calls": calls("The calls, each once")}),
    )
    .core()
    .in_order()
    .timeout(WAIT_SECS)
    .output("what the operator approved")
    // It permits nothing. That is up to the person who sees the list.
    .assess(|_, _| Assessment::new(Risk::R0, PROPOSE))
    .run(|a, c| async move {
        if c.session.depth > 0 {
            bail!("a subagent cannot propose approvals; its calls are asked about when they come");
        }
        if c.session.planning() {
            bail!("the session is planning. Give the calls with the plan, as `approvals` of plan_propose.");
        }
        Ok(ToolOutput::text(c.rt.propose_calls(&c, a["calls"].as_array().map_or(&[][..], Vec::as_slice)).await?))
    })
}
