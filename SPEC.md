# harnctl specification

## Contracts and design

- harnctl launches harnesses, discovers and controls instances, and observes or intercepts lifecycle events.
- harnctl owns its CLI and bindings.
- Harnesses own their native contracts.
- Callers own policy, coordination and persistent application state.
- Keep invocations stateless.
- Keep inspection read-only.
- Make targets and persistent effects explicit.
- Run persistent processes only when the interface requires them.
- Preserve native contracts and guarantees.
- Expose overlapping interfaces separately so callers can choose.
- Prefer provider interfaces.
- Limit custom instrumentation to gaps, with an explicit target and lifetime and no permanent setup.
- Compile bindings and their implementations into the executable.
- Keep inventory and verification tools outside the executable.

## Interfaces, bindings and receipts

- An interface groups operations under one contract.
- `discovery` is harnctl’s own interface containing the `bindings` command.
- The `process` interface exposes host process inspection and control.
- A binding exposes an operation or command parameter.
- A binding’s ID is local to the harness and interface.
- Parameters inherit the parent command’s implementation.
- Execution receipts identify the harness, interface and binding.
- In discovery, `implementation.mechanism` identifies how harnctl reaches the target.

## Inventory

- [Inventory](inventory) records known operations, parameters, events and responses at each target revision, including members without bindings.
- **If harnctl disappeared, would this contract still be identifiable in the harness at the pinned revision?**
- Only harness-defined contracts belong in inventory, including internal state and file formats.
- Cite authoritative sources.
- Distinguish separate invocations.
- A native binding identifies its inventory entry in `native_member`.
- A derived binding sets `native_member` to null.
- A derived binding supplies an operation with no direct harness equivalent or a deliberate caller convenience when the native operation is independently available.

## Fidelity

- Every native binding must preserve the information and semantics of its native operation.
- **Could a caller reconstruct the native result without consulting the harness again?**
- Representation changes must be reversible.
- Preserve records, fields, ordering, multiplicity, identifiers, relationships, pagination, explicit truncation, and completion or error semantics.
- Keep overlapping native sources distinct.
- Deliberate narrowing is permitted only for explicit caller-selected filtering, sensitive-data protection, or necessary resource bounds, each explicit and verifiable.
- Sensitive-data protection excludes credentials, secrets, hidden reasoning, and private prompt dumps while preserving existing harness access protections.
- Disclose any unavoidable information or semantic loss explicitly.

## Compatibility and availability

- Each harness has one rolling CLI target in `target.json`, with separate pins for independent packages.
- Builds and verification use the same pins.
- Each interface declares a revision check under `compatibility`.
- The `cli` and `package` checks require the pinned revision.
- The `none` setting skips revision checks.
- `version_match` compares the installed CLI with its target.
- Availability remains unknown when runtime prerequisites cannot be established.

## Verification

- The [coverage report](tools/surface.py) compares bindings with the known native inventory by harness and interface.
- Derived bindings count toward neither side of native coverage.
- [Software tests](tests) verify harnctl’s behavior, including [derived bindings](tests/bindings).
- [Conformance](conformance) checks [fidelity](#fidelity) to the real harness at its pinned revision.
- Conformance checks must verify native information and semantic equivalence, reversible transforms, and distinct overlapping sources against native harness output.
- Conformance checks must verify explicit caller-selected filtering, necessary resource bounds, sensitive-data exclusions, and disclosed unavoidable loss.
- Dependencies may use fixtures.
- Setup calls earn no credit across interfaces.
- Count observed events separately.
- A member passes when all selected checks pass in the same run.

### Context

- Distinguish context offered, delivered to the model and explicitly used.
- Marker recovery provides indirect evidence of delivery.

## Cleanup

- Every binding must leave no residue beyond the intended effects of the requested operation, including after disconnection or abnormal termination.
- [Cleanup checks](cleanup) verify no residue beyond intended effects independently for native and derived bindings.
- Instrumentation must preserve native behavior for concurrent sessions in the same project, surviving targets and fresh launches.
- A binding is verified when all its cleanup checks pass in the current run, failing when any fail, and unverified otherwise.
