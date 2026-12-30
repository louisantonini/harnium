#![allow(dead_code)]

#[path = "../../src/child.rs"]
pub mod child;

#[path = "../../src/harnesses/antigravity/interfaces"]
pub mod interfaces {
    pub mod acp;
}
#[path = "../../src/harnesses/antigravity/bindings"]
pub mod bindings {
    pub mod acp_cancel;
    pub mod acp_fork;
    pub mod acp_options;
    pub mod acp_permission;
    pub mod acp_session;
    pub mod acp_stream;
    pub mod acp_turn;
}
#[path = "../../src/harnesses/antigravity/acp_runtime.rs"]
pub mod acp_runtime;
#[path = "../../src/harnesses/antigravity/acp_options_runtime.rs"]
pub mod acp_options_runtime;
#[path = "../../src/harnesses/antigravity/acp_permission_client.rs"]
pub mod acp_permission_client;
