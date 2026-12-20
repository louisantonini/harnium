# harnctl

A lightweight CLI for controlling agent harnesses.

Expose each harness’s native interfaces as completely and faithfully as possible.

harnctl exposes operations. Callers determine their purpose, selection and composition.

## Responsibilities

- Launch harnesses.
- Discover running instances and available interfaces.
- Inspect and control individual instances.
- Observe and intercept lifecycle events.

## Design

![harnctl architecture and verification](architecture.svg)

- Ship one Rust executable with statically compiled adapters. Keep inventory and verification tools outside the executable.
- Preserve native contracts and guarantees. Expose overlapping interfaces separately so callers can choose.
- Keep invocations stateless, with explicit inputs, targets and persistent state. Leave policy, orchestration, coordination and persistent application state to callers.
- Run persistent processes only when the interface requires them.
- Use custom instrumentation only for gaps in provider interfaces. Limit it to the explicit target and lifetime, without permanent setup.
- Keep inspection read-only and changes explicit and verifiable.
- Provide machine-readable discovery, inputs and outputs. Execution receipts identify the harness, interface and binding.

## Interfaces and bindings

An interface groups operations under one contract. The `adapter` and `process` interfaces expose harnctl discovery and host process control respectively.

A binding exposes an operation or command parameter. Its ID is local to the harness and interface. Parameters inherit the parent command’s implementation.

`harnctl <HARNESS> bindings` groups bindings by interface and reports two independent facts.

- `native_member` identifies the corresponding member in that interface. It is null for a derived binding.
- `implementation.mechanism` identifies how harnctl accesses the target.

Discovery identifies instances or saved sessions. Attachment connects to live execution. Resumption continues a live or saved conversation. A session ID proves neither control nor exclusivity.

## Inventory and compatibility

The [coverage roadmap](ROADMAP.md) sets implementation priorities and targets.

[Inventory](inventory) records known operations, parameters, events and responses by interface at each target revision, including members without bindings.

**If harnctl disappeared, would this contract still be identifiable in the harness at the pinned revision?**

Only harness-defined contracts belong in inventory, including internal state and file formats. Cite authoritative sources and distinguish separate invocations.

A native binding exposes one such member. A derived binding supplies an operation with no direct harness equivalent. Host primitives such as process signals belong outside the harness inventory.

Each harness has one rolling CLI target in `target.json`, with separate pins for independent packages. Builds and verification use the same pins.

Each interface declares one revision check under `compatibility`. The `cli` and `package` checks require the pinned revision. The `none` setting skips revision checks.

`version_match` compares the installed CLI with its target. Report availability as unknown when runtime prerequisites cannot be established.

## Verification

[Software tests](tests) verify harnctl’s behavior, including [derived bindings](tests/bindings). Derived bindings count toward neither side of native coverage.

[Conformance](conformance) checks fidelity to the real native interface at the pinned revision. Dependencies may use fixtures. Setup calls earn no credit across interfaces.

Report discovery limits, known members, bindings, checks and passes separately. Count observed events apart from bindings. A member passes when all selected checks pass in the same run.

Distinguish context offered, delivered to the model and explicitly used. Marker recovery provides indirect evidence of delivery.

## Cleanup

Every binding must leave no residue beyond the intended effects of the requested operation, including after disconnection or abnormal termination.

[Cleanup checks](cleanup) verify this for native and derived bindings independently of conformance.

Instrumentation must preserve native behavior for concurrent sessions in the same project, surviving targets and fresh launches.

A binding is verified when all its cleanup checks pass in the current run, failing when any fail, and unverified otherwise.
