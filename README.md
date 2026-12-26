# Harnium

[Harnium](https://harnium.dev) is a persistent workspace for terminals and coding agents. Its open-source components work with Claude Code, Codex and Antigravity through their native interfaces.

[Downloads](https://github.com/louisantonini/harnium/releases/latest) · [Specification](SPEC.md) · [Roadmap](ROADMAP.md) · [MIT licence](LICENSE)

| Component | Purpose | Entry point |
| --- | --- | --- |
| [Harnium Core](src/lib.rs) | Rust library for harness discovery and execution | `harnium = { git = "https://github.com/louisantonini/harnium" }` |
| [Harnium CLI](src/cli) | Scripts and interactive sessions | `harnctl --help` · `cargo install --path . --locked` |
| [Harnium Host](host/README.md) | Shared terminal sessions and conversation recovery | [Installation](host/README.md#installation) · [Service commands](host/README.md#cli) |

Core and CLI work independently of the host. Source builds require Cargo and Rust with edition 2024 support.
The [dependency catalogue](catalog/dependencies.csv) defines supported versions and platforms.
Claude SDK commands require the local SDK and a compatible Node.js runtime. Live queries also require `claude` on `PATH`.

## Architecture

![Callers, bindings and harness interfaces](architecture.svg)

[`HARNESSES`](src/harnesses/mod.rs) exposes interfaces and bindings without launching a client. [Interactive handoff](handoff.svg) runs the native client in the same terminal.

## Maintainers

The [release workflow](.github/workflows/release.yml) publishes matching host and CLI archives with SHA-256 checksums for version tags.
Release tests cover each harness’s latest version and record the versions tested. Older versions receive best-effort support within the [declared ranges](SPEC.md#compatibility).

| Scope | Verification |
| --- | --- |
| Core | `cargo test --locked --lib` |
| Host | `cargo test --locked --manifest-path host/Cargo.toml` |
| Host integration (Node.js 22+) | `cargo build --locked --manifest-path host/Cargo.toml && node --test test/*.test.mjs` |

The [Python suites](verification) require DuckDB. Live [transparency and cleanup checks](SPEC.md#checked-behaviors) update the [binding catalogue](catalog/bindings.csv).
The [DuckDB schema](catalog/schema.sql) resolves paths from the repository root.
