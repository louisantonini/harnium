use crate::core::Binding;

pub const INVENTORY: &[Binding] = &[
    Binding::discovered(
        "cli",
        "account.login",
        "Sign in to an Antigravity account via browser OAuth or --no-browser authorization code",
        "agy login --help",
    ),
    Binding::discovered(
        "cli",
        "account.login.status",
        "Check current authentication status read-only (exit 0 if signed in, 1 otherwise)",
        "agy login --help · --status",
    ),
    Binding::discovered(
        "cli",
        "account.logout",
        "Sign out and clear saved CLI credentials",
        "agy logout --help",
    ),
    Binding::discovered(
        "cli",
        "cli.changelog",
        "Show CLI changelog and release notes",
        "agy changelog --help",
    ),
    Binding::discovered(
        "cli",
        "cli.install",
        "Configure environment PATH and shell profile settings (--dir, --skip-aliases, --skip-path)",
        "agy install --help",
    ),
    Binding::discovered(
        "cli",
        "cli.update",
        "Check for and apply CLI updates",
        "agy --help · update",
    ),
    Binding::discovered(
        "cli",
        "cli.help",
        "Show general or subcommand help",
        "agy --help · help",
    ),
];
