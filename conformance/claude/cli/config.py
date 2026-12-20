"""Integration checks for cli.settings.sources and cli.settings with a disposable Claude home and local Messages API."""

MEMBERS = ['cli.settings', 'cli.settings.sources']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, requests, harnctl


def check(home, port):
    config = home / ".claude"
    config.mkdir()
    project = home / "project"
    (project / ".claude").mkdir(parents=True)
    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
    )

    def invoke(*args):
        return subprocess.run(
            args,
            cwd=project,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=20,
            text=True,
        )

    def cli(*args):
        p = invoke(*harnctl, *args)
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        return p.stdout

    caps = json.loads(cli("capabilities"))["result"]
    assert caps["version_match"], caps["installed_version"]
    sources_ref = caps["reference"]["cli.settings.sources"]
    assert (
        sources_ref["implemented"] is True
        and sources_ref["verified"] is True
        and sources_ref["available"] is True
        and sources_ref["parameter"] == "setting-sources"
    ), sources_ref
    settings_ref = caps["reference"]["cli.settings"]
    assert (
        settings_ref["implemented"] is True
        and settings_ref["verified"] is True
        and settings_ref["available"] is True
        and settings_ref["parameter"] == "settings"
    ), settings_ref

    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=caps["installed_version"],
        projects={str(project): dict(hasTrustDialogAccepted=True)},
    )))

    # Distinct models across user, project, and local sources.
    (config / "settings.json").write_text(json.dumps(dict(
        model="claude-haiku-4-5-20251001",
        effortLevel="low",
    )))
    (project / ".claude" / "settings.json").write_text(json.dumps(dict(
        model="claude-sonnet-4-6",
    )))
    (project / ".claude" / "settings.local.json").write_text(json.dumps(dict(
        model="claude-opus-4-6",
    )))

    extra_full = home / "extra-full.json"
    extra_full.write_text(json.dumps(dict(
        model="claude-sonnet-4-6",
        effortLevel="medium",
    )))
    extra_model = home / "extra-model.json"
    extra_model.write_text(json.dumps(dict(
        model="claude-sonnet-4-6",
    )))
    bad_json = home / "bad.json"
    bad_json.write_text("{not-json")
    array_json = home / "array.json"
    array_json.write_text("[1, 2, 3]")

    hook = home / "session-hook.py"
    hook.write_text(
        "#!/usr/bin/env python3\n"
        "import sys, json\n"
        "event = json.load(sys.stdin)['hook_event_name']\n"
        "print(json.dumps({'hookSpecificOutput':{'hookEventName':event,'additionalContext':'CONFIG_HOOK_OK'}}))\n"
    )
    hook.chmod(0o700)

    # Baseline without --setting-sources: local overrides project and user.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--", "-p", "baseline probe")
    assert [r.get("model") for r in requests] == ["claude-opus-4-6"], [r.get("model") for r in requests]

    # Positive: individual explicit setting sources.
    for source, expected_model in (
        ("user", "claude-haiku-4-5-20251001"),
        ("project", "claude-sonnet-4-6"),
        ("local", "claude-opus-4-6"),
    ):
        requests.clear()
        assert "local-ok" in cli("cli", "launch", "--setting-sources", source, "--", "-p", f"source {source}")
        models = [r.get("model") for r in requests]
        assert expected_model in models, (source, models)

    # Positive: combined sources exclude unselected local source while merging user + project.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--setting-sources", "user,project", "--", "-p", "combined sources")
    assert [r.get("model") for r in requests] == ["claude-sonnet-4-6"], [r.get("model") for r in requests]
    assert [r.get("output_config", {}).get("effort") for r in requests] == ["low"], requests

    # Positive: empty --setting-sources disables all file sources and matches native behavior.
    requests.clear()
    native_empty = invoke("claude", "--setting-sources", "", "-p", "native empty")
    assert native_empty.returncode == 0, native_empty.stderr
    native_empty_models = [r.get("model") for r in requests]
    assert native_empty_models and native_empty_models[0] not in (
        "claude-haiku-4-5-20251001",
        "claude-sonnet-4-6",
        "claude-opus-4-6",
    ), native_empty_models

    for flag_args in (("--setting-sources", ""), ("--setting-sources=",)):
        requests.clear()
        assert "local-ok" in cli("cli", "launch", *flag_args, "--", "-p", "empty sources")
        assert [r.get("model") for r in requests] == native_empty_models, (flag_args, requests)

    # Positive: --setting-sources composes with --on without breaking hook delivery.
    requests.clear()
    assert "local-ok" in cli(
        "cli", "launch",
        "--setting-sources",
        "",
        "--on",
        "SessionStart",
        str(hook),
        "--",
        "-p",
        "hook with empty sources",
    )
    assert [r.get("model") for r in requests] == native_empty_models
    assert any("CONFIG_HOOK_OK" in json.dumps(r.get("messages")) for r in requests), requests

    # Positive: --settings loads an explicit JSON settings file overriding file sources.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--settings", str(extra_full), "--", "-p", "settings file")
    assert [r.get("model") for r in requests] == ["claude-sonnet-4-6"], [r.get("model") for r in requests]
    assert [r.get("output_config", {}).get("effort") for r in requests] == ["medium"], requests

    # Positive: --settings composes with --setting-sources user (settings file overrides model, user keeps effort).
    requests.clear()
    assert "local-ok" in cli(
        "cli", "launch",
        "--setting-sources",
        "user",
        f"--settings={extra_model}",
        "--",
        "-p",
        "settings plus user",
    )
    assert [r.get("model") for r in requests] == ["claude-sonnet-4-6"], [r.get("model") for r in requests]
    assert [r.get("output_config", {}).get("effort") for r in requests] == ["low"], requests

    # Positive: --settings composes with empty --setting-sources (file applies, user effort is excluded).
    requests.clear()
    assert "local-ok" in cli(
        "cli", "launch",
        "--setting-sources",
        "",
        "--settings",
        str(extra_model),
        "--",
        "-p",
        "settings plus empty",
    )
    assert [r.get("model") for r in requests] == ["claude-sonnet-4-6"], [r.get("model") for r in requests]
    assert [r.get("output_config", {}).get("effort") for r in requests] != ["low"], requests

    # Negative: invalid --setting-sources invocations fail before launching Claude.
    for bad in (
        ("--setting-sources",),
        ("--setting-sources", "bogus", "--", "-p", "probe"),
        ("--setting-sources", "User", "--", "-p", "probe"),
        ("--setting-sources", "managed", "--", "-p", "probe"),
        ("--setting-sources", "user,", "--", "-p", "probe"),
        ("--setting-sources", ",user", "--", "-p", "probe"),
        ("--setting-sources", "user,,project", "--", "-p", "probe"),
        ("--setting-sources", "user, project", "--", "-p", "probe"),
        ("--setting-sources", "user,user", "--", "-p", "probe"),
        ("--setting-sources", "user", "-p", "missing-separator"),
        ("--setting-sources", "user", "--setting-sources", "project", "--", "-p", "probe"),
        ("--setting-sources", "user", "--", "--setting-sources", "project", "-p", "probe"),
        ("--setting-sources", "user", "--", "--setting-sources=project", "-p", "probe"),
    ):
        requests.clear()
        res = invoke(*harnctl, "cli", "launch", *bad)
        assert res.returncode != 0 and not res.stdout and not requests, (
            bad,
            res.returncode,
            res.stderr,
            requests,
        )

    # Negative: invalid --settings invocations and hook conflicts fail before launching Claude.
    for bad in (
        ("--settings",),
        ("--settings", "", "--", "-p", "probe"),
        ("--settings", '{"model":"claude-haiku-4-5-20251001"}', "--", "-p", "probe"),
        ("--settings", str(home), "--", "-p", "probe"),
        ("--settings", str(home / "missing.json"), "--", "-p", "probe"),
        ("--settings", str(bad_json), "--", "-p", "probe"),
        ("--settings", str(array_json), "--", "-p", "probe"),
        ("--settings", str(extra_model), "-p", "missing-separator"),
        ("--settings", str(extra_model), "--settings", str(extra_full), "--", "-p", "probe"),
        ("--settings", str(extra_model), "--", "--settings", str(extra_full), "-p", "probe"),
        ("--settings", str(extra_model), "--", "--settings={}", "-p", "probe"),
        ("--settings", str(extra_model), "--on", "SessionStart", str(hook), "--", "-p", "probe"),
        ("--on", "SessionStart", str(hook), "--settings", str(extra_model), "--", "-p", "probe"),
    ):
        requests.clear()
        res = invoke(*harnctl, "cli", "launch", *bad)
        assert res.returncode != 0 and not res.stdout and not requests, (
            bad,
            res.returncode,
            res.stderr,
            requests,
        )

    print("cli.settings.sources and cli.settings positive, composable and negative checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
