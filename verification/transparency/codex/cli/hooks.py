"""Transparency check for codex cli launch --on SessionStart --trust-hooks (--no-daemon)."""

MEMBERS = ["launch.control.on"]

from pathlib import Path
import secrets
import shutil
import sys

sys.dont_write_bytecode = True

from verification.fixtures.codex.hooks_transparency_fixture import (
    compare_delivery_observations,
    run_launch_probe,
)


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace = Path(sys.argv[2]).resolve()
    codex_which = shutil.which("codex")
    assert codex_which, "codex binary not found on PATH"
    codex_bin = Path(codex_which).resolve(strict=True)
    prompt = f"transparency-probe-{secrets.token_hex(4)}"
    extra_tag = f"TRANSPARENCY_EXTRA_SS_{secrets.token_hex(4)}"
    native = run_launch_probe(binary, codex_bin, trace, prompt, extra_tag, wrapped=False, no_daemon=True)
    wrapped = run_launch_probe(binary, codex_bin, trace, prompt, extra_tag, wrapped=True, no_daemon=True)
    compare_delivery_observations(native, wrapped)


if __name__ == "__main__":
    main()
