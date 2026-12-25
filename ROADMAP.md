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

| Harness | Open questions |
|---|---|
| Codex | Can a dedicated App Server preserve native tools, authentication, settings and history during external steering? Can a peer trigger temporary hooks after the launching client exits? |
| Claude Code | After interactive resume, does the first model request include `SessionStart` context? Which live controls can the original terminal expose without the Bun inspector? |
| Antigravity | Can temporary hooks run on launch and resume without project writes? Can an external caller steer a turn in the running terminal client? |

- Resolve live targets by project or process and distinguish accessible endpoints from saved conversation IDs.
- Support every native subagent and child session operation, including cancellation of one Antigravity child while its parent and siblings continue.

### Coverage and verification

- Cover every non-TUI [member](catalog/members.csv), including terminal commands with programmatic interfaces.
- Expand transparency coverage first for launch controls, resumption and live intervention.

## Open design questions

- Should every binding go through its harness’s native interface layer?
- Should every native member have its own Rust implementation, including parameters, events and fields?
