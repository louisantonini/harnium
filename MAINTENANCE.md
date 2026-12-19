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
Map each discovered capability to an [operation](ARCHITECTURE.md#operations) with an addressable source for the target revision.
Merge invocation paths only when their observable effects and guarantees coincide.
Record reconciled capabilities in the [adapter inventory](ARCHITECTURE.md#operations), including those without an available execution mechanism.
Maintain reusable discovery commands separately from the runtime CLI. Discard raw discovery output after reconciliation.

## Coverage

Inventory completeness measures whether discovery accounts for the target harness's capabilities.
Implementation and verification coverage use all known operations for the target revision as their denominator.
Keep inventory completeness explicit even when every inventoried operation is verified.

Report three independent properties per operation.

- Implemented means the adapter has an execution path.
- Verified means a test established the promised outcome against the exact harness revision on the stated platform.
- Available means the operation's preconditions hold for the specified instance. Report unknown when evidence is insufficient.

## Verification

Exercise the real harness under isolated conditions and check the observable outcome against the operation contract.
Test unavailable states and rejected inputs as well as successful execution.
Limit verification claims to the boundary observed when a dependency is simulated.

## Revision changes

Compare the new inventory with the previous target for additions, removals and changed behaviour.
Update affected operation definitions and implementations. Retire custom instrumentation when a provider interface meets the same contract.
Reverify every implemented operation against the new target. Verification never transfers between revisions.
