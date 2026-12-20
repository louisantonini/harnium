pub mod account;
pub mod background_terminals;
pub mod collaboration_modes;
pub mod compact;
pub mod config_reload;
pub mod daemon;
pub mod decisions;
pub mod events;
pub mod exec;
pub mod history;
pub mod hooks;
pub mod instances;
pub mod launch;
pub mod mcp;
pub mod models;
mod pending;
pub mod permissions;
pub mod rate_limits;
pub mod rollout;
pub mod session_read;
pub mod skill_settings;
pub mod skills;
pub mod status;
pub mod subagents;
pub mod switch_model;
pub mod thread_writer;
pub mod token_usage;
pub mod turn;
pub mod turn_start;
pub mod user_input;

pub(super) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
