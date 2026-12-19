//! Codex clarification user-input requests via provider App Server (`0.179.0`).
//!
//! Public CLI routes are intentionally withheld until an implemented live App Server target
//! transport is available; `INVENTORY` preserves the discovered `protocol.tool.request_user_input`
//! entry without making unverified support claims.

#[allow(dead_code)]
pub mod rpc;

use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[Operation::discovered(
    "protocol.tool.request_user_input",
    "Handle a server request for structured user input during a tool call.",
    "server->client item/tool/requestUserInput (experimental) · app-server-protocol/src/protocol/common.rs#ServerRequest::ToolRequestUserInput",
)];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_input_inventory_declares_request_user_input_without_unsupported_public_routes() {
        let names: Vec<&str> = INVENTORY.iter().map(|op| op.name).collect();
        assert_eq!(names, vec!["protocol.tool.request_user_input"]);
        for op in INVENTORY {
            assert!(
                !op.implemented(),
                "{} must remain unimplemented until a live App Server target exists",
                op.name
            );
            assert!(op.contract.is_none());
            assert!(op.parameter.is_none());
        }
    }
}
