# harnctl

A CLI for controlling coding agent harnesses.

Provide complete, verified coverage of the [operations](ARCHITECTURE.md#operations) of each supported harness.

Prefer provider-supported interfaces. Use custom instrumentation only where they cannot meet the operation contract for the target instance.

## Responsibilities

1. Launch harnesses with their native interactive interfaces.
2. Discover running instances and their available capabilities.
3. Inspect and control individual instances.
4. Expose lifecycle events for observation and interception.

## Design

[Architecture](ARCHITECTURE.md) · [Harness maintenance](MAINTENANCE.md) · [Coverage accounting](MAINTENANCE.md#coverage)
