# Coverage roadmap

## Priorities

| Priority | Scope |
|---|---|
| High | Structured protocols, SDKs, lifecycle hooks and runtime state. |
| Medium | CLI operations and parameters, configuration, extensions and persisted state. |
| Exploratory | Undocumented protocols and runtime instrumentation. |
| Deferred | Terminal automation and cosmetic configuration. |

## Targets

### Interactive sessions

Observe lifecycle events, inject temporary context and steer live turns together in the original client, including after resumption.

| Harness | Next target |
|---|---|
| Codex | Preserve native tools and external steering with temporary hooks. Check settings, authentication, history and shutdown on a dedicated local App Server. |
| Claude Code | Verify hook delivery and inspector steering after interactive resume. Prevent child processes from inheriting the parent’s inspector socket. |
| Antigravity | Check temporary hooks on launch and resume without project writes. Establish whether an external caller can steer an active terminal turn. |

- Verify that Codex hooks deliver context on the first turn after a fork.
- Resolve live targets by project or process and distinguish accessible endpoints from saved conversation IDs.
- Support every native subagent and child session operation, including cancellation of one Antigravity child while its parent and siblings continue.

### Coverage and verification

- Cover every non-TUI [member](catalog/members.csv), including terminal commands with programmatic interfaces.
- Expand transparency coverage first for launch controls, resumption and live intervention.
- Complete the remaining [cleanup checks](catalog/bindings.csv) for the Claude Code inspector, Claude Code print controls and Codex exec controls.

## Open design questions

- Should every binding go through its harness’s native interface layer?
- Should every native member have its own Rust implementation, including parameters, events and fields?
