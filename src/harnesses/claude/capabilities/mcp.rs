use crate::core::Operation;

#[rustfmt::skip]
pub const INVENTORY:&[Operation]=&[
    Operation::discovered(
        "cli.mcp.add",
        "Register a named MCP server from a command, URL or JSON definition",
        "claude mcp add --help · claude mcp add-json --help",
    ),
    Operation::discovered(
        "cli.mcp.import",
        "Import MCP servers from Claude Desktop",
        "claude mcp add-from-claude-desktop --help",
    ),
    Operation::discovered(
        "cli.mcp.get",
        "Show configuration including possible secrets and health-check enabled approved servers by running their commands or contacting endpoints",
        "claude mcp get --help",
    ),
    Operation::discovered(
        "cli.mcp.list",
        "List configured MCP servers and check health where approved",
        "claude mcp list --help",
    ),
    Operation::discovered(
        "cli.mcp.login",
        "Authenticate to an MCP server or connector",
        "claude mcp login --help",
    ),
    Operation::discovered(
        "cli.mcp.logout",
        "Clear saved OAuth credentials for an MCP server",
        "claude mcp logout --help",
    ),
    Operation::discovered(
        "cli.mcp.remove",
        "Remove a named MCP server from a configuration scope",
        "claude mcp remove --help",
    ),
    Operation::discovered(
        "cli.mcp.reset-project-choices",
        "Reset project MCP approval and rejection decisions",
        "claude mcp reset-project-choices --help",
    ),
    Operation::discovered(
        "cli.mcp.serve",
        "Run Claude Code as an MCP server",
        "claude mcp serve --help",
    ),
    Operation::discovered(
        "cli.mcp.load",
        "Load session MCP definitions with optional isolation from other sources",
        "claude --help · --mcp-config --strict-mcp-config",
    ),
    Operation::discovered(
        "interactive.command.mcp",
        "Manage MCP servers in the current session",
        "/mcp",
    ),
    query!("mcp.status",mcpServerStatus,"Inspect configured MCP servers and their connection state"),
    query!("mcp.reconnect",reconnectMcpServer,"Reconnect one MCP server by name"),
    query!("mcp.toggle",toggleMcpServer,"Enable or disable a named MCP server"),
    query!("mcp.read-resource",readMcpResource,"Read a UI resource from a connected MCP Apps server"),
    query!("mcp.replace",setMcpServers,"Replace the dynamic MCP server set"),
];
