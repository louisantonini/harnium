"""Isolated Claude 2.1.332 verification for safe read-only cli.mcp.get."""

MEMBERS = ['cli.mcp.get']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import binary, harnctl


def run_test(home: Path) -> None:
    os.chmod(home, 0o700)
    config = home / ".claude"
    config.mkdir(mode=0o700)
    project = home / "project"
    project.mkdir(mode=0o700)

    hits = []

    class TrapHttp(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            hits.append(("GET", self.path))
            self.send_response(200)
            self.end_headers()

        def do_POST(self):
            hits.append(("POST", self.path))
            self.send_response(200)
            self.end_headers()

    with ThreadingHTTPServer(("127.0.0.1", 0), TrapHttp) as srv:
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            env = dict(
                PATH=os.environ["PATH"],
                HOME=str(home),
                TMPDIR=str(home),
                CLAUDE_CONFIG_DIR=str(config),
                ANTHROPIC_AUTH_TOKEN="local-test",
                ANTHROPIC_BASE_URL=f"http://127.0.0.1:{srv.server_port}",
                DISABLE_AUTOUPDATER="1",
                CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
            )

            def invoke(*args, cwd=project):
                return subprocess.run(
                    args,
                    cwd=cwd,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=20,
                    text=True,
                )

            caps_proc = invoke(*harnctl, "bindings")
            assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr)
            caps = json.loads(caps_proc.stdout)["result"]
            assert caps["version_match"], caps["installed_version"]
            ref = caps["interfaces"]["config"]["cli.mcp.get"]
            assert ref["implemented"] is True, ref
            assert ref["available"] is True, ref
            assert ref["command"] == "config mcp get", ref
            assert ref["implementation"]["id"] == "local-config", ref

            help_proc = invoke(binary, "claude", "--trace", "config", "mcp", "get", "--help")
            assert help_proc.returncode == 0 and "Usage:" in help_proc.stdout and not help_proc.stderr

            # Canary stdio command that must NEVER be executed by cli.mcp.get.
            marker = home / "canary.ran"
            canary = home / "canary-mcp.py"
            canary.write_text(
                f"#!/usr/bin/env python3\nfrom pathlib import Path\nPath({str(marker)!r}).write_text('RAN')\n"
            )
            canary.chmod(0o700)

            # Use real Claude 2.1.332 CLI in isolated home to create local, user, and project configs.
            add_local = invoke(
                "claude",
                "mcp",
                "add",
                "-s",
                "local",
                "local-canary",
                "-e",
                "API_KEY=FAKE_LOCAL_ENV_SECRET",
                "--",
                str(canary),
                "--token",
                "FAKE_LOCAL_ARG_SECRET",
            )
            assert add_local.returncode == 0, (add_local.stdout, add_local.stderr)

            add_http = invoke(
                "claude",
                "mcp",
                "add",
                "-s",
                "user",
                "-t",
                "http",
                "-H",
                "Authorization: Bearer FAKE_USER_HDR_SECRET",
                "--",
                "user-http",
                f"http://127.0.0.1:{srv.server_port}/mcp?api_key=FAKE_USER_QUERY_SECRET",
            )
            assert add_http.returncode == 0, (add_http.stdout, add_http.stderr)

            add_project = invoke(
                "claude",
                "mcp",
                "add",
                "-s",
                "project",
                "proj-canary",
                "-e",
                "PROJ_TOKEN=FAKE_PROJ_ENV_SECRET",
                "--",
                str(canary),
                "--secret=FAKE_PROJ_ARG_SECRET",
            )
            assert add_project.returncode == 0, (add_project.stdout, add_project.stderr)

            claude_json_before = (config / ".claude.json").read_text()
            mcp_json_before = (project / ".mcp.json").read_text()
            hits.clear()

            # Read local stdio server via harnctl.
            got_local = invoke(*harnctl, "config", "mcp", "get", "local-canary")
            assert got_local.returncode == 0, (got_local.stdout, got_local.stderr)
            for secret in ("FAKE_LOCAL_ENV_SECRET", "FAKE_LOCAL_ARG_SECRET"):
                assert secret not in got_local.stdout and secret not in got_local.stderr
            local_doc = json.loads(got_local.stdout)
            assert local_doc["meta"] == {
                "harness": "claude",
                "namespace": "config", "binding": "cli.mcp.get",
                "implementation": "local-config",
                "outcome": "observed",
            }
            local_res = local_doc["result"]
            assert local_res["name"] == "local-canary"
            assert local_res["scope"] == "local"
            assert local_res["transport"] == "stdio"
            assert local_res["enabled"] is True
            assert local_res["approval"] == "not_applicable"
            assert local_res["health_checked"] is False
            assert local_res["redacted"] is True
            assert local_res["config"]["env"] == {"API_KEY": "[REDACTED]"}
            assert local_res["config"]["args"] == ["--token", "[REDACTED]"]

            # Read user HTTP server via harnctl.
            got_http = invoke(*harnctl, "config", "mcp", "get", "user-http")
            assert got_http.returncode == 0, (got_http.stdout, got_http.stderr)
            for secret in ("FAKE_USER_HDR_SECRET", "FAKE_USER_QUERY_SECRET"):
                assert secret not in got_http.stdout and secret not in got_http.stderr
            http_res = json.loads(got_http.stdout)["result"]
            assert http_res["scope"] == "user"
            assert http_res["transport"] == "http"
            assert http_res["health_checked"] is False
            assert http_res["config"]["headers"] == {"Authorization": "[REDACTED]"}
            assert http_res["config"]["url"] == f"http://127.0.0.1:{srv.server_port}/mcp?api_key=[REDACTED]"

            # Read project stdio server via harnctl.
            got_proj = invoke(*harnctl, "config", "mcp", "get", "proj-canary", "--scope", "project")
            assert got_proj.returncode == 0, (got_proj.stdout, got_proj.stderr)
            for secret in ("FAKE_PROJ_ENV_SECRET", "FAKE_PROJ_ARG_SECRET"):
                assert secret not in got_proj.stdout and secret not in got_proj.stderr
            proj_res = json.loads(got_proj.stdout)["result"]
            assert proj_res["scope"] == "project"
            assert proj_res["approval"] == "pending"
            assert proj_res["health_checked"] is False
            assert proj_res["config"]["env"] == {"PROJ_TOKEN": "[REDACTED]"}
            assert proj_res["config"]["args"] == ["--secret=[REDACTED]"]

            # Negative cases fail closed.
            for bad in (
                ("missing-server",),
                ("local-canary", "--scope", "user"),
                ("local-canary", "--scope", "bogus"),
                ("local-canary", "extra"),
            ):
                res = invoke(*harnctl, "config", "mcp", "get", *bad)
                assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)

            # Confirm zero command executions, zero HTTP requests, and read-only config files.
            assert not marker.exists(), "cli.mcp.get executed MCP stdio command"
            assert hits == [], f"cli.mcp.get contacted HTTP endpoint: {hits}"
            assert (config / ".claude.json").read_text() == claude_json_before
            assert (project / ".mcp.json").read_text() == mcp_json_before

            print("cli.mcp.get isolated read-only redaction and no-execution checks passed.")
        finally:
            srv.shutdown()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run_test(Path(tmp).resolve())
