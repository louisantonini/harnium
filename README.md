# harnctl

**Keep working in Claude Code, Codex or Antigravity. Add controls from your own scripts.**

Start the original client or resume a saved conversation in a new process.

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

## Install and discovery

Build on Apple silicon macOS with Rust edition 2024 and the system `sqlite3` command. The [pinned harness](ROADMAP.md#pinned-versions) must be on `PATH`.

```sh
cargo install --path . --locked
harnctl --help
harnctl claude --help
```

## Architecture

![Architecture diagram of interactive exec launch and direct JSON commands.](architecture.svg)
