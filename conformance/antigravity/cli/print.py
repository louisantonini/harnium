"""Loopback conformance for AGY print output-format and timeout parameters against native agy."""

MEMBERS = ["launch.print.output-format", "launch.print.timeout"]

import json
from pathlib import Path
import re
import secrets
import subprocess
import sys
import tempfile
import uuid

ROOT_DIR = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT_DIR / "cleanup" / "antigravity"))
from loopback_fixture import HoldableGeminiServer, isolated_env, seed_gemini_cli_home  # noqa: E402


def _run(cmd: list[str | Path], *, cwd: Path, env: dict[str, str], timeout: int = 25) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(c) for c in cmd],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace = Path(sys.argv[2]).resolve()
    cli = [binary, "antigravity", f"--trace={trace}", "cli", "print"]
    setup_cli = [binary, "antigravity", "cli", "print"]

    with (
        tempfile.TemporaryDirectory(prefix="harnctl-ag-print-conf-") as work,
        HoldableGeminiServer(response_text="PRINT_CONF_OK") as srv,
    ):
        root = Path(work).resolve()
        home_native = root / "home_native"
        home_wrapped = root / "home_wrapped"
        tmp = root / "tmp"
        project = root / "project"
        for d in (home_native, home_wrapped, tmp, project):
            d.mkdir()
        seed_gemini_cli_home(home_native)
        seed_gemini_cli_home(home_wrapped)
        env_native = isolated_env(home_native, tmp, base_url=srv.url)
        env_wrapped = isolated_env(home_wrapped, tmp, base_url=srv.url)

        # Contract and native --help parity for output-format choices and parameter metadata.
        help_res = _run(["agy", "--help"], cwd=project, env=env_native, timeout=15)
        assert help_res.returncode == 0, help_res.stderr
        help_text = help_res.stdout + "\n" + help_res.stderr
        fmt_match = re.search(r"^\s*--output-format\s+.*?\(([^)]+)\)", help_text, re.MULTILINE)
        assert fmt_match, help_text
        native_formats = [v.strip() for v in fmt_match.group(1).split(",")]

        caps = json.loads(
            subprocess.check_output(
                [str(binary), "antigravity", "bindings"],
                cwd=project,
                env=env_wrapped,
                stdin=subprocess.DEVNULL,
                text=True,
                timeout=15,
            )
        )["result"]
        cli_iface = caps["interfaces"]["cli"]
        inputs = {i["name"]: i for i in cli_iface["launch.print"]["contract"]["inputs"]}
        assert inputs["output-format"]["choices"] == native_formats, (inputs["output-format"]["choices"], native_formats)
        assert cli_iface["launch.print.output-format"]["parameter"] == "output-format"
        assert cli_iface["launch.print.timeout"]["parameter"] == "timeout"
        assert cli_iface["launch.print.output-format"]["command"] == "cli print"
        assert cli_iface["launch.print.timeout"]["command"] == "cli print"

        # Invalid option values must fail before invoking native agy or touching the loopback server.
        req_before = srv.snapshot_len()
        for bad in (
            ["--text", "hi", "--output-format", "yaml"],
            ["--text", "hi", "--timeout", "0s"],
            ["--text", "hi", "--timeout", "-5s"],
            ["--text", "hi", "--timeout", "30d"],
        ):
            res = _run([*setup_cli, *bad], cwd=project, env=env_wrapped, timeout=10)
            assert res.returncode != 0 and not res.stdout, (bad, res)
        assert srv.snapshot_len() == req_before

        # 1. text format parity
        tok_text = f"CONF_TEXT_{secrets.token_hex(4)}"
        nat_text = _run(["agy", f"--print={tok_text}", "--output-format=text"], cwd=project, env=env_native)
        wrp_text = _run([*cli, "--text", tok_text, "--output-format", "text"], cwd=project, env=env_wrapped)
        assert nat_text.returncode == 0 and wrp_text.returncode == 0, (nat_text.stderr, wrp_text.stderr)
        assert wrp_text.stdout == nat_text.stdout == "PRINT_CONF_OK\n", (wrp_text.stdout, nat_text.stdout)
        assert wrp_text.stderr == nat_text.stderr == ""
        assert any(tok_text in json.dumps(body) for _, body in srv.requests)

        # 2. json format parity (also exercising --timeout completion path)
        tok_json = f"CONF_JSON_{secrets.token_hex(4)}"
        nat_json = _run(
            ["agy", f"--print={tok_json}", "--output-format=json", "--print-timeout=15s"],
            cwd=project,
            env=env_native,
        )
        wrp_json = _run(
            [*cli, "--text", tok_json, "--output-format", "json", "--timeout", "15s"],
            cwd=project,
            env=env_wrapped,
        )
        assert nat_json.returncode == 0 and wrp_json.returncode == 0, (nat_json.stderr, wrp_json.stderr)
        nat_doc = json.loads(nat_json.stdout)
        wrp_doc = json.loads(wrp_json.stdout)
        assert set(wrp_doc.keys()) == set(nat_doc.keys()), (wrp_doc.keys(), nat_doc.keys())
        uuid.UUID(wrp_doc["conversation_id"])
        assert wrp_doc["status"] == nat_doc["status"] == "SUCCESS"
        assert wrp_doc["response"] == nat_doc["response"] == "PRINT_CONF_OK\n"
        assert wrp_doc["num_turns"] == nat_doc["num_turns"] == 1
        assert wrp_doc["usage"] == nat_doc["usage"]
        assert any(tok_json in json.dumps(body) for _, body in srv.requests)

        # 3. stream-json NDJSON parity
        tok_stream = f"CONF_STREAM_{secrets.token_hex(4)}"
        nat_stream = _run(
            ["agy", f"--print={tok_stream}", "--output-format=stream-json"],
            cwd=project,
            env=env_native,
        )
        wrp_stream = _run(
            [*cli, "--text", tok_stream, "--output-format", "stream-json"],
            cwd=project,
            env=env_wrapped,
        )
        assert nat_stream.returncode == 0 and wrp_stream.returncode == 0, (nat_stream.stderr, wrp_stream.stderr)
        nat_rows = [json.loads(line) for line in nat_stream.stdout.splitlines() if line.strip()]
        wrp_rows = [json.loads(line) for line in wrp_stream.stdout.splitlines() if line.strip()]
        assert [r["event"] for r in wrp_rows] == [r["event"] for r in nat_rows], (wrp_rows, nat_rows)
        assert wrp_rows[0]["init"]["tools"] == nat_rows[0]["init"]["tools"]
        assert wrp_rows[-1]["event"] == "result"
        assert wrp_rows[-1]["result"]["status"] == nat_rows[-1]["result"]["status"] == "SUCCESS"
        assert wrp_rows[-1]["result"]["response"] == nat_rows[-1]["result"]["response"] == "PRINT_CONF_OK\n"
        assert wrp_rows[-1]["result"]["usage"] == nat_rows[-1]["result"]["usage"]
        assert any(tok_stream in json.dumps(body) for _, body in srv.requests)

        # 4. timeout expiration parity (--timeout 1s vs native --print-timeout=1s on held server)
        srv.hold = True
        srv.hold_all = True
        try:
            srv.entered.clear()
            srv.release.clear()
            nat_to = _run(
                ["agy", "--print=CONF_TIMEOUT_NAT", "--output-format=json", "--print-timeout=1s"],
                cwd=project,
                env=env_native,
                timeout=15,
            )
            srv.release.set()

            srv.entered.clear()
            srv.release.clear()
            wrp_to = _run(
                [*cli, "--text", "CONF_TIMEOUT_WRP", "--output-format", "json", "--timeout", "1s"],
                cwd=project,
                env=env_wrapped,
                timeout=15,
            )
            srv.release.set()
        finally:
            srv.release.set()
            srv.hold = False
            srv.hold_all = False

        assert nat_to.returncode == wrp_to.returncode == 3, (nat_to.returncode, wrp_to.returncode, wrp_to.stderr)
        nat_to_doc = json.loads(nat_to.stdout)
        wrp_to_doc = json.loads(wrp_to.stdout)
        assert set(wrp_to_doc.keys()) == set(nat_to_doc.keys()), (wrp_to_doc, nat_to_doc)
        assert wrp_to_doc["status"] == nat_to_doc["status"] == "ERROR"
        assert wrp_to_doc["finished_reason"] == nat_to_doc["finished_reason"] == "print_timeout"
        assert wrp_to_doc["response"] == nat_to_doc["response"] == ""
        assert wrp_to_doc["num_turns"] == nat_to_doc["num_turns"] == 1
        assert "print timeout after 1s" in wrp_to_doc["error"]
        assert "DEADLINE_EXCEEDED" in wrp_to.stderr and "print_timeout" in wrp_to.stderr


if __name__ == "__main__":
    main()
