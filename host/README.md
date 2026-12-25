# Harnium Host

Harnium Host runs shells and coding agents under a macOS or Linux user account.

[Cargo manifest](Cargo.toml) · [Rust tests](src/tests.rs) · [Node.js 22+ integration tests](../test) · [MIT licence](../LICENSE)

## Installation

The [source installer](../install-host.sh) builds the host and its private copy of `harnctl` from the same [checkout](../README.md).
The account commands are `~/.local/bin/harnium` and `~/.local/bin/harnium-host`.

| Command at repository root | Service |
| --- | --- |
| `./install-host.sh` | Starts a launchd user agent on macOS or a systemd user service on Linux |
| `./install-host.sh --no-service` | Foreground operation with `~/.local/bin/harnium serve` |

## CLI

Service commands run outside Harnium. Stopping the host interrupts active turns and discards unsent input. Binary updates take effect on restart.

| Command | Purpose |
| --- | --- |
| `harnium status` | Host process, active session count and Supervisor |
| `harnium doctor` | Local checks and native client compatibility |
| `harnium access` | Account, addresses, local port 22 and Tailscale name |
| `harnium start`, `stop`, `restart` | User service lifecycle and conversation recovery |
| `harnium install` | Install the current build with its adjacent `harnctl` |
| `harnium update DIRECTORY` | Replace installed binaries from a trusted local directory containing `harnium-host` and `harnctl` |
| `harnium uninstall` | Remove the user service and host binaries, keeping workspace data |

## Configuration

[Supported dependency versions](../catalog/dependencies.csv)

| Setting | Value |
| --- | --- |
| `PATH` | Harness executable search path |
| `HARNCTL` | Absolute CLI path. Defaults to the adjacent executable. Debug hosts also search the local debug build. |
| `CLAUDE_BIN_DIR` | Claude Code executable directory. Default is `~/.local/bin`. |
| `CLAUDE_SDK` | Claude Agent SDK directory for history access with Node.js. Default is `~/.local/node_modules/@anthropic-ai/claude-agent-sdk`. |

## Connections

The host listens on a private Unix socket. SSH clients run `~/.local/bin/harnium-host connect` without a PTY under the target account.
The [protocol](src/transport.rs) uses newline-delimited JSON. Clients open with `{"op":"hello","protocolVersion":1}`.
The host returns its `protocolVersion` with the workspace on a match or with an error before closing the connection on a mismatch. Operator requests require local access.

[Workspace requests](src/main.rs) · [SSH and restart tests](../test/native.test.mjs) · [Terminal sessions](../test/terminals.test.mjs)
