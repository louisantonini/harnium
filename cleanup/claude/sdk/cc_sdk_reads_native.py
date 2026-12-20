"""Cleanup check comparing SDK read bindings against direct native Node SDK calls on fresh and repeat runs."""

MEMBERS = [
    "session.info",
    "session.messages",
    "session.subagent-messages",
    "session.subagents",
    "sessions.list",
]
REQUIRES = ["sdk"]

import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from filesystem_fixture import snapshot
from native_write_fixture import (
    LoopbackEndpoint,
    build_env,
    install_deadline,
    make_layout,
    run_bounded,
)

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_FILE = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
SDK_DIR = Path(sys.argv[3]).resolve(strict=True)

NODE_SDK_HELPER = """
import {pathToFileURL} from "node:url";
import {join} from "node:path";

const [sdkDir, action, rawReq] = process.argv.slice(1);
const sdk = await import(pathToFileURL(join(sdkDir, "sdk.mjs")).href);
const req = JSON.parse(rawReq);
let result = null;
if (action === "list") {
    const opts = {dir: req.dir, includeWorktrees: req.includeWorktrees === true};
    if (req.limit !== undefined) opts.limit = req.limit;
    if (req.offset !== undefined) opts.offset = req.offset;
    if (req.includeProgrammatic === false) opts.includeProgrammatic = false;
    result = await sdk.listSessions(opts);
} else if (action === "info") {
    result = await sdk.getSessionInfo(req.id, {dir: req.dir});
} else if (action === "messages") {
    const opts = {dir: req.dir};
    if (req.limit !== undefined) opts.limit = req.limit;
    if (req.offset !== undefined) opts.offset = req.offset;
    if (req.includeSystemMessages) opts.includeSystemMessages = true;
    result = await sdk.getSessionMessages(req.id, opts);
} else if (action === "subagents") {
    result = await sdk.listSubagents(req.id, {dir: req.dir});
} else if (action === "subagent-messages") {
    const opts = {dir: req.dir};
    if (req.limit !== undefined) opts.limit = req.limit;
    if (req.offset !== undefined) opts.offset = req.offset;
    result = await sdk.getSubagentMessages(req.id, req.agentId, opts);
} else {
    throw new Error("unknown action " + action);
}
if (action === "messages" || action === "subagent-messages") {
    for (const row of result ?? []) {
        if (row.type === "system" && row.message === undefined) row.message = null;
    }
}
process.stdout.write(JSON.stringify(result ?? null));
"""


def _node_sdk(action: str, req: dict, *, cwd: Path, env: dict[str, str]):
    node_env = {k: v for k, v in env.items() if k not in ("NODE_OPTIONS", "NODE_PATH")}
    proc = run_bounded(
        ["node", "--input-type=module", "--eval", NODE_SDK_HELPER, "--", str(SDK_DIR), action, json.dumps(req)],
        cwd=cwd,
        env=node_env,
        timeout=20.0,
    )
    assert proc.returncode == 0, (action, req, proc.stderr, proc.stdout)
    return json.loads(proc.stdout)


def _harnctl_sdk(trace_file: Path | None, *args: str, cwd: Path, env: dict[str, str]):
    cmd = [str(BINARY), "claude"]
    if trace_file is not None:
        cmd.append(f"--trace={trace_file}")
    cmd.extend(["sdk", *args])
    proc = run_bounded(cmd, cwd=cwd, env=env, timeout=20.0)
    assert proc.returncode == 0, (args, proc.stderr, proc.stdout)
    doc = json.loads(proc.stdout)
    assert doc["meta"]["harness"] == "claude"
    assert doc["meta"]["namespace"] == "sdk"
    assert doc["meta"]["implementation"] == "sdk"
    assert doc["meta"]["outcome"] == "observed"
    return doc["result"]


def main() -> None:
    install_deadline(120)
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-sdk-") as trace_tmp:
        trace_file = TRACE_FILE if TRACE_FILE is not None else Path(trace_tmp) / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        with LoopbackEndpoint(subagent_probe="sdk-subagent-probe") as srv:
            # 1. Fresh empty disposable directories: compare direct Node SDK vs harnctl on fresh & repeat.
            for kind in ("native", "harnctl"):
                with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-sdk-empty-{kind}-") as empty_tmp:
                    root = Path(empty_tmp).resolve()
                    home, config, project, tmpdir = make_layout(root)
                    env = build_env(home, config, tmpdir, srv.port)
                    before = snapshot(root)
                    if kind == "native":
                        for _ in range(2):
                            assert _node_sdk("list", {"dir": str(project)}, cwd=project, env=env) == []
                            assert snapshot(root) == before
                    else:
                        for _ in range(2):
                            res = _harnctl_sdk(
                                trace_file,
                                "listSessions",
                                "--sdk",
                                str(SDK_DIR),
                                "--project",
                                str(project),
                                cwd=project,
                                env=env,
                            )
                            assert res == []
                            assert snapshot(root) == before
                        missing_sid = "99999999-1111-4333-8444-555555555555"
                        for bad in (
                            ["getSessionInfo", missing_sid],
                            ["getSessionMessages", missing_sid],
                            ["listSubagents", missing_sid],
                            ["getSubagentMessages", missing_sid, "agent-missing"],
                        ):
                            fail_proc = run_bounded(
                                [str(BINARY), "claude", "sdk", *bad, "--sdk", str(SDK_DIR), "--project", str(project)],
                                cwd=project,
                                env=env,
                            )
                            assert fail_proc.returncode != 0 and not fail_proc.stdout
                            assert snapshot(root) == before

            # 2. Populated disposable session with subagent via native claude -p (no harnctl setup credit).
            with tempfile.TemporaryDirectory(prefix="harnctl-cu-sdk-pop-") as pop_tmp:
                root = Path(pop_tmp).resolve()
                home, config, project, tmpdir = make_layout(root)
                env = build_env(home, config, tmpdir, srv.port)
                seed = run_bounded(
                    [
                        "claude",
                        "-p",
                        "--tools",
                        "Agent",
                        "--allowedTools",
                        "Agent",
                        "--output-format",
                        "json",
                        "sdk-subagent-probe",
                    ],
                    cwd=project,
                    env=env,
                    timeout=30.0,
                )
                assert seed.returncode == 0, (seed.stdout, seed.stderr)
                sid = json.loads(seed.stdout)["session_id"]

                before = snapshot(root)
                sdk_args = ("--project", str(project), "--sdk", str(SDK_DIR))

                # Direct native Node SDK fresh + repeat
                nat_list = _node_sdk("list", {"dir": str(project)}, cwd=project, env=env)
                assert any(r["sessionId"] == sid for r in nat_list), nat_list
                assert snapshot(root) == before
                assert _node_sdk("list", {"dir": str(project)}, cwd=project, env=env) == nat_list
                assert snapshot(root) == before

                nat_info = _node_sdk("info", {"dir": str(project), "id": sid}, cwd=project, env=env)
                nat_msgs = _node_sdk("messages", {"dir": str(project), "id": sid}, cwd=project, env=env)
                nat_subs = _node_sdk("subagents", {"dir": str(project), "id": sid}, cwd=project, env=env)
                assert len(nat_subs) == 1, nat_subs
                agent_id = nat_subs[0]
                nat_sub_msgs = _node_sdk(
                    "subagent-messages",
                    {"dir": str(project), "id": sid, "agentId": agent_id},
                    cwd=project,
                    env=env,
                )
                assert snapshot(root) == before

                # harnctl sdk reads fresh + repeat: exact parity with direct native Node SDK and zero residue
                for _ in range(2):
                    hc_list = _harnctl_sdk(trace_file, "listSessions", *sdk_args, cwd=project, env=env)
                    hc_info = _harnctl_sdk(trace_file, "getSessionInfo", sid, *sdk_args, cwd=project, env=env)
                    hc_msgs = _harnctl_sdk(trace_file, "getSessionMessages", sid, *sdk_args, cwd=project, env=env)
                    hc_subs = _harnctl_sdk(trace_file, "listSubagents", sid, *sdk_args, cwd=project, env=env)
                    hc_sub_msgs = _harnctl_sdk(
                        trace_file,
                        "getSubagentMessages",
                        sid,
                        agent_id,
                        *sdk_args,
                        cwd=project,
                        env=env,
                    )
                    assert snapshot(root) == before
                    assert hc_list == nat_list
                    assert hc_info == nat_info
                    assert hc_msgs == nat_msgs
                    assert hc_subs == nat_subs
                    assert hc_sub_msgs == nat_sub_msgs

                # Pagination and negative fail-closed checks leave fixture untouched.
                hc_page = _harnctl_sdk(
                    trace_file, "getSessionMessages", sid, "--limit", "1", "--offset", "1", *sdk_args, cwd=project, env=env
                )
                assert hc_page == nat_msgs[1:2]
                assert snapshot(root) == before

                for bad in (
                    ["getSessionInfo", "../bad", *sdk_args],
                    ["getSessionMessages", sid, "--limit", "0", *sdk_args],
                    ["listSubagents", "99999999-1111-4333-8444-555555555555", *sdk_args],
                    ["getSubagentMessages", sid, "../escape", *sdk_args],
                ):
                    fail_proc = run_bounded([str(BINARY), "claude", "sdk", *bad], cwd=project, env=env)
                    assert fail_proc.returncode != 0 and not fail_proc.stdout
                    assert snapshot(root) == before

            assert not srv.blocked_reqs, f"unexpected network traffic: {srv.blocked_reqs}"


if __name__ == "__main__":
    main()
