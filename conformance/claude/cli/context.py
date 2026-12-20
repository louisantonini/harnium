"""Integration checks for cli.system-prompt and cli.system-prompt.append with a disposable Claude home and local Messages API."""

MEMBERS = ['cli.system-prompt', 'cli.system-prompt.append']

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


def system_text(reqs):
    parts = []
    for req in reqs:
        system = req.get("system")
        if isinstance(system, str):
            parts.append(system)
        elif isinstance(system, list):
            parts.extend(block.get("text", "") for block in system if isinstance(block, dict))
    return "\n".join(parts)


def check(home, port):
    config = home / ".claude"
    config.mkdir()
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
            cwd=home,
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

    replace_ref = caps["reference"]["cli.system-prompt"]
    assert (
        replace_ref["implemented"] is True
        and replace_ref["verified"] is True
        and replace_ref["available"] is True
        and replace_ref["parameter"] == "system-prompt"
        and "--system-prompt-file" in replace_ref["source"]
    ), replace_ref

    append_ref = caps["reference"]["cli.system-prompt.append"]
    assert (
        append_ref["implemented"] is True
        and append_ref["verified"] is True
        and append_ref["available"] is True
        and append_ref["parameter"] == "append-system-prompt"
        and "--append-system-prompt-file" in append_ref["source"]
    ), append_ref

    launch_inputs = {inp["name"] for inp in caps["reference"]["launch"]["contract"]["inputs"]}
    for expected_input in (
        "system-prompt",
        "system-prompt-file",
        "append-system-prompt",
        "append-system-prompt-file",
    ):
        assert expected_input in launch_inputs, launch_inputs

    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)},
    )))

    spaced_dir = home / "dir with space"
    spaced_dir.mkdir()

    replace_marker = "HARNCTL_REPLACE_MARKER_4A7E2D"
    replace_text = f"Follow only this replacement instruction: {replace_marker}\nPreserve $literal 'quotes'."
    replace_file_marker = "HARNCTL_REPLACE_FILE_MARKER_8C1B5F"
    replace_file_text = f"File replacement instruction: {replace_file_marker}\nKeep $literal 'quotes'."
    replace_file = spaced_dir / "replace prompt.txt"
    replace_file.write_text(replace_file_text)

    append_marker = "HARNCTL_APPEND_MARKER_9F3C7A"
    append_text = f"Follow this extra instruction: {append_marker}\nPreserve $literal 'quotes'."
    append_file_marker = "HARNCTL_APPEND_FILE_MARKER_2D6E9C"
    append_file_text = f"File appended instruction: {append_file_marker}\nKeep $literal 'quotes'."
    append_file = spaced_dir / "append prompt.txt"
    append_file.write_text(append_file_text)

    default_marker = "You are an agent working with the user toward their goals"

    # Baseline default system prompt without system prompt controls.
    requests.clear()
    baseline_out = cli("cli", "launch", "--", "-p", "baseline probe")
    assert "local-ok" in baseline_out, baseline_out
    baseline_sys = system_text(requests)
    assert baseline_sys and default_marker in baseline_sys, len(baseline_sys)
    for m in (replace_marker, replace_file_marker, append_marker, append_file_marker):
        assert m not in baseline_sys

    # --- cli.system-prompt (--system-prompt) ---
    requests.clear()
    out = cli("cli", "launch", "--system-prompt", replace_text, "--", "-p", "replace probe")
    assert "local-ok" in out, out
    replaced_sys = system_text(requests)
    messages_json = json.dumps([r.get("messages") for r in requests])
    assert replace_text in replaced_sys, replaced_sys
    assert replace_marker not in messages_json
    assert default_marker not in replaced_sys
    assert len(replaced_sys) < len(baseline_sys), (len(replaced_sys), len(baseline_sys))

    # Composable with other launch controls and =value form.
    requests.clear()
    composed_replace = f"COMPOSED_{replace_marker}"
    out = cli(
        "cli", "launch",
        "--model",
        "claude-sonnet-4-6",
        f"--system-prompt={composed_replace}",
        "--",
        "-p",
        "composed replace probe",
    )
    assert "local-ok" in out, out
    assert "claude-sonnet-4-6" in [r.get("model") for r in requests]
    composed_sys = system_text(requests)
    assert composed_replace in composed_sys and default_marker not in composed_sys

    # Native -- passthrough still works when launch control is not used.
    requests.clear()
    passthrough_replace = f"PASSTHROUGH_{replace_marker}"
    out = cli("cli", "launch", "--", "--system-prompt", passthrough_replace, "-p", "passthrough replace probe")
    assert "local-ok" in out, out
    pt_sys = system_text(requests)
    assert passthrough_replace in pt_sys and default_marker not in pt_sys

    # --- cli.system-prompt (--system-prompt-file) ---
    requests.clear()
    out = cli("cli", "launch", "--system-prompt-file", str(replace_file), "--", "-p", "replace file probe")
    assert "local-ok" in out, out
    replaced_file_sys = system_text(requests)
    messages_json = json.dumps([r.get("messages") for r in requests])
    assert replace_file_text in replaced_file_sys, replaced_file_sys
    assert replace_file_marker not in messages_json
    assert default_marker not in replaced_file_sys
    assert len(replaced_file_sys) < len(baseline_sys), (len(replaced_file_sys), len(baseline_sys))

    # Composable with other launch controls and =value form.
    requests.clear()
    out = cli(
        "cli", "launch",
        "--model",
        "claude-sonnet-4-6",
        f"--system-prompt-file={replace_file}",
        "--",
        "-p",
        "composed replace file probe",
    )
    assert "local-ok" in out, out
    assert "claude-sonnet-4-6" in [r.get("model") for r in requests]
    composed_file_sys = system_text(requests)
    assert replace_file_text in composed_file_sys and default_marker not in composed_file_sys

    # Native -- passthrough still works when launch control is not used.
    requests.clear()
    out = cli("cli", "launch", "--", "--system-prompt-file", str(replace_file), "-p", "passthrough replace file probe")
    assert "local-ok" in out, out
    pt_file_sys = system_text(requests)
    assert replace_file_text in pt_file_sys and default_marker not in pt_file_sys

    # --- cli.system-prompt.append (--append-system-prompt) ---
    requests.clear()
    out = cli("cli", "launch", "--append-system-prompt", append_text, "--", "-p", "append probe")
    assert "local-ok" in out, out
    appended_sys = system_text(requests)
    messages_json = json.dumps([r.get("messages") for r in requests])
    assert append_text in appended_sys, appended_sys[-200:]
    assert append_marker not in messages_json
    assert default_marker in appended_sys and "You are Claude Code" in appended_sys
    assert len(appended_sys) >= len(baseline_sys) + len(append_marker), (len(appended_sys), len(baseline_sys))

    # Composable with other launch controls and =value form.
    requests.clear()
    composed_append = f"COMPOSED_{append_marker}"
    out = cli(
        "cli", "launch",
        "--model",
        "claude-sonnet-4-6",
        f"--append-system-prompt={composed_append}",
        "--",
        "-p",
        "composed append probe",
    )
    assert "local-ok" in out, out
    assert "claude-sonnet-4-6" in [r.get("model") for r in requests]
    composed_sys = system_text(requests)
    assert composed_append in composed_sys and default_marker in composed_sys

    # Native -- passthrough still works when launch control is not used.
    requests.clear()
    passthrough_append = f"PASSTHROUGH_{append_marker}"
    out = cli("cli", "launch", "--", "--append-system-prompt", passthrough_append, "-p", "passthrough append probe")
    assert "local-ok" in out, out
    assert passthrough_append in system_text(requests)

    # --- cli.system-prompt.append (--append-system-prompt-file) ---
    requests.clear()
    out = cli("cli", "launch", "--append-system-prompt-file", str(append_file), "--", "-p", "append file probe")
    assert "local-ok" in out, out
    appended_file_sys = system_text(requests)
    messages_json = json.dumps([r.get("messages") for r in requests])
    assert append_file_text in appended_file_sys, appended_file_sys[-200:]
    assert append_file_marker not in messages_json
    assert default_marker in appended_file_sys and "You are Claude Code" in appended_file_sys
    assert len(appended_file_sys) >= len(baseline_sys) + len(append_file_marker), (
        len(appended_file_sys),
        len(baseline_sys),
    )

    # Composable with other launch controls and =value form.
    requests.clear()
    out = cli(
        "cli", "launch",
        "--model",
        "claude-sonnet-4-6",
        f"--append-system-prompt-file={append_file}",
        "--",
        "-p",
        "composed append file probe",
    )
    assert "local-ok" in out, out
    assert "claude-sonnet-4-6" in [r.get("model") for r in requests]
    composed_append_file_sys = system_text(requests)
    assert append_file_text in composed_append_file_sys and default_marker in composed_append_file_sys

    # Native -- passthrough still works when launch control is not used.
    requests.clear()
    out = cli("cli", "launch", "--", "--append-system-prompt-file", str(append_file), "-p", "passthrough append file probe")
    assert "local-ok" in out, out
    pt_append_file_sys = system_text(requests)
    assert append_file_text in pt_append_file_sys and default_marker in pt_append_file_sys

    # --- Negative: rejected inputs and conflicting flags fail before launching Claude ---
    empty_file = home / "empty.txt"
    empty_file.write_text("")
    blank_file = home / "blank.txt"
    blank_file.write_text("   \n\t ")
    ctrl_file = home / "ctrl.txt"
    ctrl_file.write_text("bad\x1bprompt")
    missing_file = home / "missing.txt"
    prompt_file = str(replace_file)

    for flag, valid_val in (
        ("--system-prompt", replace_marker),
        ("--append-system-prompt", append_marker),
    ):
        for bad in (
            (),
            ("",),
            ("   \n\t ",),
            ("bad\x1bprompt",),
            (valid_val, "-p", "missing-separator"),
            (valid_val, flag, "duplicate", "--", "-p", "probe"),
            (valid_val, "--system-prompt", "conflict", "--", "-p", "probe"),
            (valid_val, "--system-prompt-file", prompt_file, "--", "-p", "probe"),
            (valid_val, "--append-system-prompt", "conflict", "--", "-p", "probe"),
            (valid_val, "--append-system-prompt-file", prompt_file, "--", "-p", "probe"),
            (valid_val, "--", "--system-prompt", "override", "-p", "probe"),
            (valid_val, "--", "--system-prompt=override", "-p", "probe"),
            (valid_val, "--", "--system-prompt-file", prompt_file, "-p", "probe"),
            (valid_val, "--", f"--system-prompt-file={prompt_file}", "-p", "probe"),
            (valid_val, "--", "--append-system-prompt", "override", "-p", "probe"),
            (valid_val, "--", "--append-system-prompt=override", "-p", "probe"),
            (valid_val, "--", "--append-system-prompt-file", prompt_file, "-p", "probe"),
            (valid_val, "--", f"--append-system-prompt-file={prompt_file}", "-p", "probe"),
        ):
            requests.clear()
            res = invoke(*harnctl, "cli", "launch", flag, *bad)
            assert res.returncode != 0 and not res.stdout and not requests, (
                flag,
                bad,
                res.returncode,
                res.stderr,
                requests,
            )

    for flag, valid_file in (
        ("--system-prompt-file", str(replace_file)),
        ("--append-system-prompt-file", str(append_file)),
    ):
        for bad in (
            (),
            ("",),
            ("   ",),
            ("bad\x1bpath",),
            (str(missing_file), "--", "-p", "probe"),
            (str(spaced_dir), "--", "-p", "probe"),
            (str(empty_file), "--", "-p", "probe"),
            (str(blank_file), "--", "-p", "probe"),
            (str(ctrl_file), "--", "-p", "probe"),
            (valid_file, "-p", "missing-separator"),
            (valid_file, flag, valid_file, "--", "-p", "probe"),
            (valid_file, "--system-prompt", "conflict", "--", "-p", "probe"),
            (valid_file, "--system-prompt-file", prompt_file, "--", "-p", "probe"),
            (valid_file, "--append-system-prompt", "conflict", "--", "-p", "probe"),
            (valid_file, "--append-system-prompt-file", str(append_file), "--", "-p", "probe"),
            (valid_file, "--", "--system-prompt", "override", "-p", "probe"),
            (valid_file, "--", "--system-prompt=override", "-p", "probe"),
            (valid_file, "--", "--system-prompt-file", prompt_file, "-p", "probe"),
            (valid_file, "--", f"--system-prompt-file={prompt_file}", "-p", "probe"),
            (valid_file, "--", "--append-system-prompt", "override", "-p", "probe"),
            (valid_file, "--", "--append-system-prompt=override", "-p", "probe"),
            (valid_file, "--", "--append-system-prompt-file", str(append_file), "-p", "probe"),
            (valid_file, "--", f"--append-system-prompt-file={append_file}", "-p", "probe"),
        ):
            requests.clear()
            res = invoke(*harnctl, "cli", "launch", flag, *bad)
            assert res.returncode != 0 and not res.stdout and not requests, (
                flag,
                bad,
                res.returncode,
                res.stderr,
                requests,
            )

    print("cli.system-prompt and cli.system-prompt.append (inline & file) positive, composable, passthrough and negative checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
