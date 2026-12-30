//! Codex turn steering and interruption binding via explicit local daemon socket (`0.179.0`).

pub mod daemon;
#[allow(dead_code)]
pub mod rpc;

pub use daemon::{execute, handles, validate_args};

use crate::core::{Binding, Target, contract::*};

pub const STEER: Binding = Binding::new(
    "protocol.turn.steer",
    "Append steering input to an in-flight turn without interrupting it (context and client metadata require experimentalApi).",
    &Target::Socket(daemon::STEER_SELECTOR),
)
.bind(Contract {
    path: "app-server turn steer",
    args: daemon::steer_args,
    effect: Effect::Submit,
    response: Response::Json(daemon::STEER_RESPONSE_SHAPE),
});

pub const INTERRUPT: Binding = Binding::new(
    "protocol.turn.interrupt",
    "Interrupt an in-flight turn on a persisted thread and confirm its terminal status.",
    &Target::Socket(daemon::INTERRUPT_SELECTOR),
)
.bind(Contract {
    path: "app-server turn interrupt",
    args: daemon::interrupt_args,
    effect: Effect::Stop,
    response: Response::Json(daemon::INTERRUPT_RESPONSE_SHAPE),
});

pub const BINDINGS: &[Binding] = &[STEER, INTERRUPT];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_catalog_binds_steer_and_interrupt_to_daemon_socket_contracts() {
        let names: Vec<&str> = BINDINGS.iter().map(|op| op.name).collect();
        assert_eq!(
            names,
            vec!["protocol.turn.steer", "protocol.turn.interrupt"]
        );
        assert_eq!(STEER.contract.unwrap().path, "app-server turn steer");
        assert_eq!(
            INTERRUPT.contract.unwrap().path,
            "app-server turn interrupt"
        );
        for op in BINDINGS {
            assert!(op.parameter.is_none());
            assert!(matches!(op.target, Target::Socket(_)));
        }
    }
}
