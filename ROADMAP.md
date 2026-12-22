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

- Observe lifecycle events and steer active turns in fresh and resumed interactive sessions with native terminal interaction intact.
- Expose every harness-supported subagent and child-session operation, including cancelling an Antigravity child independently with parent and siblings continuing.
- Discover attachable live sessions, endpoints, and conversation targets from project or process selectors where harness interfaces allow it.
- Share native operation implementations between native and derived bindings.
- Expose every non-TUI native operation, parameter, lifecycle event, and supported response at each pinned revision.
- Expose terminal-accessible operations through independent programmatic interfaces.
- Verify every native binding in [conformance](verification/conformance), every derived binding in [bindings](verification/bindings), and [cleanup](verification/cleanup) for every binding.
