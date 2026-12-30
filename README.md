# Harnium

Harnium is a Rust library and CLI for launching coding agents, reading saved conversations and handling live events through native interfaces.

[Claude Code](src/harnesses/claude) · [Codex](src/harnesses/codex) · [Antigravity](src/harnesses/antigravity) · [Supported versions](catalog/dependencies.csv)

## Rust

```toml
[dependencies]
harnium = { package = "harnium-harnesses", git = "https://github.com/louisantonini/harnium.git" }
```

[`HARNESSES`](src/harnesses/mod.rs) exposes the interface catalogue offline. [Library examples](tests/library.rs) cover structured results, event streams and interactive commands.

## CLI

`harnctl <harness> --help` lists native interfaces and available commands. Interactive sessions use the installed agent’s sign-in and approval controls.

Structured responses contain execution metadata in `meta` and binding output in `result`.

## Verification

The [binding catalogue](catalog/bindings.csv) records the last known [verification outcomes](SPEC.md#verification) across versions.

The [test suite](check) requires Rust 2024, Python 3.11+ and DuckDB. AGY checks require an empty, root-owned `/var/empty` without group or public write access.
Live AGY account checks consume model quota. Claude SDK operations require Node.js and the local SDK. Live queries also require `claude` on `PATH`.

[Specification](SPEC.md) · [MIT licence](LICENSE)
