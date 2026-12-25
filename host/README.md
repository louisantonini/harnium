# Harnium Host

Harnium Host runs shells and coding agents under a macOS or Linux user account.

[Cargo manifest](Cargo.toml) · [Rust tests](src/tests.rs) · [Node.js 22+ integration tests](../test) · [MIT licence](../LICENSE)

## Installation

[Release archives](https://github.com/louisantonini/harnium/releases/latest) contain `harnium-host`, `harnctl`, the MIT licence and third-party notices. `SHA256SUMS` covers the compressed archives.
The host installer requires both executables in the same directory. The CLI `harnctl` also runs independently.

| Platform | Archive suffix |
| --- | --- |
| Apple silicon | `darwin-arm64.tar.gz` |
| Linux ARM64 | `linux-arm64.tar.gz` |
| Linux x86-64 | `linux-x86_64.tar.gz` |

The [source installer](../install-host.sh) builds the host and its private copy of `harnctl` from the same [checkout](../README.md).
The account commands are `~/.local/bin/harnium` and `~/.local/bin/harnium-host`.

| Extracted archive | Source checkout | Service |
| --- | --- | --- |
| `./harnium-host install` | `./install-host.sh` | Starts a launchd user agent on macOS or a systemd user service on Linux |
| `./harnium-host install --no-service` | `./install-host.sh --no-service` | Foreground operation with `~/.local/bin/harnium serve` |

## CLI

Service commands run outside Harnium. Stopping the host interrupts active turns and discards unsent input. Binary updates take effect on restart.

| Command | Purpose |
| --- | --- |
| `harnium whoami` | Host and current Harnium session as JSON |
| `harnium list` | Live sessions, names, directories and reported activity as JSON |
| `harnium --version`, `harnctl --version` | Executable version and source revision |
| `harnium status` | Running host build, protocol, active session count and Operator |
| `harnium doctor` | Running and installed host builds, local checks and native client compatibility |
| `harnium access` | Account, addresses, local port 22 and Tailscale name |
| `harnium start`, `stop`, `restart` | User service lifecycle and conversation recovery |
| `harnium install` | Install the current build with its adjacent `harnctl` |
| `harnium update DIRECTORY` | Replace installed binaries from a trusted local directory containing `harnium-host` and `harnctl` |
| `harnium uninstall` | Remove the user service and host binaries, keeping workspace data |

## Session discovery

Both JSON responses include `protocolVersion` and `build`. The host records the `harnctl` version at startup.

Host-launched processes inherit `HARNIUM_CLI`, `HARNIUM_SESSION_ID` and `HARNIUM_WORKSPACE`. Both discovery commands require a live session.
Codex and Claude Code receive discovery instructions through temporary session-start hooks. Shells receive the environment only.
Antigravity sessions load a temporary workspace skill on resume. New sessions first create an empty ACP conversation in the selected directory.
If ACP creation fails, ordinary Antigravity sessions open without the skill. The Operator requires its role instructions.
The Harnium Operator is a dedicated session for user-directed workspace actions. `harnium operator help` lists the local controls.
Session names and directories are workspace data. Harness conversation IDs and Harnium session IDs are independent.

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
