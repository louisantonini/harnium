//! Codex turn steering and interruption capability via provider App Server (`0.179.0`).
//!
//! Public CLI routes are intentionally withheld until an implemented live App Server target
//! transport is available; `INVENTORY` preserves the discovered `protocol.turn.steer` and
//! `protocol.turn.interrupt` entries without making unverified support claims.

#[allow(dead_code)]
pub mod rpc;

use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "protocol.turn.steer",
        "Append steering input to an in-flight turn without interrupting it (context and client metadata require experimentalApi).",
        "client->server turn/steer · app-server-protocol/src/protocol/common.rs#ClientRequest::TurnSteer",
    ),
    Operation::discovered(
        "protocol.turn.interrupt",
        "Interrupt an in-flight turn on a thread.",
        "client->server turn/interrupt · app-server-protocol/src/protocol/common.rs#ClientRequest::TurnInterrupt",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_inventory_declares_steer_and_interrupt_without_unsupported_public_routes() {
        let names: Vec<&str> = INVENTORY.iter().map(|op| op.name).collect();
        assert_eq!(names, vec!["protocol.turn.steer", "protocol.turn.interrupt"]);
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
