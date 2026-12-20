# harnctl

A lightweight CLI for controlling agent harnesses.

Expose each harness’s native interfaces as completely and faithfully as possible.

## Responsibilities

- Launch harnesses.
- Discover running instances and available interfaces.
- Inspect and control individual instances.
- Observe and intercept lifecycle events.

## Design

![harnctl architecture showing command dispatch, inventory and conformance](architecture.svg)

- Ship one Rust executable with statically compiled adapters.
- Preserve native interface structure, semantics and guarantees.
- Expose overlapping interfaces separately. Callers choose the interface.
- Scope binding IDs to one harness and interface. Each parameter belongs to one command.
- Identify the harness, interface and binding in execution receipts.
- Use custom instrumentation only where provider interfaces leave gaps.
- Keep invocations stateless. Identify inputs, targets and persistent state explicitly.
- Leave coordination, policy and persistence to callers.
- Run persistent processes only when the interface requires them.
- Keep inspection read-only and changes explicit and verifiable.
- Provide machine-readable discovery, inputs and outputs.

## Inventory

[Inventory](inventory) declares the known members of each native interface at the target revision, including parameters, events and responses.
Derive declarations from authoritative sources where possible. Declare distinct invocations separately. Record discovery limits independently of implementation coverage.
Track attachment to instances launched without a control interface separately from discovery and session resumption.

## Conformance

[Conformance](conformance) mirrors the inventory by harness and interface. Each check verifies members of one interface. Setup calls receive no credit across interfaces.
Measure inventory completeness, implementation coverage and check coverage independently.
Determine conformance only from checks executed against the target revision in the current run.
Keep [software tests](tests) separate from harness conformance.

## Compatibility

Maintain one rolling CLI target per harness in its inventory `target.json`. Pin independent packages there too. Build the executable and run conformance against the same pins.

Each interface declares one revision check for all its commands and parameters.
`harnctl <HARNESS> bindings` reports the check under `compatibility`. Both `cli` and `package` require the specified revision. With `none`, the interface skips the revision check.
`version_match` compares the installed CLI with its target. An unchecked interface can remain available on an untested revision.
Report unknown availability when runtime prerequisites cannot be established.
Keep inventory and conformance tools out of the runtime executable.
