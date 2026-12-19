use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    Operation::discovered(
        "extensions.plugin.list",
        "List installed plugins in human-readable or JSON format",
        "agy 1.5.31 · agy plugin list [--json] · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.import",
        "Import plugins from Gemini or Claude",
        "agy 1.5.31 · agy plugin import [source] · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.install",
        "Install a plugin from a directory or marketplace target (plugin[@marketplace])",
        "agy 1.5.31 · agy plugin install <target> · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.uninstall",
        "Uninstall an installed plugin",
        "agy 1.5.31 · agy plugin uninstall <name> · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.enable",
        "Enable an installed plugin",
        "agy 1.5.31 · agy plugin enable <name> · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.disable",
        "Disable an installed plugin",
        "agy 1.5.31 · agy plugin disable <name> · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.validate",
        "Validate a plugin manifest and files or marketplace catalog with optional strict and JSON output",
        "agy 1.5.31 · agy plugin validate --help · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.plugin.link",
        "Generate a link to a marketplace target",
        "agy 1.5.31 · agy plugin link <mp> <target> · agy plugin --help · agy plugins --help",
    ),
    Operation::discovered(
        "extensions.mcp.add",
        "Add or update a named stdio or HTTP MCP server configuration with optional environment variables and HTTP headers",
        "agy 1.5.31 · agy mcp add --help",
    ),
    Operation::discovered(
        "extensions.mcp.remove",
        "Remove a configured MCP server by name",
        "agy 1.5.31 · agy mcp remove --help",
    ),
    Operation::discovered(
        "extensions.mcp.list",
        "List all configured MCP servers",
        "agy 1.5.31 · agy mcp list --help",
    ),
    Operation::discovered(
        "extensions.mcp.enable",
        "Enable a configured MCP server by name",
        "agy 1.5.31 · agy mcp enable --help",
    ),
    Operation::discovered(
        "extensions.mcp.disable",
        "Disable a configured MCP server by name",
        "agy 1.5.31 · agy mcp disable --help",
    ),
    Operation::discovered(
        "extensions.agent.list",
        "List available agents",
        "agy 1.5.31 · agy agent --help · agy agents --help",
    ),
];
