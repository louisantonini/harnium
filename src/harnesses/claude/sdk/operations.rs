use crate::core::Operation;

// The SDK manifest maps this release to the target CLI. Query methods require an SDK query.
// Excluded top-level SDK exports (in-process host builders or pure helpers, not harness/session
// operations): createSdkMcpServer, filterEscalatingDefaultMode, foldSessionSummary,
// matchDeniedModels, tool.
macro_rules! query {
    ($name:literal,$method:ident,$effect:literal $(,$alias:literal)?) => {
        Operation::discovered(
            $name,
            $effect,
            concat!(
                "@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#Query.",
                stringify!($method)
                $(," · ",$alias)?
            ),
        )
    };
}

macro_rules! export {
    ($name:literal,$func:ident,$effect:literal $(,$alias:literal)?) => {
        Operation::discovered(
            $name,
            $effect,
            concat!(
                "@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#",
                stringify!($func)
                $(," · ",$alias)?
            ),
        )
    };
}

#[rustfmt::skip]
pub const OPERATIONS:&[Operation]=&[
    export!("session.query",query,"Start an SDK query session with a prompt or message stream"),
    export!("session.startup",startup,"Pre-warm a Claude Code subprocess for a known SDK session configuration"),
    export!("session.prewarm",prewarm,"Start a parked spare Claude Code process to claim later for a session"),
    export!("sessions.list",listSessions,"List persisted sessions with metadata for a project or across all projects"),
    export!("session.info",getSessionInfo,"Read metadata for one persisted session by ID"),
    export!("session.messages",getSessionMessages,"Read chronological conversation messages from a persisted session transcript"),
    export!("session.subagents",listSubagents,"List subagent IDs recorded under a persisted session"),
    export!("session.subagent-messages",getSubagentMessages,"Read chronological conversation messages from a subagent transcript"),
    export!("session.fork",forkSession,"Fork a persisted session transcript into a new branch with fresh UUIDs"),
    export!("session.rename",renameSession,"Rename a persisted session by appending a custom-title entry"),
    export!("session.tag",tagSession,"Set or clear a tag on a persisted session"),
    export!("session.archive",archiveSession,"Mark a local session as archived without modifying its transcript"),
    export!("session.unarchive",unarchiveSession,"Clear the archived mark on a local session"),
    export!("session.delete",deleteSession,"Delete a session transcript and subagent transcripts locally or in a session store"),
    export!("session.import",importSessionToStore,"Import a local JSONL session and optional subagent transcripts into a session store (alpha)"),
    export!("settings.resolve",resolveSettings,"Resolve effective Claude Code settings and provenance without spawning the CLI (alpha)"),
    query!("turn.interrupt",interrupt,"Interrupt the current query and return a receipt when supported"),
    query!("permissions.mode",setPermissionMode,"Change the running session's permission mode and report the effective mode"),
    query!("permissions.mcp-override",setMcpPermissionModeOverride,"Tighten or clear a named MCP server's permission override"),
    query!("model.select",setModel,"Change the model for subsequent responses or restore the default","/model <model>"),
    query!("model.thinking",setMaxThinkingTokens,"Adjust the thinking budget and display for this session (deprecated)"),
    query!("settings.apply",applyFlagSettings,"Merge runtime settings into the session flag layer"),
    query!("settings.update",updateSettings,"Persist allowed settings to the selected settings file"),
    query!("session.initialization",initializationResult,"Read the cached initialization response"),
    query!("session.reinitialize",reinitialize,"Repeat initialization and redeliver outstanding control requests"),
    query!("skills.list",supportedCommands,"List available session skills and slash commands"),
    query!("models.list",supportedModels,"List models available for this session"),
    query!("agents.definitions",supportedAgents,"List available subagent definitions"),
    query!("mcp.status",mcpServerStatus,"Inspect configured MCP servers and their connection state"),
    query!("context",getContextUsage,"Read context usage by category","/context"),
    query!("usage",usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET,"Read structured cost and usage data (experimental)"),
    query!("session.read-file",readFile,"Read a file from the session filesystem for the remote sidebar"),
    query!("plugins.reload",reloadPlugins,"Refresh plugins and their contributions to the session","/reload-plugins"),
    query!("skills.reload",reloadSkills,"Refresh available skills from disk","/reload-skills"),
    query!("styles.reload",reloadOutputStyles,"Refresh available output styles"),
    query!("account.info",accountInfo,"Read account information for the running query"),
    query!("files.rewind",rewindFiles,"Preview or restore tracked files at a user message checkpoint"),
    query!("files.seed-read",seedReadState,"Seed the file read cache if the modification time matches"),
    query!("mcp.reconnect",reconnectMcpServer,"Reconnect one MCP server by name"),
    query!("mcp.toggle",toggleMcpServer,"Enable or disable a named MCP server"),
    query!("mcp.read-resource",readMcpResource,"Read a UI resource from a connected MCP Apps server"),
    query!("mcp.replace",setMcpServers,"Replace the dynamic MCP server set"),
    query!("send",streamInput,"Stream user messages into a running SDK query"),
    query!("task.stop",stopTask,"Stop a running task by ID"),
    query!("task.background",backgroundTasks,"Move eligible running tasks to the background"),
    query!("session.close",close,"Close the SDK query and terminate its process"),
];
