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
`instance list --project DIR` lists same-user macOS processes by exact working directory. A null terminal identifies a headless process. Process discovery provides no ACP attachment handle.
Session and turn commands use a disposable ACP connection and a canonical `--project` directory. Empty sessions may disappear when the connection closes.
`turn start` submits to a fresh session or resumes a saved `--session`. Its `--model` family, `--effort` and `--mode` take effect on that connection. SIGINT requests cancellation.
`turn events` submits a prompt and streams session, turn and context events. `--tools` adds tool calls and `--close` requests session closure after completion.
`session load` returns conversation text and replayed tool metadata. Live and replayed tool records share call IDs.
`hooks create --project DIR` creates a new `.agents/hooks.json` with executable handlers. Existing files are preserved. A `--pre-invocation` handler can inject steps before a follow-up model call.
`permission prompt` and `question prompt` accept one JSON reply on stdin after the matching request. Replies echo `session_id`, `request_id` and `tool_call_id` with their original types.
Permission replies include a `decision` such as `reject_once`. Question replies include a `content` object mapping form fields to string values from the emitted schema.
`usage` and authenticated ACP commands require an existing AGY login.
The verifier's `--agy-account` option creates conversations and consumes model quota. `--agy-child` adds a single Hydrogen child.

#### Subagents

`subagent list --brain DIR --parent ID` reads the parent’s direct child registry. The standard brain directory is `~/.gemini/antigravity-cli/brain`.
`subagent activity --brain DIR --parent ID --child ID` returns the latest recorded step metadata for a registered child. `--limit` defaults to 20.
`subagent events --root ID` accepts one native hook JSON object per line on stdin and emits matching descendant events as NDJSON.
Handlers for `SessionStart`, `PreInvocation`, `PostInvocation` and `Stop` supply lifecycle records.
An idle child can retain registry state `SUBAGENT_STATE_ALIVE` while its `Stop` event reports `fully_idle`.

## Design

[Architecture](ARCHITECTURE.md) · [Harness maintenance](MAINTENANCE.md) · [Coverage accounting](MAINTENANCE.md#coverage)
