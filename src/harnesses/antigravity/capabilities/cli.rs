use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "account.login",
        "Sign in to an Antigravity account via browser OAuth or --no-browser authorization code",
        "agy login --help",
    ),
    Operation::discovered(
        "account.login.status",
        "Check current authentication status read-only (exit 0 if signed in, 1 otherwise)",
        "agy login --help · --status",
    ),
    Operation::discovered(
        "account.logout",
        "Sign out and clear saved CLI credentials",
        "agy logout --help",
    ),
    Operation::discovered(
        "cli.changelog",
        "Show CLI changelog and release notes",
        "agy changelog --help",
    ),
    Operation::discovered(
        "cli.install",
        "Configure environment PATH and shell profile settings (--dir, --skip-aliases, --skip-path)",
        "agy install --help",
    ),
    Operation::discovered(
        "cli.update",
        "Check for and apply CLI updates",
        "agy --help · update",
    ),
    Operation::discovered(
        "cli.help",
        "Show general or subcommand help",
        "agy --help · help",
    ),
];
