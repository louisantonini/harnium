//! Codex ordinary command and file-change approval decisions via explicit local daemon socket (`0.179.0`).

pub mod daemon;
#[allow(dead_code)]
pub mod rpc;

pub use daemon::{execute, handles, validate_args};

use crate::core::{Implementation, Operation, Target, contract::*};

pub const PENDING: Operation = Operation::new(
    "protocol.approval.pending",
    "Observe pending ordinary command or file-change approval requests on an already-loaded waitingOnApproval thread via an explicitly targeted local daemon socket (requires explicit --attach; excludes humanCommand and verification requests).",
    "server->client item/commandExecution/requestApproval + item/fileChange/requestApproval + thread/read + thread/resume + thread/unsubscribe · app-server-protocol/src/protocol/common.rs#ServerRequest::CommandExecutionRequestApproval · app-server-protocol/src/protocol/common.rs#ServerRequest::FileChangeRequestApproval · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(daemon::PENDING_SELECTOR),
        tested: None,
    }
    .tested_on(
        "0.179.0",
        "tests/codex_decisions_daemon.py",
        "owned temporary isolated local daemon socket with fake local Responses",
    ),
)
.bind(Contract::read(
    "app-server approval pending",
    daemon::pending_args,
    daemon::PENDING_RESPONSE_SHAPE,
));

pub const COMMAND: Operation = Operation::new(
    "protocol.approval.command",
    "Submit a once-only accept or decline decision for an exact pending ordinary command execution approval request on an already-loaded waitingOnApproval thread (requires --attach and exact payload digest; excludes humanCommand and persistent grants).",
    "server->client item/commandExecution/requestApproval · app-server-protocol/src/protocol/common.rs#ServerRequest::CommandExecutionRequestApproval · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(daemon::COMMAND_SELECTOR),
        tested: None,
    }
    .tested_on(
        "0.179.0",
        "tests/codex_decisions_daemon.py",
        "owned temporary isolated local daemon socket with fake local Responses",
    ),
)
.bind(Contract {
    path: "app-server approval command",
    args: daemon::decide_args,
    effect: Effect::Submit,
    response: Response::Json(daemon::DECIDE_RESPONSE_SHAPE),
});

pub const FILE_CHANGE: Operation = Operation::new(
    "protocol.approval.file_change",
    "Submit a once-only accept or decline decision for an exact pending file-change approval request on an already-loaded waitingOnApproval thread (requires --attach and exact payload digest; excludes persistent grants).",
    "server->client item/fileChange/requestApproval · app-server-protocol/src/protocol/common.rs#ServerRequest::FileChangeRequestApproval · app-server-transport/src/transport/unix_socket.rs#start_control_socket_acceptor",
    &Implementation {
        id: "daemon",
        interface: "App Server daemon socket",
        custom: false,
        target: Target::Socket(daemon::FILE_CHANGE_SELECTOR),
        tested: None,
    }
    .tested_on(
        "0.179.0",
        "tests/codex_decisions_daemon.py",
        "owned temporary isolated local daemon socket with fake local Responses",
    ),
)
.bind(Contract {
    path: "app-server approval file-change",
    args: daemon::decide_args,
    effect: Effect::Submit,
    response: Response::Json(daemon::DECIDE_RESPONSE_SHAPE),
});

pub const INVENTORY: &[Operation] = &[PENDING, COMMAND, FILE_CHANGE];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_inventory_binds_pending_command_and_file_change_to_daemon_contracts() {
        let names: Vec<&str> = INVENTORY.iter().map(|op| op.name).collect();
        assert_eq!(
            names,
            vec![
                "protocol.approval.pending",
                "protocol.approval.command",
                "protocol.approval.file_change",
            ]
        );
        assert_eq!(
            PENDING.contract.unwrap().path,
            "app-server approval pending"
        );
        assert_eq!(
            COMMAND.contract.unwrap().path,
            "app-server approval command"
        );
        assert_eq!(
            FILE_CHANGE.contract.unwrap().path,
            "app-server approval file-change"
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
