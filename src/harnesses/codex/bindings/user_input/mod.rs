//! Codex clarification user-input requests via explicit local daemon socket (`0.179.0`).

pub mod daemon;
#[allow(dead_code)]
pub mod rpc;

pub use daemon::{execute, handles, validate_args};

use crate::core::{Binding, Target, contract::*};

pub const PENDING: Binding = Binding::new(
    "protocol.tool.request_user_input.pending",
    "Observe pending item/tool/requestUserInput server requests on a persisted, already-loaded waiting thread via an explicitly targeted local daemon socket (requires explicit --attach; no policy overrides or implicit rejection).",
    &Target::Socket(daemon::PENDING_SELECTOR),
)
.bind(Contract::read(
    "app-server user-input pending",
    daemon::pending_args,
    daemon::PENDING_RESPONSE_SHAPE,
));

pub const REPLY: Binding = Binding::new(
    "protocol.tool.request_user_input",
    "Answer an exact pending item/tool/requestUserInput server request on a persisted, already-loaded waiting thread via an explicitly targeted local daemon socket (requires explicit --attach and exact payload digest).",
    &Target::Socket(daemon::REPLY_SELECTOR),
)
.bind(Contract {
    path: "app-server user-input reply",
    args: daemon::reply_args,
    effect: Effect::Submit,
    response: Response::Json(daemon::REPLY_RESPONSE_SHAPE),
});

pub const BINDINGS: &[Binding] = &[PENDING, REPLY];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_input_catalog_binds_pending_and_reply_to_daemon_socket_contracts() {
        let names: Vec<&str> = BINDINGS.iter().map(|op| op.name).collect();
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
        for op in BINDINGS {
            assert!(op.parameter.is_none());
            assert!(matches!(op.target, Target::Socket(_)));
        }
    }
}
