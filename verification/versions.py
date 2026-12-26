"""Discover and parse installed harness CLI versions in isolation."""

import os
import re
import shutil
import subprocess
import tempfile

_EXECUTABLES = {
    "claude": "claude",
    "codex": "codex",
    "antigravity": "agy",
}

_VERSION_RE = re.compile(r"\d+(?:\.\d+)+(?:[+-][0-9A-Za-z.-]+)?")


def _parse_version(harness: str, raw: str) -> str:
    text = raw.strip()
    if not text:
        raise ValueError(f"empty version output for {harness}")
    if "\n" in text or "\r" in text:
        raise ValueError(f"malformed {harness} version output: {text!r}")

    if harness == "claude":
        if text.endswith(" (Claude Code)"):
            candidate = text[: -len(" (Claude Code)")].strip()
        else:
            candidate = text
    elif harness == "codex":
        parts = text.split()
        if len(parts) == 1:
            candidate = parts[0]
        elif len(parts) == 2 and parts[0] in ("codex-cli", "codex"):
            candidate = parts[1]
        else:
            raise ValueError(f"malformed codex version output: {text!r}")
    elif harness == "antigravity":
        candidate = text
    else:
        raise ValueError(f"unsupported harness {harness!r}")

    if not _VERSION_RE.fullmatch(candidate):
        raise ValueError(f"malformed {harness} version output: {text!r}")
    return candidate


def installed_version(harness: str) -> str:
    """Return the bare installed CLI version for a supported harness."""
    if harness not in _EXECUTABLES:
        raise ValueError(f"unsupported harness {harness!r}")

    exe = _EXECUTABLES[harness]
    path_env = os.environ.get("PATH", "")
    resolved = shutil.which(exe, path=path_env)
    if resolved is None:
        raise FileNotFoundError(f"executable {exe!r} not found in PATH")
    resolved = os.path.abspath(resolved)

    with tempfile.TemporaryDirectory() as home:
        env = {
            "PATH": path_env,
            "HOME": home,
            "CLAUDE_CONFIG_DIR": home,
            "CODEX_HOME": home,
            "XDG_CONFIG_HOME": home,
            "DISABLE_AUTOUPDATER": "1",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
            "ANTHROPIC_BASE_URL": "http://127.0.0.1:1",
        }
        raw = subprocess.check_output(
            [resolved, "--version"],
            cwd=home,
            env=env,
            text=True,
            stdin=subprocess.DEVNULL,
            timeout=20,
        )

    return _parse_version(harness, raw)
