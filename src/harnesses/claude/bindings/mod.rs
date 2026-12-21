use super::{NAME, TARGET, inspector, native};
pub mod administration;
pub mod agents;
pub mod approval;
pub mod conversation;
pub mod discover;
pub mod launch;
pub mod mcp;
pub mod plugins;
pub mod print;
pub mod query;
pub mod session;
pub mod settings;
pub mod steer;
pub mod transcript;

pub(super) fn inspector_socket_arg() -> clap::Arg {
    crate::core::contract::option("socket", "PATH")
        .required(true)
        .help("Private Bun inspector Unix socket path (from `cli launch --inspect-socket` or `registry session discover --discover-inspector`)")
}

pub(super) fn inspector_target() -> Vec<clap::Arg> {
    vec![
        inspector_socket_arg(),
        crate::core::contract::option("instance", "ID")
            .help("Optional live instance ID (from `registry session discover`) to verify socket PID ownership"),
    ]
}
