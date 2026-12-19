# Harness CLI architecture

These rules define the design of the [harness CLI](README.md).
The [operation registry](src/harnesses/claude/mod.rs) and [compatibility report](src/harnesses/claude/coverage.rs) describe current Claude Code support.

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

## Operations

An operation is a distinct observable result or state change, independent of how it is invoked.
The operation definitions within each adapter form its authoritative capability inventory.
Each capability module owns its operation definitions from discovery onward, together with their implementations and tests.
Define the identifier, inputs, outputs, preconditions, effects and guarantees independently of the implementation binding.
Derive dispatch, help, discovery and the compatibility reference from the same operation definitions.
Preserve capabilities unique to a harness. Share an operation across harnesses only where its contract holds.
Select the execution mechanism per operation under the [interface preference](README.md).
Report the mechanism and the strongest outcome supported by evidence.
Keep inspection read-only and make changes explicit and verifiable.

## Lifecycle

Observers receive notifications. Interceptors can affect an operation before it proceeds.
Specify timing, permitted responses, failure behaviour and recovery guarantees per event.
A recovered snapshot establishes current state. Event recovery requires evidence of the individual events.

## Context

Preserve the distinction between registering expertise, loading its contents, changing instructions and submitting a conversational turn.
Identify contributed knowledge by authoritative source and exact revision.
Report separately what was offered to the harness, delivered in model input and explicitly relied on by the agent.
