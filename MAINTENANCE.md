# Harness maintenance

## Scope

Prioritise complete coverage of the target harness over adding harnesses.
Maintain one target revision per harness. A new target replaces the previous one.
Version the public CLI contract independently of harness releases.

## Inventory

Identify the exact harness revision, distribution and platform.
Discover capabilities independently of the adapter's existing implementations.
Reconcile provider definitions with the operations exposed by the installed application across its supported modes.
Use harness-specific analysis to investigate gaps.
Compare each discovered capability with existing [operation contracts](ARCHITECTURE.md#operations) for the same target.
Map equivalent invocations to one operation and retain an addressable source for each interface at the target revision.
Separate operations when they promise different observable results or side effects.
Record differences in launch requirements and runtime access on the [implementations](ARCHITECTURE.md#interfaces-and-implementations).
Keep unresolved overlaps explicit until the contracts can be compared.
Include known capabilities without an implementation. Add another implementation only to cover a gap in supported instances or guarantees.
Maintain reusable discovery commands separately from the runtime CLI. Discard raw discovery output after reconciliation.

## Coverage

Inventory completeness measures whether discovery accounts for the target harness's capabilities.
For each declared scope, use every distinct known capability applicable to that scope at the target revision as the denominator.
Count independently testable effects once across commands, parameters, interfaces and aliases.
Count commands separately. Values, spelling variants and unverified native passthrough add no coverage.
Report gaps by instance type. Count a capability as fully covered only when verified implementations cover every applicable instance type in scope.
Label counts provisional while overlaps remain unresolved.
Keep inventory completeness explicit even when every inventoried capability is verified.

Report three independent properties per capability.

- Implemented means at least one implementation fulfils the contract in scope.
- Verified means at least one applicable implementation has passed [verification](#verification) in scope.
- Available means at least one implementation is eligible for the specified live instance. Report unknown when eligibility cannot be established.

## Verification

[Verification](tools/verify.py) matches each applicable claim against the implementation exercised by its declared test.
Verify each implementation independently against the real harness under isolated conditions.
Bind evidence to an executable check, the exact harness revision, platform, instance type and implementation exercised.
Check the observable outcome against the contract and confirm that [selection](ARCHITECTURE.md#selection) used the intended implementation.
Test unavailable states and rejected inputs as well as successful execution.
Limit verification claims to the boundary observed when a dependency is simulated.

## Revision changes

Compare the new inventory with the previous target for additions, removals and changed behaviour.
Update affected operation definitions and implementations.
Retire custom instrumentation when a verified provider interface covers the same contract and instance types.
Reverify each implementation against the new target. Verification never transfers between revisions.
