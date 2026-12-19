use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "launch.interactive",
        "Launch an interactive Antigravity CLI session",
        "agy --help",
    ),
    Operation::discovered(
        "launch.print",
        "Run a single prompt non-interactively and print the response",
        "agy --help · --print, --prompt, -p",
    ),
    Operation::discovered(
        "launch.prompt-interactive",
        "Run an initial prompt interactively and continue the session",
        "agy --help · --prompt-interactive, -i",
    ),
    Operation::discovered(
        "launch.print.input-format",
        "Select the input format for print mode (text or stream-json)",
        "agy --help · --input-format",
    ),
    Operation::discovered(
        "launch.print.output-format",
        "Select the output format for print mode (text, json, or stream-json)",
        "agy --help · --output-format",
    ),
    Operation::discovered(
        "launch.print.json-schema",
        "Enforce structured output with an inline JSON schema or schema file",
        "agy --help · --json-schema",
    ),
    Operation::discovered(
        "launch.print.timeout",
        "Set a time limit for print mode",
        "agy --help · --print-timeout",
    ),
    Operation::discovered(
        "launch.print.disable-slash-commands",
        "Disable slash command and skill expansion in print mode",
        "agy --help · --disable-slash-commands",
    ),
    Operation::discovered(
        "launch.continue",
        "Continue the most recent conversation",
        "agy --help · --continue, -c",
    ),
    Operation::discovered(
        "launch.conversation",
        "Resume a previous conversation by ID",
        "agy --help · --conversation, --resume, -r",
    ),
    Operation::discovered(
        "launch.model",
        "Select the model for the current CLI session",
        "agy --help · --model",
    ),
    Operation::discovered(
        "launch.effort",
        "Set the reasoning effort for the current CLI session",
        "agy --help · --effort",
    ),
    Operation::discovered(
        "launch.agent",
        "Select the agent for the current CLI session",
        "agy --help · --agent",
    ),
    Operation::discovered(
        "launch.mode",
        "Set the agent execution mode for the session",
        "agy --help · --mode",
    ),
    Operation::discovered(
        "launch.add-dir",
        "Add a directory to the workspace",
        "agy --help · --add-dir",
    ),
    Operation::discovered(
        "launch.project",
        "Select a project by ID or name for the current CLI session",
        "agy --help · --project",
    ),
    Operation::discovered(
        "launch.new-project",
        "Create a new project for the session",
        "agy --help · --new-project",
    ),
    Operation::discovered(
        "launch.dangerously-skip-permissions",
        "Auto-approve all tool permission requests without prompting",
        "agy --help · --dangerously-skip-permissions",
    ),
    Operation::discovered(
        "launch.sandbox",
        "Run in a sandbox with terminal restrictions enabled",
        "agy --help · --sandbox",
    ),
    Operation::discovered(
        "launch.settings",
        "Apply ephemeral session-only settings from inline JSON or a file path",
        "agy --help · --settings",
    ),
    Operation::discovered(
        "launch.log-file",
        "Override the CLI log file path",
        "agy --help · --log-file",
    ),
    Operation::discovered(
        "launch.remote-agent",
        "Run the session's conversations using remote agents",
        "agy --help · --remote-agent",
    ),
    Operation::discovered(
        "launch.remote-control",
        "Create a remote connection for the CLI session on startup",
        "agy --help · --remote-control",
    ),
];
