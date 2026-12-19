# harnctl

A CLI for controlling coding agent harnesses.

Provide complete, verified coverage of the [capabilities](ARCHITECTURE.md#vocabulary) of each supported harness.

Prefer provider-supported interfaces. Use custom instrumentation only where they cannot meet the operation contract for the target instance.

## Responsibilities

1. Launch harnesses with their native interactive interfaces.
2. Discover running instances and their available capabilities.
3. Inspect and control individual instances.
4. Expose lifecycle events for observation and interception.

## Interface

`harnctl --help` lists harnesses. `harnctl <harness> --help` lists command paths.
`harnctl <harness> capabilities` reports contracts, compatibility and verification scope.
`harnctl <harness> --trace COMMAND` emits selection and outcome metadata on standard error. `--trace=PATH` appends the same records to an existing file.

### Claude Code

`session discover` lists live interactive sessions from the Claude sessions registry. `--project` scopes discovery to one directory.
Live debugger commands require an explicitly launched private inspector socket. Access to the socket grants debugger control.
`turn steer` submits plain text for the next model step of an active local turn with an empty draft. Use `--generation` to guard against a turn change.
Acceptance confirms admission. Delivery depends on the turn reaching another model step.
`account usage` reads plan windows through the headless Claude usage request. It requires no inspector or model turn.
Persisted session commands require Node and an explicit `--sdk` directory containing the [pinned Agent SDK](src/harnesses/claude/interfaces/session.mjs).

### Codex

`exec --instructions TEXT` sets base instructions. If Codex has a configured instructions file, use `--instructions-file FILE` to override it.
`instance list` discovers same-user processes on macOS by project, Codex home or socket. The result distinguishes process visibility from daemon access.
`session loaded` targets an existing App Server daemon by `--socket` or resolves its standard control socket under an explicit `--codex-home`.
Live turn operations require the daemon socket and a loaded thread ID. The idle guard for `turn start` is a preflight check. Codex may steer a turn that starts concurrently.
`turn events` joins an already-loaded thread through `thread/resume` for a bounded observation window.
`turn events stream` follows a specified active turn as NDJSON. `session model` changes the loaded thread’s model for subsequent turns.
`user-input` and `approval` commands require `--attach`. Replies require the pending request ID and payload digest. Numeric string IDs use JSON quotes.
Approval decisions are single-use. A dispatched reply reports `resolved` when the matching resolution event arrives.

### Antigravity

`harnctl antigravity launch` starts the native TUI. `harnctl antigravity acp` hands stdio to the native ACP server.
`instance list --project DIR` lists same-user macOS terminal process candidates by exact working directory. Terminal candidates provide no ACP attachment handle.
Session and turn commands use a disposable ACP connection and a canonical `--project` directory. Empty sessions may disappear when the connection closes.
`turn start` submits to a fresh session or resumes a saved `--session` in the project. Tool permission requests fail closed.
`usage` and authenticated ACP commands require an existing AGY login. The verifier's `--agy-account` option creates conversations and consumes model quota.

## Design

[Architecture](ARCHITECTURE.md) · [Harness maintenance](MAINTENANCE.md) · [Coverage accounting](MAINTENANCE.md#coverage)
