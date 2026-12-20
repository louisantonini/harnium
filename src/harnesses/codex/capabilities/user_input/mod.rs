//! Codex clarification user-input requests via explicit local daemon socket (`0.179.0`).

pub mod daemon;
#[allow(dead_code)]
pub mod rpc;

pub use daemon::{execute, handles, validate_args};

use crate::core::{Implementation, Operation, Target, contract::*};

pub const PENDING: Operation = Operation::new(
    "protocol.tool.request_user_input.pending",
    "Observe pending item/tool/requestUserInput server requests on an already-loaded waiting thread via an explicitly targeted local daemon socket (requires explicit --attach; no policy overrides or implicit rejection).",
    "server->client item/tool/requestUserInput + thread/read + thread/resume + thread/unsubscribe · app-server-protocol/src/protocol/common.rs#ServerRequest::ToolRequestUserInput · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(daemon::PENDING_SELECTOR),
        tested: None,
    }
    .tested_on(
        "0.179.0",
        "tests/codex_user_input_daemon.py",
        "owned temporary isolated local daemon socket with fake local Responses",
    ),
)
.bind(Contract::read(
    "app-server user-input pending",
    daemon::pending_args,
    daemon::PENDING_RESPONSE_SHAPE,
));

pub const REPLY: Operation = Operation::new(
    "protocol.tool.request_user_input",
    "Answer an exact pending item/tool/requestUserInput server request on an already-loaded waiting thread via an explicitly targeted local daemon socket (requires explicit --attach and exact payload digest).",
    "server->client item/tool/requestUserInput · app-server-protocol/src/protocol/common.rs#ServerRequest::ToolRequestUserInput · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(daemon::REPLY_SELECTOR),
        tested: None,
    }
    .tested_on(
        "0.179.0",
        "tests/codex_user_input_daemon.py",
        "owned temporary isolated local daemon socket with fake local Responses",
    ),
)
.bind(Contract {
    path: "app-server user-input reply",
    args: daemon::reply_args,
    effect: Effect::Submit,
    response: Response::Json(daemon::REPLY_RESPONSE_SHAPE),
});

pub const INVENTORY: &[Operation] = &[PENDING, REPLY];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_input_inventory_binds_pending_and_reply_to_daemon_socket_contracts() {
        let names: Vec<&str> = INVENTORY.iter().map(|op| op.name).collect();
        assert_eq!(
            names,
            vec![
                "protocol.tool.request_user_input.pending",
                "protocol.tool.request_user_input",
            ]
        );
        assert_eq!(
            PENDING.contract.unwrap().path,
            "app-server user-input pending"
        );
        assert_eq!(REPLY.contract.unwrap().path, "app-server user-input reply");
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
