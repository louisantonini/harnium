use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "acp.session.new",
        "Create a session in an explicit workspace",
        "agy acp · session/new",
    ),
    Operation::discovered(
        "acp.session.list",
        "List stored sessions; the caller must check workspace identity",
        "agy acp · session/list",
    ),
    Operation::discovered(
        "acp.session.load",
        "Load a session by ID and replay conversation updates",
        "agy acp · session/load · session/update",
    ),
    Operation::discovered(
        "acp.session.resume",
        "Resume a session by ID without replaying history",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.resume",
    ),
    Operation::discovered(
        "acp.session.fork",
        "Fork a session by ID",
        "agy acp · initialize.agentCapabilities.sessionCapabilities.fork",
    ),
    Operation::discovered(
        "acp.session.close",
        "Close the ACP session",
        "agy acp · session/close",
    ),
    Operation::discovered(
        "acp.session.mode",
        "Select the mode for the active ACP session",
        "agy acp · session/set_mode · session/update.current_mode_update",
    ),
    Operation::discovered(
        "acp.turn.prompt",
        "Submit a prompt and receive the turn stop reason",
        "agy acp · session/prompt",
    ),
    Operation::discovered(
        "acp.turn.text",
        "Receive assistant text chunks",
        "agy acp · session/update.agent_message_chunk",
    ),
    Operation::discovered(
        "acp.usage",
        "Observe session usage updates",
        "agy acp · session/update.usage_update",
    ),
    Operation::discovered(
        "acp.system-prompt.append",
        "Append session instructions through the Antigravity extension",
        "agy acp · initialize.agentCapabilities._meta.antigravity.systemPrompt.append",
    ),
];
