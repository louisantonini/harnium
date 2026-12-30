# Harnium specification

## Catalogue

A [member](catalog/members.csv) is a native harness contract, recorded once under its native name and source. A callable member is an operation.

A [binding](catalog/bindings.csv) is a Harnium contract. A binding is native if its key matches a member key exactly. All other bindings are derived.

Member and binding keys start with `harness.interface.`. Dependency keys start with `harness.`. Keys are unique within each catalogue. A dotted prefix identifies a member only if separately recorded.

Each optional control on CLI launch, print, streaming print and exec has a parameter binding. Prompts and native arguments after `--` are excluded.

Coverage counts non-TUI members with matching bindings. Derived bindings count separately. Coverage is independent of verification outcomes.

### Prerequisites

[Prerequisites](catalog/prerequisites.csv) constrain a shared target unconditionally. Each binding requires at most one value per [property](catalog/properties.csv).

Parameter bindings include their command’s constraints. Key prefixes confer no constraints. A conflict requires distinct values for the same property. Compatibility requires separate evidence.

## Execution

The Rust library operates independently of the CLI. [Contracts](src/core/contract.rs) define dispatch, effects, inputs and response shapes for both. Help and completions are available offline.

Rust callers supply inputs and streams directly. Bindings return data without a CLI envelope and deliver native bytes and structured events to separate sinks.

Each native interface remains independently addressable. Bindings share native implementations and never invoke other bindings. Invalid inputs and foreign bindings fail before target invocation.

Invocations are independent. Callers own policy, target selection, coordination and persistent state. Inspection is read-only. Targets and persistent effects must be explicit.

Installation requires an explicit harness, version and destination. The caller owns activation, retention and rollback.

Persistent processes require a native interface that needs them. Instrumentation is limited to provider gaps and requires an explicit target, bounded lifetime and temporary setup.

Callers supply the supervisor executable and any monitored output descriptor for supervised operations. Traces identify the harness, interface, binding and exercised controls.

Interactive handoff returns a prepared command for direct terminal access. Resume opens a saved conversation in a new process. Attachment connects to a running client or daemon.

### Fidelity

Native results preserve source identity, records, fields, ordering, multiplicity, identifiers, relationships, pagination, truncation and completion or error semantics.

Reductions require a caller-selected filter, sensitive-data protection or a resource limit. Results identify omissions and changes in meaning.

Harness access protections apply throughout. Results exclude credentials, secrets, hidden reasoning and private prompt dumps.

### Compatibility

Each independently distributed CLI or SDK has one [version requirement](catalog/dependencies.csv) across bindings. Older versions in a declared range receive best-effort support.

Production and verification apply the same requirement to the actual executable, package or connected process. Declared artifact digests must match before loading.

An upper bound requires review of native contracts, bindings and prerequisites against the candidate on the declared platform. Evidence identifies the versions tested.

## Verification

Catalogue and Rust binding keys must match per harness and interface. [Conformance](verification/conformance) measures native fidelity. [Checks](verification/bindings) cover each derived binding.

[Transparency](verification/transparency) requires native behavior beyond requested effects to remain unchanged. [Cleanup](verification/cleanup) requires no residue after exit, disconnect or failure.

Evidence applies only to bindings and parameters exercised in the tested mode and interface. Interactive checks include concurrent sessions through the expiry of temporary controls.

Offered context, delivery to the model and explicit use are distinct observations. Marker recovery is indirect evidence of delivery.

| Outcome | Condition within one run |
| --- | --- |
| `failing` | Any applicable check failed. |
| `verified` | At least one check applies and all applicable checks passed. |
| `unknown` | All other cases. |

Transparency and cleanup start as `unknown`. Each suite retains its last conclusive outcome across version changes. Only the current run establishes evidence for a candidate.
