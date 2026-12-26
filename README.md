# Harnium

[Harnium](https://harnium.dev) is a persistent workspace for terminals and coding agents. This repository contains its open-source components.
Harnium Core is a Rust library for controlling Claude Code, Codex and Antigravity through their native interfaces. The library and CLI also work independently of the workspace.

[Downloads](https://github.com/louisantonini/harnium/releases/latest) · [Specification](SPEC.md) · [Roadmap](ROADMAP.md) · [Architecture](#architecture) · [MIT licence](LICENSE)

| Component | Purpose | Source installation |
| --- | --- | --- |
| [Harnium Core](src/lib.rs) (`harnium`) | Rust API for harness discovery and execution | Cargo dependency on this repository |
| [Harnium CLI](src/cli) (`harnctl`) | Run commands from scripts or interactive sessions | `cargo install --path . --locked` |
| [Harnium Host](host/README.md) | Shared terminal sessions and conversation recovery | [Host installer](host/README.md#installation) |

Source builds require Cargo and Rust with edition 2024 support.
The [dependency catalogue](catalog/dependencies.csv) lists native client versions, target platforms and the required Claude Agent SDK version.

## Rust library

```toml
[dependencies]
harnium = { git = "https://github.com/louisantonini/harnium" }
```

[`HARNESSES`](src/harnesses/mod.rs) exposes the available interfaces and [bindings](src/core/binding.rs).
Command discovery runs locally without launching a client.

```rust
use harnium::harnesses::HARNESSES;

fn main() {
    for harness in HARNESSES {
        for interface in harness.interfaces {
            for binding in interface.bindings() {
                if let Some(command) = binding.contract.as_ref() {
                    println!("{} {}", harness.name, command.path);
                }
            }
        }
    }
}
```

## CLI

Claude SDK commands require the local SDK package and a Node.js version satisfying its manifest. Live queries also require `claude` on `PATH`.

### Claude Code sessions

Session discovery and resume both require a [supported Claude Code version](catalog/dependencies.csv) on `PATH`.
`--project` filters registered processes by directory. Each process has a distinct `pid`. Several processes can share a `session_id`.

```sh
harnctl claude registry session discover --project "$PWD"
```

`--resume` starts a new process for a saved conversation after the previous writer exits.

```sh
harnctl claude cli launch --resume "$SESSION_ID"
```

## Catalog

[Native members](catalog/members.csv) · [Harnium bindings](catalog/bindings.csv) · [Dependencies](catalog/dependencies.csv)

The [DuckDB schema](catalog/schema.sql) resolves file paths from the repository root.
`coverage` reports binding coverage. `binding_conflicts` reports incompatible [prerequisites](SPEC.md#prerequisites) on the same live target.

```sh
duckdb -bail -cmd '.output /dev/null' -cmd '.read catalog/schema.sql' -cmd '.output' -c 'SELECT * FROM coverage;'
```

## Verification

| Scope | Command |
| --- | --- |
| Rust library | `cargo test --locked --lib` |
| Host | `cargo test --locked --manifest-path host/Cargo.toml` |
| Host integration (Node.js 22+) | `cargo build --locked --manifest-path host/Cargo.toml && node --test test/*.test.mjs` |

The Python [verification suites](verification) require `duckdb`. Live [transparency and cleanup](SPEC.md#checked-behaviors) runs update the [binding catalogue](catalog/bindings.csv).

## Architecture

[`harnctl`](src/cli) calls the [`harnium` library](src/lib.rs). A binding can return data, stream events or prepare a native command.

![Callers, bindings and harness interfaces](architecture.svg)

### Interactive handoff

![The harnctl CLI uses exec to replace itself with the original client in the same terminal.](handoff.svg)
