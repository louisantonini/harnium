# harnctl specification

## Contracts and design

- Native handoff starts the original interactive client in the caller's terminal with composable controls.
- Native resumption continues a saved conversation in a new client process.
- Attachment connects to a running execution or daemon.
- harnctl owns its CLI and bindings.
- Harnesses own their native contracts.
- Callers own policy, target selection, multi-client coordination, and persistent application state.
- Keep invocations stateless.
- Keep inspection read-only.
- Make targets and persistent effects explicit.
- Run persistent processes only when the interface requires them.
- Expose overlapping interfaces separately.
- Prefer provider interfaces.
- Limit custom instrumentation to provider gaps with an explicit target, explicit lifetime, and temporary setup only.
- Keep native catalog data and verification tools outside the executable.
- Derive command dispatch, help output, discovery schemas, and shell completions from the same binding and parser declarations.
- Help and shell completion generation must not invoke target harnesses.

## Interfaces, bindings and receipts

- An interface groups operations under one contract.
- Built-in interfaces are `discovery` for binding schemas and `process` for host process inspection and control.
- A binding exposes an operation or command parameter, scoped by `(harness, interface, id)`.
- Parameter bindings inherit their parent command's implementation and declare independent catalog classification.
- Every command, parser input, and parameter binding must expose the same documentation and input constraints in help, validation, and discovery.
- Execution receipts identify the harness, interface, and binding.

## Catalog

```text
Harness (target.json)
└── Interface
    ├── Native entry (native/<interface>.json) → 0 or 1 binding
    └── Derived ID (derived.json)             → 1 binding

Either binding → implementation.mechanism + implementation.custom (true or false)
```

- **If harnctl disappeared, would this contract still be identifiable in the harness at the pinned revision?**
- Only harness-defined contracts passing that test belong in `native/<interface>.json`, including internal state and file formats.
- Native entries record operations, parameters, events, responses, authoritative sources, and distinct invocations at the pinned revision.
- `target.json` records harness revision and platform, and `source` locates the native contract with separately versioned artifact identifiers.
- Derived bindings provide operations absent from the harness or explicit conveniences over exposed native operations.
- Every implemented binding has one [catalog](catalog) declaration scoped by `(harness, interface, id)`.
- Catalog declarations alone set `native_member` (entry ID for native, `null` for derived).

## Invariants

| Invariant | Scope | Litmus test |
|---|---|---|
| <a id="fidelity"></a>**Fidelity** | Native result | Can callers reconstruct the result without querying the harness again? |
| <a id="transparency"></a>**Transparency** | All bindings during execution | Does harnctl change native behavior beyond the requested effects? |
| <a id="cleanup"></a>**Cleanup** | All bindings after completion, disconnect or abnormal termination | Does any unintended residue remain? |

- Native bindings preserve operation information and semantics with reversible representation changes.
- Preserve records, fields, ordering, multiplicity, identifiers, relationships, pagination, explicit truncation, and completion or error semantics.
- Keep overlapping native sources distinct.
- Deliberate narrowing requires explicit caller-selected filtering, sensitive-data protection, or necessary resource bounds, each explicit and verifiable.
- Sensitive-data protection excludes credentials, secrets, hidden reasoning, and private prompt dumps while preserving harness access protections.
- Disclose unavoidable information or semantic loss explicitly.
- Preserve the original interactive client and unrelated behavior in concurrent sessions.
- Transparency applies until temporary controls expire, including after terminal handoff.

## Compatibility and availability

- Builds and verification share one rolling CLI pin per harness in `target.json`, with separate pins for independent packages.
- Each interface declares a `compatibility` check of `cli` or `package` requiring the pinned revision, or `none` skipping revision checks.
- `version_match` compares the installed CLI with its pinned revision.
- Availability remains unknown when runtime prerequisites cannot be established.

## Verification

| Subject | Check |
|---|---|
| Catalog | [Catalog validation](tools/catalog.py) rejects unknown, duplicate, shadowed, or malformed declarations. |
| Native bindings | [Conformance](verification/conformance) checks [fidelity](#fidelity) at the pinned real harness. |
| Derived bindings | [Binding tests](verification/bindings) cover every derived ID. |
| Software | [Tests](tests) verify CLI contracts and tooling. |
| Residue | [Cleanup checks](verification/cleanup) verify native and derived bindings independently. |
| Transparency | [Transparency checks](verification/transparency) use matched direct and harnctl runs to check unrelated behavior during execution. |

- Verify each applicable invariant independently for every binding.
- Implementations and verification checks may be shared across bindings.
- A check earns credit only for the bindings and invariants it explicitly exercises and verifies.
- [Coverage](tools/surface.py) compares native bindings against the non-TUI native catalog by harness and interface, excluding derived bindings.
- Dependencies may use fixtures.
- Setup calls earn no credit across interfaces.
- Count observed events separately.
- Evidence applies only to the interface and execution mode exercised.
- A target passes when all selected checks pass in the current run, fails when any fail, and is unverified otherwise.

### Context

- Distinguish context offered, delivered to the model, and explicitly used.
- Marker recovery provides indirect evidence of delivery.
