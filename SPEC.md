# Harnium specification

## Sources of truth

| Source | Defines |
|---|---|
| [Members](catalog/members.csv) | Contracts exposed by the harness |
| [Bindings](catalog/bindings.csv) | Contracts exposed by Harnium and last known property outcomes |
| [Dependencies](catalog/dependencies.csv) | Version requirements, artifact digests and CLI verification platforms |
| [Contracts](src/core/contract.rs) | Command paths, input constraints, effects and response shapes |
| [Harnesses](src/harnesses) | Binding implementations and native interfaces |
| [Verification suites](verification) | Expected behavior and the bindings each check exercises |

- Read dependency requirements and digests at build time. Execution must work without the catalog files or verification tools.
- Use the same input declarations for CLI parsing and direct Rust validation.
- Derive dispatch, help and shell completions from the same binding and parser declarations.
- Document each command, input and validation constraint in help.
- Generate help and completions without invoking a harness.

## Invariants

These requirements apply wherever their scope matches, regardless of test coverage. Violating one is a defect.

### Execution

- The [`harnctl` CLI](src/cli) is a client of the [`harnium` Rust library](src/lib.rs). The library must compile without the CLI module.
- The CLI parses arguments, formats results and traces, replaces its process on handoff and sets the exit status.
- A Rust caller supplies [inputs and streams](src/core/execution.rs) directly to [Harness::execute](src/harnesses/mod.rs).
- Callers of supervised operations supply the supervisor executable and any output descriptor to monitor.
- Native handoff gives the original interactive client direct access to the caller’s terminal.
- Resumption continues a saved conversation in a new client process.
- Attachment connects to a running client or daemon.
- Callers own policy, target selection, coordination and persistent application state.
- Each invocation must work without state retained by Harnium from previous invocations.
- Keep inspection read-only.
- Make targets and persistent effects explicit.
- Run persistent processes only when the interface requires them.
- Use custom instrumentation only for gaps in provider interfaces, with an explicit target, explicit lifetime and temporary setup.

### Catalog

- **If Harnium disappeared, would this contract still be identifiable in the harness?**
- Record each native member once, with its source and description. A callable member is an operation.
- Name members according to the native interface, independently of `harnctl` command syntax.
- Use a unique dotted key in each table. Member and binding keys start with `harness.interface.`. Dependency keys start with `harness.`.
- Each segment scopes the next. The [hierarchy](catalog/schema.sql) derives parent keys by removing the final segment.
- A prefix counts as a member only when it has its own row in `members.csv`.
- A binding with an exact member key is native. Every other binding is derived.
- A binding can use several operations. Only the contract it exposes earns coverage.

### Bindings

- Each command binding must run without CLI arguments, parser state or terminal capture.
- Reject invalid inputs and bindings from another harness before invoking the target.
- Return data without a CLI envelope. Send native bytes and structured events to the caller’s respective sinks.
- Return a prepared command for native handoff. The caller decides whether to execute it.
- Keep independently callable native interfaces separately addressable.
- Bindings must not invoke other bindings.
- Bindings that share a native operation must reuse its implementation.
- Parameter bindings share the command’s implementation. Each has its own key.
- Give each optional control on CLI launch, print, streaming print and exec its own parameter binding. Exclude the prompt and native arguments forwarded after `--`.

### Fidelity

Can callers reconstruct the native result without querying the harness again?

- Native bindings must preserve source identity, records, fields, ordering, multiplicity, identifiers, relationships, pagination, truncation and completion or error semantics.
- Each reduction must be explicit, verifiable and required by a caller-selected filter, sensitive-data protection or a resource limit.
- Exclude credentials, secrets, hidden reasoning and private prompt dumps while preserving harness access protections.
- The result must identify any unavoidable omissions or changes in meaning.

### Compatibility

- Declare one Cargo version requirement per independently distributed CLI or SDK in the catalog.
- Apply that requirement uniformly across all bindings that use the dependency.
- Production and verification use the same evaluator against the actual executable, package or connected process.
- Enforce any declared artifact digest before loading the dependency.

## Checked behaviors

The catalog reports what the checks observed for each binding. A passing result covers the scenarios exercised.

| Behavior | When to check | Question |
|---|---|---|
| <a id="transparency"></a>**Transparency** | During execution | Does Harnium change native behavior beyond the requested effects? |
| <a id="cleanup"></a>**Cleanup** | After completion, disconnect or abnormal termination | Does any unintended residue remain? |

- Check each binding and parameter independently. A failing or unknown outcome does not disqualify a binding from coverage.
- An observation can also reveal an invariant violation. For example, an inspection that edits project settings violates the read-only requirement.
- For interactive sessions, check the original client and concurrent sessions through handoff and until temporary controls expire.

## Verification

- [Direct execution tests](tests/library.rs) invoke the library from a separate Rust crate without CLI arguments or terminal capture.
- [Catalog checks](src/cli/catalog.rs) require identical binding keys in the [catalog](catalog/) and Rust within each harness and interface.
- [Conformance](verification/conformance) checks native [fidelity](#fidelity) and counts observed events separately from bindings.
- [Derived binding checks](verification/bindings) must exercise every derived binding.
- Optional execution traces identify the harness, interface, binding and exercised controls.
- Shared checks earn credit only for the bindings and behaviors explicitly exercised in the tested interface and execution mode.
- Setup calls earn no credit across interfaces.
- Conformance and derived binding results reflect the selected checks.
- [Transparency](verification/transparency) and [cleanup](verification/cleanup) are `verified` when at least one check applies and all applicable checks pass in one run.
- Any failed check gives `failing`. Otherwise missing, skipped or incomplete checks give `unknown`. A failure requires diagnosis before attributing it to the binding.
- New bindings start with both outcomes `unknown`. Each suite updates its own column on `--run`. Only `verified` or `failing` replaces a previous outcome.
- The catalog records the last known outcome. Changes to a binding or harness version do not invalidate it automatically.
- The `coverage` and `interface_coverage` views measure the share of non-TUI members with bindings and count derived bindings separately.

### Context

- Distinguish context offered, delivered to the model and explicitly used.
- Marker recovery provides indirect evidence of delivery.
