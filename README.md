# harnctl

A CLI for controlling coding agent harnesses.

Provide complete, verified coverage of the [capabilities](ARCHITECTURE.md#vocabulary) of each supported harness.

Prefer provider-supported interfaces. Use custom instrumentation only where they cannot meet the operation contract for the target instance.

## Responsibilities

1. Launch harnesses with their native interactive interfaces.
2. Discover running instances and their available capabilities.
3. Inspect and control individual instances.
4. Expose lifecycle events for observation and interception.

## Interface

`harnctl --help` lists command paths. `harnctl claude capabilities` reports contracts, compatibility and verification scope.
`harnctl claude --trace COMMAND` emits selection and outcome metadata on standard error. `--trace=PATH` appends the same records to an existing file.

## Design

[Architecture](ARCHITECTURE.md) · [Harness maintenance](MAINTENANCE.md) · [Coverage accounting](MAINTENANCE.md#coverage)
