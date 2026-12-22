# Harnium

**Keep working in Claude Code, Codex or Antigravity. Add controls from your own scripts.**

Harnium is a Rust library for controlling coding agents. Its CLI, `harnctl`, can start the original client or resume a saved conversation in a new process.

[Specification](SPEC.md) · [Roadmap](ROADMAP.md) · [Architecture](#architecture)

## Inspect a running Claude Code turn

Once the previous writer exits, resume the saved conversation identified by `SESSION_ID`.

The inspector socket grants full debugger access. Use a private directory and remove any leftover socket and directory after exit.

```sh
dir=$(mktemp -d /private/tmp/harnctl.XXXXXXXX) &&
  harnctl claude cli launch --resume "$SESSION_ID" --inspect-socket "$dir/inspect.sock"
```

In a second terminal in the same project, set `SOCKET` to the matching session’s `attachment.socket` from the discovery result.

```sh
harnctl claude registry session discover --project "$PWD" --discover-inspector
harnctl claude runtime inspect turn.active --socket "$SOCKET"
```

Omit `--resume "$SESSION_ID"` for a fresh session.

## Installation

Build on Apple silicon macOS with Rust edition 2024.

```sh
cargo install --path . --locked
harnctl --help
harnctl claude --help
```

Commands that use a harness CLI require a [supported version](catalog/dependencies.csv) on `PATH`.

Claude SDK commands require the local SDK package and a Node.js version satisfying its manifest. Saved-session reads work without the Claude CLI. Live queries also require `claude` on `PATH`.

## Catalog query

Browse [native members](catalog/members.csv), [Harnium bindings](catalog/bindings.csv) and [dependencies](catalog/dependencies.csv).

Query the catalog from the repository root with the DuckDB CLI. The Python verification suites use the `duckdb` package.

```sh
duckdb -bail -cmd '.output /dev/null' -cmd '.read catalog/schema.sql' -cmd '.output' -c 'SELECT * FROM coverage;'
```

Query `binding_conflicts` for conflicting [prerequisites](SPEC.md#prerequisites) on the same live target.

[Bindings](catalog/bindings.csv) show the last known [transparency and cleanup](SPEC.md#checked-behaviors) outcomes. Running either suite updates its column automatically.

```sh
python3 -m verification.transparency claude cli --run
python3 -m verification.cleanup claude cli --run
```

## Architecture

[`harnctl`](src/cli) calls the [`harnium` library](src/lib.rs). A binding can return data, stream events or prepare a native command.

![Callers, bindings and harness interfaces](architecture.svg)

### Interactive handoff

![The harnctl CLI uses exec to replace itself with the original client in the same terminal.](handoff.svg)
