# Coverage roadmap

## Pinned versions

| Harness | CLI | Agent SDK | Platform |
|---|---|---|---|
| [Antigravity](catalog/antigravity/target.json) | 1.5.31 | — | darwin-arm64 |
| [Claude Code](catalog/claude/target.json) | 2.1.332 | 0.3.332 | darwin-arm64 |
| [Codex](catalog/codex/target.json) | 0.179.0 | — | darwin-arm64 |

## Priorities

| Priority | Scope |
|---|---|
| High | Structured protocols, SDKs, lifecycle hooks and runtime state. |
| Medium | CLI operations and parameters, configuration, extensions and persisted state. |
| Exploratory | Undocumented protocols and runtime instrumentation for gaps in provider interfaces. |
| Deferred | Terminal automation and cosmetic configuration. |

## Targets

### Interactive sessions

- Observe lifecycle events and steer active turns in the original client, including after resumption.
- Support every operation the harness offers for subagents and child sessions.
  - Cancel one Antigravity child while its parent and siblings continue running.
- Find attachable sessions, their endpoints and conversation IDs by project or process where supported.

### Binding implementation

- Share each native operation’s implementation across [native and derived bindings](SPEC.md#interfaces-bindings-and-receipts).

### Coverage and verification

- Cover every non-TUI operation, parameter, lifecycle event and supported response at each pinned revision.
- Include terminal commands wherever the harness also exposes a programmatic interface.
- Verify every binding against its [applicable requirements](SPEC.md#verification).
