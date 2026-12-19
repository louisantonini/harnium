mod available;
mod configure;
mod details;
mod list;
mod marketplaces;
mod prune;
mod tag;
mod validate;
use crate::core::Operation;

#[rustfmt::skip]
pub const INVENTORY:&[Operation]=&[
    configure::OPERATION,
    Operation::discovered(
        "cli.plugin.configure.save",
        "Save plugin configuration supplied on stdin",
        "claude plugin configure --help · --values-stdin",
    ),
    details::OPERATION,
    Operation::discovered(
        "cli.plugin.disable",
        "Disable selected plugins in a given scope",
        "claude plugin disable --help",
    ),
    Operation::discovered(
        "cli.plugin.enable",
        "Enable a plugin in a given scope",
        "claude plugin enable --help",
    ),
    Operation::discovered(
        "cli.plugin.eval",
        "Run a plugin evaluation suite and report scores",
        "claude plugin eval --help",
    ),
    Operation::discovered(
        "cli.plugin.eval.init",
        "Create an evaluation suite interactively or from a template",
        "claude plugin eval init --help",
    ),
    Operation::discovered(
        "cli.plugin.eval.publish",
        "Publish a plugin evaluation report",
        "claude plugin eval --help · --publish-report",
    ),
    Operation::discovered(
        "cli.plugin.init",
        "Scaffold a named plugin",
        "claude plugin init --help",
    ),
    Operation::discovered(
        "cli.plugin.install",
        "Install a plugin from a marketplace",
        "claude plugin install --help",
    ),
    list::OPERATION,
    available::OPERATION,
    Operation::discovered(
        "cli.plugin.prune",
        "Remove unneeded automatic dependencies",
        "claude plugin prune --help",
    ),
    prune::OPERATION,
    Operation::discovered(
        "cli.plugin.restore-set-aside",
        "Restore plugin options and secrets set aside after a source change",
        "claude plugin restore-set-aside --help",
    ),
    Operation::discovered(
        "cli.plugin.discard-set-aside",
        "Discard plugin options and secrets set aside after a source change",
        "claude plugin restore-set-aside --help · --discard",
    ),
    Operation::discovered(
        "cli.plugin.tag",
        "Validate the version and create a plugin release tag",
        "claude plugin tag --help",
    ),
    tag::OPERATION,
    Operation::discovered(
        "cli.plugin.tag.push",
        "Publish the plugin release tag to a Git remote",
        "claude plugin tag --help · --push",
    ),
    Operation::discovered(
        "cli.plugin.test",
        "Run tests for a mod directory",
        "claude plugin test --help",
    ),
    Operation::discovered(
        "cli.plugin.uninstall",
        "Uninstall a plugin with optional data retention and pruning",
        "claude plugin uninstall --help",
    ),
    Operation::discovered(
        "cli.plugin.update",
        "Update an installed plugin for the next launch",
        "claude plugin update --help",
    ),
    validate::OPERATION,
    Operation::discovered(
        "cli.plugin.marketplace.add",
        "Register a marketplace source",
        "claude plugin marketplace add --help",
    ),
    marketplaces::OPERATION,
    Operation::discovered(
        "cli.plugin.marketplace.remove",
        "Remove a registered marketplace",
        "claude plugin marketplace remove --help",
    ),
    Operation::discovered(
        "cli.plugin.marketplace.update",
        "Refresh selected marketplaces from their sources",
        "claude plugin marketplace update --help",
    ),
    Operation::discovered(
        "cli.plugin.load",
        "Load session plugins from directories, archives or URLs",
        "claude --help · --plugin-dir --plugin-url",
    ),
    Operation::discovered(
        "interactive.command.plugin",
        "Manage plugins and marketplaces interactively",
        "/plugin /plugins /marketplace",
    ),
    query!("plugins.reload",reloadPlugins,"Refresh plugins and their contributions to the session","/reload-plugins"),
];
