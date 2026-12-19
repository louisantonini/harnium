use crate::core::Operation;

pub const OPERATIONS: &[Operation] = &[
    Operation::discovered(
        "hook.SessionStart",
        "Contribute context, an initial message, a title, watch paths or a skill rescan on session start or resume.",
        "2.1.332 · hooks.SessionStart · https://code.claude.com/docs/en/hooks#sessionstart",
    ),
    Operation::discovered(
        "hook.Setup",
        "Run setup on initialization or maintenance and optionally contribute context.",
        "2.1.332 · hooks.Setup · https://code.claude.com/docs/en/hooks#setup",
    ),
    Operation::discovered(
        "hook.UserPromptSubmit",
        "Block a submitted prompt, supply context or set the session title before processing.",
        "2.1.332 · hooks.UserPromptSubmit · https://code.claude.com/docs/en/hooks#userpromptsubmit",
    ),
    Operation::discovered(
        "hook.UserPromptExpansion",
        "Block an expanded command prompt or contribute context before processing.",
        "2.1.332 · hooks.UserPromptExpansion · https://code.claude.com/docs/en/hooks#userpromptexpansion",
    ),
    Operation::discovered(
        "hook.PreSkillShellCommand",
        "Veto a shell command embedded in a skill before execution.",
        "2.1.332 · hooks.PreSkillShellCommand · https://code.claude.com/docs/en/hooks#preskillshellcommand",
    ),
    Operation::discovered(
        "hook.PreToolUse",
        "Decide permission, revise input or supply context before a tool runs.",
        "2.1.332 · hooks.PreToolUse · https://code.claude.com/docs/en/hooks#pretooluse",
    ),
    Operation::discovered(
        "hook.PermissionRequest",
        "Allow or deny a pending tool request and optionally update permitted input or permission rules.",
        "2.1.332 · hooks.PermissionRequest · https://code.claude.com/docs/en/hooks#permissionrequest",
    ),
    Operation::discovered(
        "hook.PermissionDenied",
        "Signal whether Claude may retry after an eligible auto-mode denial.",
        "2.1.332 · hooks.PermissionDenied · https://code.claude.com/docs/en/hooks#permissiondenied",
    ),
    Operation::discovered(
        "hook.PostToolUse",
        "Provide feedback, context or a revised MCP result after a successful tool call.",
        "2.1.332 · hooks.PostToolUse · https://code.claude.com/docs/en/hooks#posttooluse",
    ),
    Operation::discovered(
        "hook.PostToolUseFailure",
        "Provide feedback or context after a tool call fails.",
        "2.1.332 · hooks.PostToolUseFailure · https://code.claude.com/docs/en/hooks#posttoolusefailure",
    ),
    Operation::discovered(
        "hook.PostToolBatch",
        "Provide feedback or context after a tool batch settles and before the next model request.",
        "2.1.332 · hooks.PostToolBatch · https://code.claude.com/docs/en/hooks#posttoolbatch",
    ),
    Operation::discovered(
        "hook.Notification",
        "Receive notification events and optionally supply context.",
        "2.1.332 · hooks.Notification · https://code.claude.com/docs/en/hooks#notification",
    ),
    Operation::discovered(
        "hook.MessageDisplay",
        "Replace assistant text for display while preserving the original transcript.",
        "2.1.332 · hooks.MessageDisplay · https://code.claude.com/docs/en/hooks#messagedisplay",
    ),
    Operation::discovered(
        "hook.SubagentStart",
        "Contribute context to a newly started subagent.",
        "2.1.332 · hooks.SubagentStart · https://code.claude.com/docs/en/hooks#subagentstart",
    ),
    Operation::discovered(
        "hook.SubagentStop",
        "Request further work or contribute context when a subagent attempts to finish.",
        "2.1.332 · hooks.SubagentStop · https://code.claude.com/docs/en/hooks#subagentstop",
    ),
    Operation::discovered(
        "hook.TaskCreated",
        "Reject a proposed task when TaskCreate runs.",
        "2.1.332 · hooks.TaskCreated · https://code.claude.com/docs/en/hooks#taskcreated",
    ),
    Operation::discovered(
        "hook.TaskCompleted",
        "Keep a task open when completion is attempted.",
        "2.1.332 · hooks.TaskCompleted · https://code.claude.com/docs/en/hooks#taskcompleted",
    ),
    Operation::discovered(
        "hook.Stop",
        "Continue a turn with feedback or additional context when Claude attempts to stop.",
        "2.1.332 · hooks.Stop · https://code.claude.com/docs/en/hooks#stop",
    ),
    Operation::discovered(
        "hook.StopFailure",
        "Observe a turn ending after an API error.",
        "2.1.332 · hooks.StopFailure · https://code.claude.com/docs/en/hooks#stopfailure",
    ),
    Operation::discovered(
        "hook.TeammateIdle",
        "Keep a teammate working when it attempts to become idle.",
        "2.1.332 · hooks.TeammateIdle · https://code.claude.com/docs/en/hooks#teammateidle",
    ),
    Operation::discovered(
        "hook.InstructionsLoaded",
        "Observe instruction files entering context at startup or during a session.",
        "2.1.332 · hooks.InstructionsLoaded · https://code.claude.com/docs/en/hooks#instructionsloaded",
    ),
    Operation::discovered(
        "hook.ConfigChange",
        "Reject eligible configuration changes before they take effect.",
        "2.1.332 · hooks.ConfigChange · https://code.claude.com/docs/en/hooks#configchange",
    ),
    Operation::discovered(
        "hook.CwdChanged",
        "Observe a working directory change and optionally update watched paths.",
        "2.1.332 · hooks.CwdChanged · https://code.claude.com/docs/en/hooks#cwdchanged",
    ),
    Operation::discovered(
        "hook.DirectoryAdded",
        "Observe an additional working directory after registration.",
        "2.1.332 · hooks.DirectoryAdded · https://code.claude.com/docs/en/hooks#directoryadded",
    ),
    Operation::discovered(
        "hook.FileChanged",
        "Observe changes to matched files and optionally update watched paths.",
        "2.1.332 · hooks.FileChanged · https://code.claude.com/docs/en/hooks#filechanged",
    ),
    Operation::discovered(
        "hook.WorktreeCreate",
        "Provide a replacement worktree path during creation or fail creation.",
        "2.1.332 · hooks.WorktreeCreate · https://code.claude.com/docs/en/hooks#worktreecreate",
    ),
    Operation::discovered(
        "hook.WorktreeRemove",
        "Handle removal of a hook-created worktree and report cleanup failure.",
        "2.1.332 · hooks.WorktreeRemove · https://code.claude.com/docs/en/hooks#worktreeremove",
    ),
    Operation::discovered(
        "hook.PreCompact",
        "Veto manual or automatic context compaction before it starts.",
        "2.1.332 · hooks.PreCompact · https://code.claude.com/docs/en/hooks#precompact",
    ),
    Operation::discovered(
        "hook.PostCompact",
        "Observe completion of context compaction.",
        "2.1.332 · hooks.PostCompact · https://code.claude.com/docs/en/hooks#postcompact",
    ),
    Operation::discovered(
        "hook.PreModelSwitch",
        "Allow, deny or request confirmation for a proposed model switch.",
        "2.1.332 · hooks.PreModelSwitch · https://code.claude.com/docs/en/hooks#premodelswitch",
    ),
    Operation::discovered(
        "hook.PostModelSwitch",
        "Contribute context after a model switch for the next request.",
        "2.1.332 · hooks.PostModelSwitch · https://code.claude.com/docs/en/hooks#postmodelswitch",
    ),
    Operation::discovered(
        "hook.Elicitation",
        "Answer, decline or cancel an MCP input request before displaying a dialog.",
        "2.1.332 · hooks.Elicitation · https://code.claude.com/docs/en/hooks#elicitation",
    ),
    Operation::discovered(
        "hook.ElicitationResult",
        "Revise, decline or cancel a response before returning it to the MCP server.",
        "2.1.332 · hooks.ElicitationResult · https://code.claude.com/docs/en/hooks#elicitationresult",
    ),
    Operation::discovered(
        "hook.SessionEnd",
        "Observe session termination and its reported reason.",
        "2.1.332 · hooks.SessionEnd · https://code.claude.com/docs/en/hooks#sessionend",
    ),
];
