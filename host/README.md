# Harnium Host

Harnium Host runs shells and coding agents under a macOS or Linux user account. Sessions stay on the host when you disconnect or switch devices.

[Cargo manifest](Cargo.toml) · [Rust tests](src/tests.rs) · [Node.js 22+ integration tests](../test) · [MIT licence](../LICENSE)

## Installation

[Release archives](https://github.com/louisantonini/harnium/releases/latest) contain `harnium-host`, `harnctl`, the MIT licence and third-party notices. `SHA256SUMS` covers the compressed archives.
Starting with v0.1.8, both Apple silicon executables are Developer ID signed and notarized by Apple. The first launch needs internet access to verify the notarization ticket.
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

Service commands run outside Harnium. Stopping the host interrupts active turns and discards unsent input. Only explicit activation applies a staged update.

| Command | Purpose |
| --- | --- |
| `harnium whoami` | Host and current Harnium session as JSON |
| `harnium list` | Live sessions, names, directories and reported activity as JSON |
| `harnium --version`, `harnctl --version` | Executable version and source revision |
| `harnium status` | Running host build, protocol, active session count and Operator |
| `harnium doctor` | Running and installed host builds, local checks and native client compatibility |
| `harnium access [--json]` | Account, addresses, loopback TCP port 22 and Tailscale status. JSON includes the SSH bridge executable check. |
| `harnium start`, `stop`, `restart` | User service lifecycle and conversation recovery |
| `harnium install` | Install the pair on first use or stage it for an existing installation |
| `harnium update DIRECTORY` | Stage a matching `harnium-host` and `harnctl` from a trusted local directory |
| `harnium update --activate` | Select the staged pair and restart the service if running |
| `harnium rollback` | Select the previous pair and restart the service if running |
| `harnium uninstall` | Remove the user service and host binaries, keeping workspace data |

## Updates

Staging, activation and rollback require the target host and the managing executable to use the same protocol.
A protocol change requires a stopped service and the target release’s executable for staging and activation.
Run activation and rollback outside Harnium sessions. A foreground host must be stopped first. A stopped service stays stopped.
A running service verifies saved conversations before switching. Failed startup restores the previous pair and workspace. Incomplete session recovery is reported separately after startup.
`harnium status` includes the selected, staged and previous builds when present.
`harnium status --json` exposes release IDs. An ID passed to `harnium update --activate ID` or `harnium rollback ID` must match the corresponding release when the command acquires the management lock.

## Session discovery

Both JSON responses include `protocolVersion` and `build`. The host records the `harnctl` version at startup.

Host-launched processes inherit `HARNIUM_CLI`, `HARNIUM_SESSION_ID` and `HARNIUM_WORKSPACE`. Both discovery commands require a live session.
Codex and Claude Code receive discovery instructions through temporary session-start hooks. Shells receive the environment only.
Antigravity sessions load a temporary workspace skill on resume. New sessions first create an empty ACP conversation in the selected directory.
If ACP creation fails, ordinary Antigravity sessions open without the skill. The Operator requires its role instructions.
Session names and directories are workspace data. Harness conversation IDs and Harnium session IDs are independent.

## Operator

One shared harness session per workspace accepts user-directed actions. `harnium operator help` lists the controls.
`harnium operator guide [TOPIC]` returns the [host guide](src/operator-guide.txt), build, protocol and harness requirements. The alias `ssh` selects `connections`.
`harnium operator --session "$HARNIUM_SESSION_ID" guide [TOPIC]` includes the live session’s client guide.

Local and SSH clients can supply `clientGuide` on `operator` requests with action `start` or `replace`. The client acts with the host account’s authority.
The optional UTF-8 string contains up to 24 KiB of LF-delimited text. Each section starts with `# topic` followed by a newline and a nonempty body.
Topic names contain 1–48 lowercase ASCII letters, digits or hyphens. The name `ssh` is reserved. Matching host and client topics appear together.
The first paragraph of each section enters the harness instructions. The host retains the guide for the saved conversation. Replacement without a guide retains the current one.
The guide is visible to the harness and stored under the host account. It must contain no secrets.

## Configuration

[Supported dependency versions](../catalog/dependencies.csv)

| Setting | Value |
| --- | --- |
| `PATH` | Harness executable search path |
| `HARNCTL` | Absolute CLI path. Defaults to the adjacent executable. Debug hosts also search the local debug build. |
| `CLAUDE_BIN_DIR` | Claude Code executable directory. Default is `~/.local/bin`. |
| `CLAUDE_SDK` | Optional Claude Agent SDK directory for history access with Node.js. The built-in reader uses local Claude Code transcripts by default. |

## Connections

The host listens on a private Unix socket. SSH clients run `~/.local/bin/harnium-host connect` without a PTY under the target account.
The [protocol](src/transport.rs) uses newline-delimited JSON. Clients open with `{"op":"hello","protocolVersion":2}`.
The host returns its `protocolVersion` with the workspace on a match or with an error before closing the connection on a mismatch.
Operator lifecycle requests (`operator`) accept both connections. Workspace commands (`operatorCommand`) require local access.

[Workspace requests](src/main.rs) · [SSH and restart tests](../test/native.test.mjs) · [Terminal sessions](../test/terminals.test.mjs)
