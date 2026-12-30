#[path = "../../src/compatibility.rs"]
mod compatibility;

mod acp;
mod acp_cancel;
mod acp_child;
mod acp_fidelity;
mod acp_fork;
mod acp_model;
mod acp_options;
mod acp_options_runtime;
mod acp_permission;
mod acp_permission_integration;
mod acp_roundtrip;
mod acp_session;
mod acp_session_fidelity;
mod acp_stream;
mod acp_transport;
mod acp_turn;
mod agents;
mod conversation;
mod conversation_resolve;
mod conversations;
mod launch;
mod permission_prompt;
mod plugins;
mod print;
mod replay;
mod subagent_history;
mod subagents;
mod support;
use support::child;

fn neutral_uri() -> String {
    let path = std::fs::canonicalize("/var/empty").expect("protected AGY fallback directory");
    format!("file://{}", path.display())
}
