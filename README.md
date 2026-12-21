# harnctl

**Script Claude Code, Codex and Antigravity from one CLI.**

Find a live session, steer a running turn or reload skills while an agent works. harnctl exposes each harness’s native controls through one Rust binary.

```sh
harnctl claude registry session discover --project "$PWD"
harnctl codex app-server skills list --project "$PWD"
harnctl antigravity extensions skill discover --project "$PWD"
```

These commands read Claude’s process registry, query a separate Codex App Server and ask Antigravity for its native skill list. None starts a model turn. Antigravity requires sign-in.

[Specification](SPEC.md) · [Supported versions and roadmap](ROADMAP.md) · [Architecture](#architecture)

## Get started

On Apple silicon Macs, install from source using a Rust toolchain that supports edition 2024. The harness you want to control must be on your `PATH`.

```sh
cargo install --path . --locked
harnctl --help
harnctl codex --help
harnctl codex app-server skills --help
harnctl codex app-server skills changed --help
```

**Check what’s available before you act.** Unfiltered `bindings` emits the full JSON contract report, while `--summary` or a command prefix narrows it. The last example uses `jq`.

```sh
harnctl codex bindings --summary app-server skills
harnctl claude bindings --summary registry
harnctl codex bindings app-server skills changed | jq '.result.interfaces["app-server"]["protocol.skills.changed"]
  | {command, available, reason: .implementation.reason}'
```

```json
{
  "command": "app-server skills changed",
  "available": null,
  "reason": "requires an explicit local daemon --socket PATH"
}
```

Here, `null` means the target is still unknown. With a running Codex daemon, wait for the next skill change on its Unix socket.

```sh
harnctl codex app-server skills changed --socket "$SOCKET" --timeout 60
```

**Generate shell completions.** Print a static completion script for `bash`, `zsh` or `fish` to stdout without modifying shell configuration files.

```sh
harnctl completions bash > harnctl.bash
harnctl completions zsh > _harnctl
harnctl completions fish > harnctl.fish
```

## Working with live sessions

A session ID identifies a conversation. Several processes can share it. Discovery finds instances or saved sessions, attachment connects to live execution, and resumption continues a conversation.

| Harness | What you can do | What you need |
|---|---|---|
| Claude Code | Reload plugins and inspect context in a running SDK Query | Node.js, the pinned Agent SDK and the Query’s input stream |
| Codex | Add items to thread history without starting a turn | A daemon socket and the target thread ID |
| Antigravity | Steer a turn on its first assistant thought or message | An authenticated ACP connection opened by `acp turn steer` |

Claude’s interactive runtime controls require a compatible inspector enabled at launch. Keep its socket private. Anyone who can connect has full debugger access.

Antigravity `acp turn start` accepts `--append-system-prompt` with a new session, `--session` (`result.resume`, without replay), or `--load-session` (`result.load`, replays history before the turn).

```sh
harnctl antigravity acp turn start --project "$PWD" --append-system-prompt "Rule A" --text "Start"
harnctl antigravity acp turn start --project "$PWD" --session "$SESSION_ID" --append-system-prompt "Rule B" --text "Resume"
harnctl antigravity acp turn start --project "$PWD" --load-session "$SESSION_ID" --append-system-prompt "Rule C" --text "Load"
```

On a new session, `--append-system-prompt` persists across later connections for that session. With `--session` or `--load-session`, it applies only to that invocation’s ACP connection.

## Architecture

![A caller sends a command to harnctl. The Codex binding implementation requests skills/list from the App Server and harnctl returns the skill data as JSON.](architecture.svg)

A caller sends a command to `harnctl`. The CLI selects a binding, its implementation calls the harness and `harnctl` returns JSON.

See [SPEC.md](SPEC.md) for contracts, compatibility, [verification](SPEC.md#verification) and [cleanup](SPEC.md#cleanup), and [ROADMAP.md](ROADMAP.md) for pinned versions and coverage.
