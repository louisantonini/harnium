# harnctl

A lightweight CLI for controlling agent harnesses.

Expose each harness’s native interfaces as completely and faithfully as possible.

## Responsibilities

- Launch harnesses.
- Discover running instances and available interfaces.
- Inspect and control individual instances.
- Observe and intercept lifecycle events.

## Design

- Ship one Rust executable with statically compiled adapters.
- Preserve native interface structure, semantics and guarantees.
- Expose overlapping interfaces separately. Callers choose the interface.
- Use custom instrumentation only where provider interfaces leave gaps.
- Keep invocations stateless. Identify inputs, targets and persistent state explicitly.
- Leave coordination, policy and persistence to callers.
- Run persistent processes only when the interface requires them.
- Keep inspection read-only and changes explicit and verifiable.
- Provide machine-readable discovery, inputs and outputs.

## Inventory

[Inventory](inventory) declares the known members of each native interface at the target revision, including parameters, events and responses.
Derive declarations from authoritative sources where possible. Record discovery limits independently of implementation coverage.
Track attachment to instances launched without a control interface separately from discovery and session resumption.

## Conformance

[Conformance](conformance) mirrors the inventory by harness and interface. Each check identifies the members it exercises.
Measure inventory completeness, implementation coverage and check coverage independently.
Determine conformance only from checks executed against the target revision in the current run.
Keep [software tests](tests) separate from harness conformance.

## Compatibility

Maintain one rolling target revision per harness.
Version the public CLI contract independently of harness releases.
Runtime discovery reports implemented bindings, compatibility and availability. Report unknown availability when prerequisites cannot be established.
Keep inventory and conformance independent of the runtime executable.
