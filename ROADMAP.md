# Coverage roadmap

Aim for complete coverage of every independently accessible native harness interface at its pinned revision. Priority determines the order of work.

## Priorities

| Priority | Scope |
|---|---|
| High | Structured protocols, SDKs, lifecycle hooks and runtime state. |
| Medium | CLI operations and parameters, configuration, extensions and persisted state. |
| Exploratory | Undocumented protocols and runtime instrumentation for gaps in provider interfaces. |
| Deferred | Terminal interaction and cosmetic configuration. |

## Targets

- Expose every programmatically accessible operation and parameter on each native interface.
- Observe every lifecycle event and expose every supported response.
- Verify every native binding through [conformance checks](conformance).
- Test every [derived binding](tests/bindings) and verify [cleanup](cleanup) for every binding.

## Boundaries

Keep terminal-only interactions in the [inventory](inventory). Exclude simulated terminal input and screen scraping from active targets.
An operation available through a terminal remains in scope through any independently callable interface.

Model-exclusive operations enter scope when the harness exposes them to external callers.

The [coverage report](tools/surface.py) measures native bindings against the known non-TUI inventory by harness and interface.
