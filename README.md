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

## Coverage

Inventory each interface independently, including parameters, events and responses.
Derive inventories and bindings from authoritative definitions where possible.
Include unimplemented members and state the limits of discovery.
Track attachment to instances launched without a control interface separately from discovery and session resumption.

Report three independent properties per binding.

- Implemented means harnctl exposes the binding.
- Verified means a test confirmed the documented behaviour for the exact harness revision, platform and instance type.
- Available means the target meets the binding’s prerequisites. Report unknown when evidence is insufficient.

## Compatibility

Maintain one rolling target revision per harness.
Reverify bindings on each revision change.
Version the public CLI contract independently of harness releases.
Report compatibility and verification scope through the CLI.
