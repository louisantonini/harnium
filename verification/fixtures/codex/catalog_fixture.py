"""Isolated plugin catalog with synthetic credentials."""
import base64
import datetime
import json


def local_catalog(fx):
    cfg = fx.codex_home / "config.toml"
    cfg.write_text(cfg.read_text().replace('plugins = false', 'plugins = true').replace('ephemeral', 'file'))
    claims = {"https://api.openai.com/auth": {"chatgpt_account_id": "local", "chatgpt_plan_type": "pro"}}
    payload = base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
    tokens = dict(id_token=f"e30.{payload}.fake", access_token="fake", refresh_token="fake", account_id="local")
    auth = dict(auth_mode="chatgpt", tokens=tokens, last_refresh=datetime.datetime.now(datetime.timezone.utc).isoformat())
    (fx.codex_home / "auth.json").write_text(json.dumps(auth))

    def catalog(handler, method):
        if handler.path == "/backend-api/ps/plugins/example/skills/probe" and method == "GET":
            data = dict(plugin_id="example", name="probe", skill_md_contents="fixture contents")
        else:
            data = dict(models=[], data=[])
        body = json.dumps(data).encode()
        handler.send_response(200)
        handler.send_header("Content-Type", "application/json")
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        handler.wfile.write(body)

    fx.server._record_and_respond = catalog
