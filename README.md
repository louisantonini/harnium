# harnctl

**Script Claude Code, Codex and Antigravity from one CLI.**

Find a live session, steer a running turn or reload skills while an agent works. harnctl exposes each harness’s native controls through one Rust binary.

```sh
harnctl claude registry session discover --project "$PWD"
harnctl codex app-server skills list --project "$PWD"
harnctl antigravity extensions skill discover --project "$PWD"
```

These commands read Claude’s process registry, query a separate Codex App Server and ask Antigravity for its native skill list. None starts a model turn. Antigravity requires sign-in.

[Supported versions and roadmap](ROADMAP.md) · [Architecture](#design) · [Coverage](#verification)

## Get started

On Apple silicon Macs, install from source using a Rust toolchain that supports edition 2024. The harness you want to control must be on your `PATH`.

```sh
cargo install --path . --locked
harnctl --help
harnctl codex --help
```

**Check what’s available before you act.** Each adapter reports commands, inputs, output schemas and runtime requirements as JSON. This example uses `jq`.

```sh
harnctl codex bindings | jq '.result.interfaces["app-server"]["protocol.skills.changed"]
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

## Working with live sessions

A session ID identifies a conversation. Several processes can share it. Discovery finds instances or saved sessions, attachment connects to live execution, and resumption continues a conversation.

| Harness | What you can do | What you need |
|---|---|---|
| Claude Code | Reload plugins and inspect context in a running SDK Query | Node.js, the pinned Agent SDK and the Query’s input stream |
| Codex | Add items to thread history without starting a turn | A daemon socket and the target thread ID |
| Antigravity | Steer a turn on its first assistant thought or message | An authenticated ACP connection opened by `acp turn steer` |

Claude’s interactive runtime controls require a compatible inspector enabled at launch. Keep its socket private. Anyone who can connect has full debugger access.

## Design

![A caller sends a command to harnctl. Its Codex adapter requests skills/list from the App Server and returns the skill data as JSON.](architecture.svg)

harnctl launches harnesses, discovers and controls instances, and observes or intercepts lifecycle events. Callers own policy, coordination and persistent application state.

- Keep invocations stateless. Keep inspection read-only. Make targets and persistent effects explicit. Run persistent processes only when the interface requires them.
- Preserve native contracts and guarantees. Expose overlapping interfaces separately so callers can choose.
- Prefer provider interfaces. Limit custom instrumentation to gaps, with an explicit target and lifetime and no permanent setup.
- Compile adapters into the executable. Keep inventory and verification tools outside it.

<details>
<summary>Interfaces, bindings and compatibility</summary>

An interface groups operations under one contract. The `adapter` interface belongs to harnctl. The `process` interface exposes host process inspection and control.

A binding exposes an operation or command parameter. Its ID is local to the harness and interface. Parameters inherit the parent command’s implementation.

Execution receipts identify the harness, interface and binding. In discovery, `implementation.mechanism` identifies how harnctl reaches the target.

### Inventory and compatibility

[Inventory](inventory) records known operations, parameters, events and responses at each target revision, including members without bindings.

**If harnctl disappeared, would this contract still be identifiable in the harness at the pinned revision?**

Only harness-defined contracts belong in inventory, including internal state and file formats. Cite authoritative sources and distinguish separate invocations.

A native binding identifies its inventory entry in `native_member`. A derived binding supplies an operation with no direct harness equivalent and sets `native_member` to null.

Each harness has one rolling CLI target in `target.json`, with separate pins for independent packages. Builds and verification use the same pins.

Each interface declares a revision check under `compatibility`. The `cli` and `package` checks require the pinned revision. The `none` setting skips revision checks.

`version_match` compares the installed CLI with its target. Availability remains unknown when runtime prerequisites cannot be established.

</details>

## Verification

The [coverage report](tools/surface.py) compares bindings with the known native inventory by harness and interface. Derived bindings count toward neither side of native coverage.

[Software tests](tests) verify harnctl’s behavior, including [derived bindings](tests/bindings). [Conformance](conformance) checks fidelity to the real harness at its pinned revision.

Dependencies may use fixtures. Setup calls earn no credit across interfaces. Count observed events separately. A member passes when all selected checks pass in the same run.

Distinguish context offered, delivered to the model and explicitly used. Marker recovery provides indirect evidence of delivery.

## Cleanup

Every binding must leave no residue beyond the intended effects of the requested operation, including after disconnection or abnormal termination.

[Cleanup checks](cleanup) verify this independently for native and derived bindings.

Instrumentation must preserve native behavior for concurrent sessions in the same project, surviving targets and fresh launches.

A binding is verified when all its cleanup checks pass in the current run, failing when any fail, and unverified otherwise.
