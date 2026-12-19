use crate::core::Operation;

#[rustfmt::skip]
pub const INVENTORY:&[Operation]=&[
    Operation::discovered(
        "cli.auth.login",
        "Sign in to Claude",
        "claude auth login --help · /login",
    ),
    Operation::discovered(
        "cli.auth.logout",
        "Sign out of the current account",
        "claude auth logout --help · /logout",
    ),
    Operation::discovered(
        "cli.auth.status",
        "Report authentication status",
        "claude auth status --help",
    ),
    Operation::discovered(
        "cli.doctor",
        "Inspect installation and settings health",
        "claude doctor --help",
    ),
    Operation::discovered(
        "cli.gateway",
        "Run the enterprise authentication and telemetry gateway",
        "claude gateway --help",
    ),
    Operation::discovered(
        "cli.import",
        "Import configuration from another coding agent",
        "claude import --help · /import",
    ),
    Operation::discovered(
        "cli.import.preview",
        "Preview a configuration import",
        "claude import --help · --dry-run",
    ),
    Operation::discovered(
        "cli.install",
        "Install a selected native build",
        "claude install --help · /install",
    ),
    Operation::discovered(
        "cli.update",
        "Check for updates and apply an available update",
        "claude update --help",
    ),
    Operation::discovered(
        "cli.setup-token",
        "Set up a long-lived subscription token",
        "claude setup-token --help",
    ),
    Operation::discovered(
        "cli.purge",
        "Delete local Claude data for selected projects",
        "claude purge --help",
    ),
    Operation::discovered(
        "cli.purge.preview",
        "Preview deletion of local project data",
        "claude purge --help · --dry-run",
    ),
    Operation::discovered(
        "cli.ultrareview",
        "Request cloud review of a branch or pull request",
        "claude ultrareview --help · /ultrareview",
    ),
    query!("skills.list",supportedCommands,"List available session skills and slash commands"),
    query!("skills.reload",reloadSkills,"Refresh available skills from disk","/reload-skills"),
    query!("styles.reload",reloadOutputStyles,"Refresh available output styles"),
    query!("account.info",accountInfo,"Read account information for the running query"),
];
