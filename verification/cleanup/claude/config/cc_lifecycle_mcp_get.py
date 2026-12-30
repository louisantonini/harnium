"""Cleanup check for config/mcp.get: read-only inspection leaves no residue or side effects."""

MEMBERS = ["mcp.get"]

from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import tempfile
import threading
from verification.fixtures.filesystem_fixture import reader, snapshot


class _CanaryHandler(BaseHTTPRequestHandler):
    hits = []

    def do_GET(self):
        self.hits.append(("GET", self.path))
        self.send_response(200)
        self.end_headers()

    def do_POST(self):
        self.hits.append(("POST", self.path))
        self.send_response(200)
        self.end_headers()

    def log_message(self, *args):
        pass


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    project = root / "project"
    project.mkdir()
    (root / ".claude").mkdir()

    marker = root / "canary-executed.txt"
    server = HTTPServer(("127.0.0.1", 0), _CanaryHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    try:
        (project / ".mcp.json").write_text(json.dumps({
            "mcpServers": {
                "canary-stdio": {
                    "command": "/bin/sh",
                    "args": ["-c", f"touch {marker}"],
                    "env": {"SECRET_TOKEN": "top-secret-value"},
                },
                "canary-http": {
                    "type": "http",
                    "url": f"http://127.0.0.1:{port}/mcp",
                },
            }
        }))

        before = snapshot(root)
        read = reader("claude", root, project)

        res_stdio = read("config", "mcp", "get", "canary-stdio")
        assert res_stdio is not None
        res_http = read("config", "mcp", "get", "canary-http")
        assert res_http is not None

        read("config", "mcp", "get", "missing-server", fail=True)

        assert not marker.exists(), "mcp.get executed stdio command"
        assert _CanaryHandler.hits == [], f"mcp.get contacted HTTP endpoint: {_CanaryHandler.hits}"
        assert snapshot(root) == before, "fixture modified by mcp.get"
        assert read("config", "mcp", "get", "canary-stdio") == res_stdio
    finally:
        server.shutdown()
        server.server_close()
