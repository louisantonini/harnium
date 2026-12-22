"""Inspect the native permission mode and full rule/directory context."""
import json
from pathlib import Path
import tempfile
from verification.fixtures.claude.permission_mode_fixture import assert_meta, launch_and_inspect

MEMBERS = ["permission.mode"]


def check():
    default_doc = launch_and_inspect()
    assert_meta(default_doc)
    res = default_doc["result"]
    assert res["mode"] in ("default", "auto", "manual"), res
    assert res["mode_known"] is True, res
    assert res["mode_status"] == "known", res
    assert res["bypass_available"] is False, res
    assert res["pending_approval_prompt"] is False, res
    assert res["pending_sandbox_request"] is False, res
    assert res["sandbox_request"] is None, res
    assert res["turn_active"] is False, res
    assert res["overlay_active"] is False, res
    assert isinstance(res["rule_counts"]["allow"], int), res
    assert isinstance(res["rule_counts"]["deny"], int), res
    assert isinstance(res["rule_counts"]["ask"], int), res
    assert isinstance(res["rules"]["allow"], dict), res
    assert isinstance(res["rules"]["deny"], dict), res
    assert isinstance(res["rules"]["ask"], dict), res
    assert isinstance(res["additional_working_directories"], dict), res
    assert isinstance(res["mcp_overrides"], dict), res
    assert isinstance(res["extra_context"], dict), res
    assert res["omitted_fields"] == [], res

    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-perm-dir-") as tmp_dir:
        extra = Path(tmp_dir).resolve()
        extra_dir = extra / "extra-ws"
        extra_dir.mkdir(mode=0o700)
        settings_file = extra / "settings.json"
        settings_file.write_text(
            json.dumps(
                {
                    "permissions": {
                        "allow": ["Read", "Bash(git status:*)"],
                        "deny": ["Bash(rm -rf:*)"],
                        "ask": ["Write"],
                        "additionalDirectories": [str(extra_dir)],
                    }
                }
            )
        )
        scoped_doc = launch_and_inspect(["--settings", str(settings_file)])
        assert_meta(scoped_doc)
        scoped = scoped_doc["result"]
        assert scoped["rule_counts"]["allow"] >= 2, scoped
        assert scoped["rule_counts"]["deny"] >= 1, scoped
        assert scoped["rule_counts"]["ask"] >= 1, scoped
        assert scoped["rule_counts"]["additional_working_directories"] >= 1, scoped
        assert str(extra_dir) in scoped["additional_working_directories"], scoped
        allow_flat = [r for entries in scoped["rules"]["allow"].values() for r in entries]
        deny_flat = [r for entries in scoped["rules"]["deny"].values() for r in entries]
        ask_flat = [r for entries in scoped["rules"]["ask"].values() for r in entries]
        assert "Read" in allow_flat and "Bash(git status:*)" in allow_flat, scoped
        assert "Bash(rm -rf:*)" in deny_flat, scoped
        assert "Write" in ask_flat, scoped


check()
