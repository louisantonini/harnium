# harnctl

A lightweight CLI for controlling agent harnesses.

Expose each harness’s native interfaces as completely and faithfully as possible.

## Responsibilities

- Launch harnesses.
- Discover running instances and available interfaces.
- Inspect and control individual instances.
- Observe and intercept lifecycle events.

## Design

![harnctl selects a binding and uses its access mechanism to reach the native interface](architecture.svg)

- Ship one Rust executable with statically compiled adapters.
- Preserve native interface structure, semantics and guarantees.
- Expose overlapping interfaces separately. Callers choose the interface.
- Identify the harness, interface and binding in execution receipts.
- Use custom instrumentation only where provider interfaces leave gaps.
- Scope instrumentation to its explicit target and lifetime.
- Preserve native behavior for independent launches and concurrent sessions in the same project. Instrumentation must require no permanent setup.
- Keep invocations stateless. Identify inputs, targets and persistent state explicitly.
- Leave coordination, policy and persistence to callers.
- Run persistent processes only when the interface requires them.
- Keep inspection read-only and changes explicit and verifiable.
- Provide machine-readable discovery, inputs and outputs.

## Interfaces and bindings

An interface groups operations defined by one contract. The `adapter` interface belongs to harnctl. The `process` interface describes host OS inspection.

A binding exposes an operation or a command parameter. Its ID is scoped to the harness and interface. Parameters inherit their parent command’s implementation.

`harnctl <HARNESS> bindings` groups bindings by interface under `interfaces`. Each binding reports its primary access mechanism in `implementation.mechanism`.

An interface can support multiple access mechanisms. Distinct interfaces can share a mechanism.

The `encode` effect writes a native request to stdout. The caller routes it to the target connection and matches the response by request ID. A successful write establishes encoding only.

## Session access

- Discovery identifies a running instance or a saved session.
- Attachment connects to an existing execution context.
- Resumption continues an existing conversation. The harness may reuse a live context or restore saved state.

Track attachment to instances launched without a control interface separately. A session ID alone establishes neither control nor exclusive access.

## Inventory

[Inventory](inventory) declares the known members of each native interface at the target revision, including parameters, events and responses.
Derive declarations from authoritative sources where possible. Declare distinct native invocations separately.
A binding states the subset of a native operation it exposes. Record discovery limits independently of implementation coverage.

## Conformance

[Conformance](conformance) mirrors the inventory by harness and interface. Each check verifies members of one interface. Setup calls receive no credit across interfaces.
Each case declares binding IDs in `MEMBERS` or native event IDs in `EVENTS`. Event checks require observed events and count separately from binding checks.
Report inventory size, implemented bindings, members with checks and passing members independently.
A member passes when every selected check for it passes against the target revision in the current run.
Conformance exercises the real interface under test. Dependencies behind that interface may use controlled fixtures.
For context inputs, distinguish what the caller offered, what reached the model request and what the response explicitly used. Marker recovery provides indirect evidence of delivery.

## Cleanup

Every binding must leave no residue beyond the intended effects of the requested operation, including after disconnection or abnormal termination.
[Cleanup checks](cleanup) verify this invariant independently of native conformance. Each check declares the bindings it exercises in `MEMBERS`.
For instrumented bindings, verify isolation against a concurrent session in the same project. Check for residual instrumentation after normal exit, disconnection and forced termination.
Verify native behavior on the surviving target and on a fresh independent launch.
Report each implemented binding as verified when all its cleanup checks pass in the current run, failing when any fail, and unverified otherwise.

## Software tests

[Software tests](tests) group integration tests by harness. Shared inventory, conformance and cleanup runner tests live at the root of the test directory.
Cargo discovers one integration target per harness. Python unittest discovery includes the CLI fixtures and JavaScript observer tests.
Software tests check harnctl behavior independently of conformance reporting.

## Compatibility

Maintain one rolling CLI target per harness in its inventory `target.json`. Pin independent packages there too. Build the executable and run conformance against the same pins.

Each interface declares one revision check for all its commands and parameters.
`harnctl <HARNESS> bindings` reports the check under `compatibility`. Both `cli` and `package` require the specified revision. With `none`, the interface skips the revision check.
`version_match` compares the installed CLI with its target. An unchecked interface can remain available on an untested revision.
Report unknown availability when runtime prerequisites cannot be established.
Keep inventory and conformance tools out of the runtime executable.
