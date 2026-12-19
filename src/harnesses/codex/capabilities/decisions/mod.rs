//! Codex command and file-change approval decisions via provider App Server (`0.179.0`).
//!
//! Public CLI routes are intentionally withheld until an implemented live App Server target
//! transport is available; `INVENTORY` preserves the discovered `protocol.approval.command` and
//! `protocol.approval.file_change` entries without making unverified support claims.

#[allow(dead_code)]
pub mod rpc;

use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "protocol.approval.command",
        "Handle a server approval request for a command execution and return the client decision.",
        "server->client item/commandExecution/requestApproval (deprecated v1 alias: execCommandApproval) · app-server-protocol/src/protocol/common.rs#ServerRequest::CommandExecutionRequestApproval · app-server-protocol/src/protocol/common.rs#ServerRequest::ExecCommandApproval",
    ),
    Operation::discovered(
        "protocol.approval.file_change",
        "Handle a server approval request for a file change or patch and return the client decision.",
        "server->client item/fileChange/requestApproval (deprecated v1 alias: applyPatchApproval) · app-server-protocol/src/protocol/common.rs#ServerRequest::FileChangeRequestApproval · app-server-protocol/src/protocol/common.rs#ServerRequest::ApplyPatchApproval",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_inventory_declares_command_and_file_approvals_without_unsupported_public_routes() {
        let names: Vec<&str> = INVENTORY.iter().map(|op| op.name).collect();
        assert_eq!(
            names,
            vec!["protocol.approval.command", "protocol.approval.file_change"]
        );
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
