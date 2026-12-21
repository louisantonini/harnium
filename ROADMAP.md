# Coverage roadmap

Aim for complete coverage of every independently accessible native harness interface at its pinned revision. Priority determines the order of work.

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
| Deferred | Terminal interaction and cosmetic configuration. |

## Targets

- Support every interaction each harness allows with its subagents and child sessions.
  - Cancel a running Antigravity child independently while its parent and siblings continue.
- Reduce manual setup and target selection for live sessions across harnesses. See [Working with live sessions](README.md#working-with-live-sessions).
- Share the Rust functions that perform native operations between native and derived bindings.
- Expose every programmatically accessible operation and parameter on each native interface.
- Observe every lifecycle event and expose every supported response.
- Verify every native binding through [conformance checks](conformance).
- Test every [derived binding](tests/bindings) and verify [cleanup](cleanup) for every binding.

## Boundaries

Keep terminal-only interactions in the [catalog](catalog). Exclude simulated terminal input and screen scraping from active targets.
An operation available through a terminal remains in scope through any independently callable interface.

Model-exclusive operations enter scope when the harness exposes them to external callers.

The [coverage report](tools/surface.py) measures native bindings against the non-TUI [native catalog](catalog) by harness and interface.
