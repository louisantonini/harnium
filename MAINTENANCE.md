# Harness maintenance

## Scope

Prioritise complete coverage of the target harness over adding harnesses.
Defer attachment to running instances launched without the required control interface. Track it separately from discovery, saved-session resume and live control through an existing interface.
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

### Non-TUI coverage

`python3 tools/surface.py [binary] [--harness NAME] [--json]` reports the scoped inventory for adapters with a `surface.json`.
Include native launch and independent harness effects. Exclude presentation, navigation and composer-only operations.
Each adapter lists exceptions to the `interactive.*` exclusion under `runtime` and other interface exclusions under `interface_only`.
Count each included operation once, including events with separate hook evidence. Access requirements apply even when an operation has a nonvisual effect.
The JSON report lists the included and excluded operations, access requirements and unresolved pairs within scope.

### Fundamentals

`python3 tools/fundamentals.py target/debug/harnctl [--harness NAME] [--json]` compares recorded claims against installed revisions.
The [matrix](tools/fundamentals.py) defines common outcomes.
Each adapter's `fundamentals.json` maps an outcome to one operation ID, a list of required IDs or an object with `operations` and `limited_to`.
An `operation#input` mapping requires a declared input. Verification requires independent evidence for its effect.

- Verified means all required operations have matching evidence within their recorded scopes.
- Partial means a narrower outcome, incomplete implementation or mixed verification.
- Unverified means all required operations are implemented and none have matching evidence.
- Gap means no mapped operation is implemented.
- Unmapped means the adapter has no mapping for the outcome.

JSON reports implementation, verification and availability for the mapped scope. Availability is unknown when runtime eligibility is unresolved and no required operation is known to be unavailable.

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

## Reference implementations

[Live controls](src/harnesses/claude/capabilities/conversation/control.rs) · [TUI bindings](src/harnesses/claude/capabilities/conversation/control.js) · [PTY checks](tests/draft.py)

Check target identity and expected state before mutation. Confirm edits by readback. Distinguish dispatch from delivery.
Bound subscription queues and release listeners on disconnect or lease expiry. Restore intercepted handlers only while the installed handler still owns the binding.

[Native hook registration](src/harnesses/claude/capabilities/launch.rs) · [Interception checks](tests/interception.py)

Verify a veto against an allowed control and observe the resulting state in both cases.

[SDK access](src/harnesses/claude/interfaces/sdk.rs) · [Package checks](src/harnesses/claude/interfaces/session.mjs) · [Session checks](tests/sdk.py)

Resolve optional runtimes only for requests that use them. Verify package identity before loading code.
