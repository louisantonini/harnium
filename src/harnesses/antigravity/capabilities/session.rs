use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "session.conversations.list",
        "List saved conversations and disk usage with optional limit and sort order",
        "agy conversations list --help",
    ),
    Operation::discovered(
        "session.conversations.clean",
        "Delete old or specific saved conversations matching age, size and retention filters",
        "agy conversations clean --help",
    ),
    Operation::discovered(
        "session.conversations.clean.preview",
        "Preview saved conversations matched for deletion without modifying disk",
        "agy conversations clean --help · --dry-run",
    ),
    Operation::discovered(
        "session.conversations.compact",
        "Shrink idle conversations while keeping pre-compact originals as backups",
        "agy conversations compact --help",
    ),
    Operation::discovered(
        "session.conversations.compact.preview",
        "Preview idle conversations matched for compaction without modifying disk",
        "agy conversations compact --help · --dry-run",
    ),
    Operation::discovered(
        "session.conversations.compact.undo",
        "Restore saved conversations from their pre-compact backups",
        "agy conversations compact --help · --undo",
    ),
    Operation::discovered(
        "session.conversations.compact.delete-backups",
        "Delete all or selected pre-compact conversation backups",
        "agy conversations compact --help · --delete-backups",
    ),
    Operation::discovered(
        "session.continue",
        "Continue the most recent conversation",
        "agy --help · --continue / -c",
    ),
    Operation::discovered(
        "session.resume",
        "Resume a previous conversation by ID",
        "agy --help · --conversation / --resume / -r",
    ),
    Operation::discovered(
        "session.project.select",
        "Select a local or remote project by ID or name for the current CLI session",
        "agy --help · --project",
    ),
    Operation::discovered(
        "session.project.create",
        "Create a new project for the current CLI session",
        "agy --help · --new-project",
    ),
    Operation::discovered(
        "session.remote-agent",
        "Run the session's conversations using remote agents in a named or default remote project",
        "agy --help · --remote-agent",
    ),
    Operation::discovered(
        "session.remote-control.start",
        "Register and start the boot-scoped remote-control daemon with an optional instance name",
        "agy remote-control start --help",
    ),
    Operation::discovered(
        "session.remote-control.start.login-scoped",
        "Register and start the remote-control daemon scoped to the current login session",
        "agy remote-control start --help · --session",
    ),
    Operation::discovered(
        "session.remote-control.status",
        "Show the remote-control daemon status",
        "agy remote-control status --help",
    ),
    Operation::discovered(
        "session.remote-control.stop",
        "Stop and unregister the remote-control daemon",
        "agy remote-control stop --help",
    ),
    Operation::discovered(
        "session.remote-control.session",
        "Create a remote connection for the CLI session on startup",
        "agy --help · --remote-control",
    ),
    Operation::discovered(
        "session.mic-serve",
        "Serve this machine's microphone over a local listen address to a CLI on another host",
        "agy mic-serve --help",
    ),
];
