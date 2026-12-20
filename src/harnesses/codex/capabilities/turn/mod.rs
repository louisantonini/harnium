//! Codex turn steering and interruption capability via explicit local daemon socket (`0.179.0`).

pub mod daemon;
#[allow(dead_code)]
pub mod rpc;

pub use daemon::{execute, handles, validate_args};

use crate::core::{Implementation, Operation, Target, contract::*};

pub const STEER: Operation = Operation::new(
    "protocol.turn.steer",
    "Append steering input to an in-flight turn without interrupting it (context and client metadata require experimentalApi).",
    "client->server turn/steer · app-server-protocol/src/protocol/common.rs#ClientRequest::TurnSteer · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(daemon::STEER_SELECTOR),
        tested: None,
    }
    .tested_on(
        "0.179.0",
        "tests/codex_turn_daemon.py",
        "owned temporary isolated local daemon socket with fake local Responses",
    ),
)
.bind(Contract {
    path: "app-server turn steer",
    args: daemon::steer_args,
    effect: Effect::Submit,
    response: Response::Json(daemon::STEER_RESPONSE_SHAPE),
});

pub const INTERRUPT: Operation = Operation::new(
    "protocol.turn.interrupt",
    "Interrupt an in-flight turn on a thread.",
    "client->server turn/interrupt · app-server-protocol/src/protocol/common.rs#ClientRequest::TurnInterrupt · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(daemon::INTERRUPT_SELECTOR),
        tested: None,
    }
    .tested_on(
        "0.179.0",
        "tests/codex_turn_daemon.py",
        "owned temporary isolated local daemon socket with fake local Responses",
    ),
)
.bind(Contract {
    path: "app-server turn interrupt",
    args: daemon::interrupt_args,
    effect: Effect::Stop,
    response: Response::Json(daemon::INTERRUPT_RESPONSE_SHAPE),
});

pub const INVENTORY: &[Operation] = &[STEER, INTERRUPT];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_inventory_binds_steer_and_interrupt_to_daemon_socket_contracts() {
        let names: Vec<&str> = INVENTORY.iter().map(|op| op.name).collect();
        assert_eq!(
            names,
            vec!["protocol.turn.steer", "protocol.turn.interrupt"]
        );
        assert_eq!(STEER.contract.unwrap().path, "app-server turn steer");
        assert_eq!(
            INTERRUPT.contract.unwrap().path,
            "app-server turn interrupt"
        );
        for op in INVENTORY {
            assert!(op.implemented(), "{} should be implemented", op.name);
            assert!(op.parameter.is_none());
            assert!(op.implemented());
            assert_eq!(op.implementation.unwrap().id, "daemon");
            assert!(matches!(
                op.implementation.unwrap().target,
                Target::Socket(_)
            ));
        }
    }
}
