"""Inspect the native permission mode before any overrides."""
from cli.permission_mode import launch_and_inspect, assert_meta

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
    assert res["turn_active"] is False, res
    assert res["overlay_active"] is False, res
    assert isinstance(res["rule_counts"]["allow"], int), res
    assert isinstance(res["rule_counts"]["deny"], int), res
    assert isinstance(res["rule_counts"]["ask"], int), res


check()
