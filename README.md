# harnctl

A CLI for controlling coding agent harnesses.

Provide complete, verified access to the capabilities of each supported harness.

For each capability, prefer a provider-supported interface and use custom instrumentation only where support is missing.

## Responsibilities

1. Launch harnesses with their native interactive interfaces.
2. Discover running instances and their available capabilities.
3. Inspect and control individual instances.
4. Expose lifecycle events for observation and interception.

## Design

[Architecture](ARCHITECTURE.md) · [Harness maintenance](MAINTENANCE.md)
