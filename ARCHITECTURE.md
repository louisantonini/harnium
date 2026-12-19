# Harness CLI architecture

The [Claude Code registry](src/harnesses/claude/mod.rs) binds zero or more implementations to each operation.
The [compatibility report](src/harnesses/claude/coverage.rs) counts registry entries. Distinct operation counts require [reconciliation](MAINTENANCE.md#inventory).

## Ownership

The CLI translates explicit requests into harness operations.
Callers decide when to act and own coordination, retrieval, selection and curation policy.
Each harness remains authoritative for its sessions, conversations and execution state.
Operational telemetry is disposable.

## Structure

Ship one Rust CLI with statically compiled adapters and a JSON interface for programmatic use.
Organise each adapter by capability.
Keep harness-specific knowledge in the adapter and share transport code across adapters when reuse is demonstrated.
Keep invocations stateless and identify targets and persistent inputs explicitly.
Introduce a persistent process only for a capability that requires one.

## Vocabulary

A harness is the controlled application. An instance is a running execution. A session is a conversation identity that can outlive an instance.
A capability is an independently observable ability of the harness.
A parameter supplies input to an operation. A parameter can expose a capability when its effect is independently testable.
A command is a public CLI invocation. A command can compose capabilities.

## Operations

An operation is a distinct observable result or state change, independent of how it is invoked.
Each adapter defines its capability inventory and binds implemented capabilities to commands or parameters.
Each capability module owns its operation definitions from discovery onward, together with their implementations and tests.
Define the identifier, target, inputs, outputs, preconditions, effects and guarantees independently of the implementation.
Derive dispatch, help, discovery and the compatibility reference from the same operation definitions.
Preserve capabilities unique to a harness. Share an operation across harnesses only where its contract holds.
Keep inspection read-only and make changes explicit and verifiable.

## Public interface

Use a harness name followed by a command path, typed arguments and explicit target selectors.
Launch accepts composable options. A double dash separates native arguments. Reject duplicate or conflicting controls.
Describe inputs, output form, effects, target requirements and implementation evidence in discovery.
Return structured query results with the selected implementation. Preserve native streams and exit status on process handoff.
Report handoff separately from completion. Keep diagnostic records off standard output.

## Interfaces and implementations

An interface is a harness entry point. An implementation is adapter code that fulfils an operation contract through one or more interfaces.
An operation can have multiple implementations. An interface can serve multiple operations.
Record dependencies between interfaces. Two interfaces that share an underlying mechanism also share its failure modes.
Each implementation declares its interfaces, compatible revisions, supported instance types, launch requirements, runtime preconditions and guarantees.

## Selection

Resolve the target separately from the means of accessing it. Bind live inspection to the connected process revision.
Use the same eligibility rules for discovery and dispatch. Missing evidence yields unknown eligibility.
Select among implementations that satisfy the requested contract for the specified instance in its current state.
Apply the [provider preference](README.md) among eligible implementations.
Resolve ties in declaration order. Stop on a failed eligibility check with an unknown outcome. Never retry through another implementation after invoking a handler.
Preserve the target instance, effects and requested guarantees across changes of implementation.
Report the implementation used and the strongest outcome supported by evidence.
Report an unknown outcome when the available evidence cannot establish whether a change took effect.

## Lifecycle

Observers receive notifications. Interceptors can affect an operation before it proceeds.
Specify timing, permitted responses, failure behaviour and recovery guarantees per event.
A recovered snapshot establishes current state. Event recovery requires evidence of the individual events.

## Context

Preserve the distinction between registering expertise, loading its contents, changing instructions and submitting a conversational turn.
Identify contributed knowledge by authoritative source and exact revision.
Report separately what was offered to the harness, delivered in model input and explicitly relied on by the agent.
