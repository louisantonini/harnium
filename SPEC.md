# Harnium specification

## Catalog

### Members and bindings

- A [member](catalog/members.csv) is a contract exposed by a harness. A callable member is an operation.
- **If Harnium disappeared, would this contract still be identifiable in the harness?**
- Record each member once, with its native name, source and description, independently of `harnctl` syntax.
- A [binding](catalog/bindings.csv) is a contract exposed by Harnium. A binding whose key matches a member key exactly is native. Every other binding is derived.
- Each optional control on CLI launch, print, streaming print and exec has its own parameter binding. Exclude the prompt and native arguments forwarded after `--`.

### Keys

- Use unique dotted keys. Member and binding keys start with `harness.interface.`. Dependency keys start with `harness.`.
- Each segment scopes the next. The [hierarchy](catalog/schema.sql) derives parent keys by removing the final segment.
- A prefix counts as a member only when it has its own row in `members.csv`.

### Prerequisites

- A binding may require one value per [property](catalog/properties.csv) of a shared target.
- [Prerequisites](catalog/prerequisites.csv) constrain the target created by a launch control or used by a live operation.
- Declare only unconditional constraints. Exclude transient state, optional passthrough choices and private subprocesses used for independent reads.
- Each parameter binding includes its command’s constraints and any additional constraints imposed by that parameter. Dotted prefixes imply no inheritance.
- Assess every binding. Omit properties with no fixed value. Recheck constraints against the implementation when a binding or supported version changes.
- The `binding_conflicts` view lists each pair requiring different values of the same property once per conflict, ordered by binding key. An empty result leaves compatibility unproven.

### Coverage

- A binding earns coverage only for the contract it exposes, regardless of which operations it uses.
- The `coverage` and `interface_coverage` views measure the share of non-TUI members with bindings and count derived bindings separately.
- [Transparency and cleanup](#checked-behaviors) outcomes do not affect coverage.

## Invariants

Violating an applicable invariant is a defect regardless of test coverage.

### Library and CLI

- The [`harnctl` CLI](src/cli) is a client of the [`harnium` Rust library](src/lib.rs). The library must compile without the CLI module.
- A Rust caller supplies [inputs and streams](src/core/execution.rs) directly to [Harness::execute](src/harnesses/mod.rs).
- Command bindings must run without CLI arguments, parser state or terminal capture.
- [Contracts](src/core/contract.rs) define command paths, input constraints, effects and response shapes. CLI parsing and Rust validation use the same input declarations.
- Derive dispatch, help and shell completions from the same binding and parser declarations.
- Document every command, input and validation constraint in help. Generate help and completions without invoking a harness.
- The CLI parses arguments, formats results and traces, replaces its process on handoff and sets the exit status.

### Bindings

- Keep independently callable [native interfaces](src/harnesses) separately addressable.
- Bindings must not invoke other bindings.
- Bindings that share a native operation must reuse its implementation. Parameter bindings share their command’s implementation.
- Reject invalid inputs and bindings from another harness before invoking the target.
- Return data without a CLI envelope. Send native bytes and structured events to the caller’s respective sinks.
- Optional execution traces identify the harness, interface, binding and exercised controls.

### Execution

- Callers own policy, target selection, coordination and persistent application state.
- Each invocation must work without state retained by Harnium from previous invocations.
- Keep inspection read-only.
- Make targets and persistent effects explicit.
- Run persistent processes only when the interface requires them.
- Use custom instrumentation only for gaps in provider interfaces, with an explicit target, explicit lifetime and temporary setup.
- Callers of supervised operations supply the supervisor executable and any output descriptor to monitor.

### Interactive sessions

- For native handoff, return a prepared command. The caller decides whether to execute it. The original interactive client receives direct access to the caller’s terminal.
- Resumption continues a saved conversation in a new client process.
- Attachment connects to a running client or daemon.

### Fidelity

**Can callers reconstruct the native result without querying the harness again?**

- Native bindings must preserve source identity, records, fields, ordering, multiplicity, identifiers, relationships, pagination, truncation and completion or error semantics.
- Each reduction must be explicit, verifiable and required by a caller-selected filter, sensitive-data protection or a resource limit.
- Exclude credentials, secrets, hidden reasoning and private prompt dumps while preserving harness access protections.
- The result must identify any unavoidable omissions or changes in meaning.

### Compatibility

- Declare one Cargo version requirement per independently distributed CLI or SDK in [dependencies](catalog/dependencies.csv), alongside any artifact digest and CLI verification platform.
- Read requirements and digests at build time. Execution must work without catalog files or verification tools.
- Apply the same requirement across all bindings that use the dependency.
- Production and verification use the same evaluator against the actual executable, package or connected process.
- Enforce any declared artifact digest before loading the dependency.

## Verification

### Contract checks

- [Catalog checks](src/cli/catalog.rs) require identical binding keys in the catalog and Rust within each harness and interface.
- [Direct execution tests](tests/library.rs) invoke the library from a separate Rust crate without CLI arguments or terminal capture.
- [Conformance](verification/conformance) checks native [fidelity](#fidelity) and counts observed events separately from bindings.
- [Derived binding checks](verification/bindings) must exercise every derived binding.
- Conformance and derived binding results reflect the selected checks.

### Checked behaviors

| Behavior | When to check | Question |
|---|---|---|
| [Transparency](verification/transparency) | During execution | Does Harnium change native behavior beyond the requested effects? |
| [Cleanup](verification/cleanup) | After completion, disconnect or abnormal termination | Does any unintended residue remain? |

- Check each binding and parameter independently. An observed change is a defect if it violates an invariant.
- For interactive sessions, check the original client and concurrent sessions through handoff and until temporary controls expire.

### Evidence

- Shared checks earn credit only for bindings and behaviors explicitly exercised in the tested interface and execution mode.
- Setup calls earn no credit across interfaces.
- Distinguish context offered, delivered to the model and explicitly used. Marker recovery provides indirect evidence of delivery.

### Transparency and cleanup results

| Run outcome | Condition |
|---|---|
| `failing` | Any applicable check failed. Diagnose the cause before attributing failure to the binding. |
| `verified` | At least one check applies and all applicable checks passed in the same run. |
| `unknown` | All other cases, including missing, skipped or incomplete checks. |

- New bindings start with both outcomes `unknown`.
- On `--run`, each suite updates only its own catalog column. Only `verified` or `failing` replaces a previous outcome.
- The catalog retains the last known outcome across binding and harness version changes.
