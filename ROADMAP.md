# Coverage roadmap

## Supported versions

| Harness | CLI | Agent SDK | Platform |
|---|---|---|---|
| [Antigravity](catalog/dependencies.csv) | =1.5.31 | — | darwin-arm64 |
| [Claude Code](catalog/dependencies.csv) | =2.1.332 | =0.3.332 | darwin-arm64 |
| [Codex](catalog/dependencies.csv) | =0.179.0 | — | darwin-arm64 |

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

### Coverage and verification

- Cover every non-TUI [member](catalog/members.csv) of each supported harness.
- Include terminal commands wherever the harness also exposes a programmatic interface.
- Enforce the applicable [invariants](SPEC.md#invariants) for every binding.
- Check [transparency and cleanup](SPEC.md#checked-behaviors) for every binding and record the outcomes.

## Native implementation reuse

| Level | Scope | Status |
|---|---|---|
| 1. Remove duplication | Identify repeated native operations and share their implementation where semantics match. | Initial pass complete |
| 2. Separate native access | Route every binding through its harness’s native interface layer. | Proposed |
| 3. Enforce one-to-one correspondence | Require a distinct Rust implementation for every catalog member, including parameters, events and fields. | Open question |
