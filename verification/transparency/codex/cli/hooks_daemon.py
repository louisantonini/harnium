"""Transparency check for default launch daemon selection under codex cli launch --on --trust-hooks."""

MEMBERS = ["launch.control.on", "launch.control.trust_hooks"]

import copy
from pathlib import Path
import secrets
import shutil
import signal
import sys

sys.dont_write_bytecode = True

from verification.fixtures.codex.hooks_transparency_fixture import (
    BASE_HOOKS,
    compare_delivery_observations,
    run_launch_probe,
)

SCRIPT_DEADLINE_S = 90
EXPECTED_MANAGED_MODES = {label: ["managed-daemon"] for _, _, _, _, label in BASE_HOOKS}
EXPECTED_WRAPPED_SEQ = ["base_ss_1", "base_ss_2", "extra_ss", "base_ups"]


def assert_managed_baseline(native: dict) -> None:
    """Ensure the native default launch actually ran all baseline hooks under a managed daemon."""
    daemon_pid = native.get("daemon_pid")
    assert isinstance(daemon_pid, int) and daemon_pid > 1, f"missing native managed daemon.pid: {native!r}"
    assert native.get("daemon_socket_present") is True, f"missing native managed daemon control socket: {native!r}"
    assert native.get("parent_modes") == EXPECTED_MANAGED_MODES, (
        f"native baseline did not run all hooks in managed-daemon mode: {native.get('parent_modes')!r}"
    )
    expected_pids = {label: [daemon_pid] for label in EXPECTED_MANAGED_MODES}
    assert native.get("parent_pids") == expected_pids, (
        f"native baseline hook parent PIDs {native.get('parent_pids')!r} != daemon.pid {daemon_pid}"
    )


def compare_daemon_observations(native: dict, wrapped: dict) -> None:
    """Assert native managed-daemon baseline parity and parent-mode equivalence for --on --trust-hooks."""
    assert_managed_baseline(native)
    compare_delivery_observations(native, wrapped)
    assert wrapped["seq"] == EXPECTED_WRAPPED_SEQ, (
        f"unexpected marker order/multiplicity in wrapped launch: {wrapped['seq']!r} != {EXPECTED_WRAPPED_SEQ!r}"
    )
    if (
        wrapped.get("parent_modes") != native["parent_modes"]
        or wrapped.get("daemon_socket_present") is not True
        or wrapped.get("daemon_pid") is None
    ):
        raise AssertionError(
            "default launch daemon selection divergence for --on --trust-hooks: "
            f"native parent_modes={native['parent_modes']!r} "
            f"(daemon_pid={native['daemon_pid']}, daemon_socket={native['daemon_socket_present']}), "
            f"wrapped parent_modes={wrapped.get('parent_modes')!r} "
            f"(daemon_pid={wrapped.get('daemon_pid')}, daemon_socket={wrapped.get('daemon_socket_present')}); "
            "instrumented launch bypassed Codex managed daemon"
        )


def verify_negative_controls(native: dict) -> None:
    """Verify compare_daemon_observations accepts parity and rejects baseline/order/daemon perturbations."""
    parity = copy.deepcopy(native)
    parity["extra_calls"] = 1
    parity["extra_in_dev"] = True
    parity["seq"] = list(EXPECTED_WRAPPED_SEQ)
    compare_daemon_observations(native, parity)

    non_managed_native = copy.deepcopy(native)
    non_managed_native["parent_modes"]["base_ss_1"] = ["non-daemon"]

    no_socket_native = copy.deepcopy(native)
    no_socket_native["daemon_socket_present"] = False

    non_daemon_wrapped = copy.deepcopy(parity)
    non_daemon_wrapped["parent_modes"] = {label: ["non-daemon"] for label in EXPECTED_MANAGED_MODES}

    dropped_trusted = copy.deepcopy(parity)
    dropped_trusted["seq"] = ["base_ss_1", "extra_ss", "base_ups"]

    reordered_trusted = copy.deepcopy(parity)
    reordered_trusted["seq"] = ["base_ss_2", "base_ss_1", "extra_ss", "base_ups"]

    duplicate_trusted = copy.deepcopy(parity)
    duplicate_trusted["seq"] = ["base_ss_1", "base_ss_2", "extra_ss", "base_ups", "base_ups"]

    missing_extra = copy.deepcopy(parity)
    missing_extra["extra_calls"] = 0
    missing_extra["extra_in_dev"] = False
    missing_extra["seq"] = ["base_ss_1", "base_ss_2", "base_ups"]

    altered_prompt = copy.deepcopy(parity)
    altered_prompt["user_prompts"] = ["ALTERED_PROMPT"]

    controls = (
        ("non_managed_native_mode", non_managed_native, parity),
        ("missing_native_daemon_socket", no_socket_native, parity),
        ("wrapped_parent_mode_divergence", native, non_daemon_wrapped),
        ("dropped_trusted_marker", native, dropped_trusted),
        ("reordered_trusted_markers", native, reordered_trusted),
        ("duplicate_trusted_marker", native, duplicate_trusted),
        ("missing_extra_hook", native, missing_extra),
        ("altered_prompt", native, altered_prompt),
    )
    for label, nat_case, wrp_case in controls:
        try:
            compare_daemon_observations(nat_case, wrp_case)
        except AssertionError:
            continue
        raise AssertionError(f"negative control {label!r} unexpectedly passed")


def main() -> None:
    signal.signal(
        signal.SIGALRM,
        lambda *_: (_ for _ in ()).throw(TimeoutError(f"transparency cli/hooks_daemon exceeded {SCRIPT_DEADLINE_S}s")),
    )
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        binary = Path(sys.argv[1]).resolve(strict=True)
        trace = Path(sys.argv[2]).resolve()
        codex_which = shutil.which("codex")
        assert codex_which, "codex binary not found on PATH"
        codex_bin = Path(codex_which).resolve(strict=True)
        prompt = f"transparency-daemon-probe-{secrets.token_hex(4)}"
        extra_tag = f"TRANSPARENCY_EXTRA_SS_{secrets.token_hex(4)}"
        native = run_launch_probe(
            binary, codex_bin, trace, prompt, extra_tag, wrapped=False, no_daemon=False, record_parents=True,
        )
        wrapped = run_launch_probe(
            binary, codex_bin, trace, prompt, extra_tag, wrapped=True, no_daemon=False, record_parents=True,
        )
        verify_negative_controls(native)
        compare_daemon_observations(native, wrapped)
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
