![Harnium — Rust library, CLI and host](harnium.svg)

[**Rust API**](#rust-api) · [**CLI**](#cli) · [**Session host**](#session-host) · [Downloads](https://github.com/louisantonini/harnium/releases/latest) · [Roadmap](ROADMAP.md) · [MIT](LICENSE)

**Harnium is a Rust library and CLI for building tools around coding agents.** Launch native sessions, read saved conversations and handle live events through each agent’s own interfaces.

| Agent | Native operations |
| --- | --- |
| [Claude Code](src/harnesses/claude) | Follow transcript branches, inspect turn settings and run Agent SDK queries. |
| [Codex](src/harnesses/codex) | Stream App Server events, handle approvals and recover thread IDs from rollout files. |
| [Antigravity](src/harnesses/antigravity) | Steer ACP turns and follow messages between parent and child agents. |

## Rust API

```toml
[dependencies]
harnium = { git = "https://github.com/louisantonini/harnium" }
```

[Harnium Core](src/lib.rs) exposes the available interfaces without starting a client or signing in.

```rust
use harnium::harnesses::HARNESSES;

fn main() {
    for harness in HARNESSES {
        let interfaces: Vec<_> = harness.interfaces.iter().map(|i| i.name).collect();
        println!("{}  {}", harness.name, interfaces.join(" · "));
    }
}
```

Each interface exposes [bindings](src/core/binding.rs) for native operations. [`Harness::execute`](src/harnesses/mod.rs) accepts a binding, inputs and streams.

The [Rust integration test](tests/library.rs) exercises JSON results, streamed events and native commands. The library and CLI work independently of the session host.

## CLI

[Release archives](https://github.com/louisantonini/harnium/releases/latest) include `harnctl` for macOS on Apple silicon and Linux on ARM64 or x86-64. Source builds use Cargo and Rust 2024.

```sh
cargo install --git https://github.com/louisantonini/harnium --locked harnium
```

### Interactive sessions

```sh
harnctl claude cli launch
harnctl codex cli launch --inline
harnctl antigravity cli launch
```

[Interactive handoff](handoff.svg) runs the installed agent in the same terminal with its native sign-in and approval controls.

### Structured results

With a [compatible Codex installation](catalog/dependencies.csv), this query reads a thread ID from the [sample rollout](examples/rollout-demo.jsonl) without starting a turn.

```sh
harnctl codex rollout session identity --file examples/rollout-demo.jsonl
```

```json
{
  "meta": {
    "binding": "session.rollout.identity",
    "harness": "codex",
    "namespace": "rollout",
    "outcome": "observed"
  },
  "result": {
    "file": "examples/rollout-demo.jsonl",
    "thread_id": "019d0000-0000-7000-8000-000000000001"
  }
}
```

`harnctl <harness> --help` lists interfaces. `--trace` writes execution receipts to stderr or a file.

## Session host

[Harnium Host](host/README.md) keeps shells and coding agents running on your Mac or Linux machine between connections. The host owns the terminal. The agent owns the saved conversation.
Clients can supply their own [Operator guide](host/README.md#operator) for the shared workspace assistant.

[Installation](host/README.md#installation) · [Service commands](host/README.md#cli) · [SSH](host/README.md#connections) · [Desktop and Mobile beta](https://harnium.dev/#start)

## Architecture

![How a Rust caller or harnctl reaches the native agent](architecture.svg)

[Specification](SPEC.md) · [Interface catalogue](catalog) · [Binding verification](catalog/bindings.csv)

## Maintainers

The [release workflow](.github/workflows/release.yml) tests version tags on macOS and Linux and retains the Linux archives.
[Publication](release/publish.py) requires a clean tagged checkout on Apple silicon, the successful workflow run ID, `TEAM`, a Developer ID Application identity and `NOTARY_PROFILE`.
`python3 release/package.py darwin-arm64 --notarize` builds and verifies the macOS archive locally. `python3 release/publish.py RUN_ID` publishes all three archives and their SHA-256 checksums.
Release tests cover each harness’s latest version and record the versions tested. Older versions receive best-effort support within the [declared ranges](SPEC.md#compatibility).
The [dependency catalogue](catalog/dependencies.csv) defines harness versions and platforms. Linux host builds have separate coverage from native agents.
Claude SDK commands require the local SDK and a compatible Node.js runtime. Live queries also require `claude` on `PATH`.

| Scope | Verification |
| --- | --- |
| Core | `cargo test --locked --lib` |
| Host | `cargo test --locked --manifest-path host/Cargo.toml` |
| Host integration (Node.js 22+) | `cargo build --locked --manifest-path host/Cargo.toml && node --test test/*.test.mjs` |

The [Python suites](verification) require DuckDB. Live [transparency and cleanup checks](SPEC.md#checked-behaviors) update the [binding catalogue](catalog/bindings.csv).
The [DuckDB schema](catalog/schema.sql) resolves paths from the repository root.
