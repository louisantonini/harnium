"""Check CLI non-interactive print mode across normal formats, timeout expiry, abrupt termination, sibling isolation, and native parity."""
MEMBERS = ["launch.print", "launch.print.output-format", "launch.print.timeout"]

import json
from pathlib import Path
import secrets
import signal
import subprocess
import sys
import tempfile

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    descendants_of,
    isolated_env,
    normalized_home_entries,
    ps_info,
    seed_gemini_cli_home,
    wait_for_exit,
)


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_path = Path(sys.argv[2]).resolve()
    cli = [binary, "antigravity", f"--trace={trace_path}", "cli", "print"]
    setup_cli = [binary, "antigravity", "cli", "print"]

    with (
        tempfile.TemporaryDirectory(prefix="harnctl-cu-print-") as work,
        HoldableGeminiServer(response_text="PRINT_LOOPBACK_OK") as srv,
    ):
        root = Path(work).resolve()
        home_wrapped = root / "home_wrapped"
        home_native = root / "home_native"
        tmp = root / "tmp"
        project = root / "project"
        for d in (home_wrapped, home_native, tmp, project):
            d.mkdir()
        (project / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")
        seed_gemini_cli_home(home_wrapped)
        seed_gemini_cli_home(home_native)

        env_wrapped = isolated_env(home_wrapped, tmp, base_url=srv.url)
        env_native = isolated_env(home_native, tmp, base_url=srv.url)
        before_project = snapshot(project)

        # Validation failures must fail before hitting loopback server.
        req_before = srv.snapshot_len()
        for bad_args in (["--text", "   "], ["--text", "hi", "--timeout", "0s"]):
            bad = subprocess.run(
                [*cli, *bad_args],
                cwd=project,
                env=env_wrapped,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
            )
            assert bad.returncode != 0 and not bad.stdout, bad
        assert srv.snapshot_len() == req_before

        # Direct native vs wrapped JSON comparison.
        nat_token = f"NAT_{secrets.token_hex(4)}"
        nat_proc = subprocess.run(
            ["agy", f"--print={nat_token}", "--output-format=json", "--print-timeout=15s"],
            cwd=project,
            env=env_native,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=25,
            check=True,
        )
        nat_doc = json.loads(nat_proc.stdout)
        assert nat_doc["status"] == "SUCCESS" and nat_doc["response"].strip() == "PRINT_LOOPBACK_OK", nat_doc

        wrp_token = f"WRP_{secrets.token_hex(4)}"
        wrp_proc = subprocess.run(
            [*cli, "--text", wrp_token, "--output-format", "json", "--timeout", "15s"],
            cwd=project,
            env=env_wrapped,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=25,
            check=True,
        )
        wrp_doc = json.loads(wrp_proc.stdout)
        assert wrp_doc["status"] == "SUCCESS" and wrp_doc["response"].strip() == "PRINT_LOOPBACK_OK", wrp_doc
        assert wrp_doc["num_turns"] == nat_doc["num_turns"] == 1
        assert any(wrp_token in json.dumps(body) for _, body in srv.requests), srv.requests

        # Default options (no --output-format or --timeout).
        default_proc = subprocess.run(
            [*cli, "--text", "DEFAULT_FMT"],
            cwd=project,
            env=env_wrapped,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=25,
            check=True,
        )
        assert default_proc.stdout.strip() == "PRINT_LOOPBACK_OK", default_proc.stdout

        # Text and stream-json formats.
        txt_proc = subprocess.run(
            [*cli, "--text", "TEXT_FMT", "--output-format", "text", "--timeout", "15s"],
            cwd=project,
            env=env_wrapped,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=25,
            check=True,
        )
        assert txt_proc.stdout.strip() == "PRINT_LOOPBACK_OK", txt_proc.stdout

        stream_proc = subprocess.run(
            [*cli, "--text", "STREAM_FMT", "--output-format", "stream-json", "--timeout", "15s"],
            cwd=project,
            env=env_wrapped,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=25,
            check=True,
        )
        stream_rows = [json.loads(line) for line in stream_proc.stdout.splitlines() if line.strip()]
        assert stream_rows and any("PRINT_LOOPBACK_OK" in json.dumps(r) for r in stream_rows), stream_rows

        # Timeout expiration cleanup: native vs wrapped --timeout 1s on held server.
        srv.hold = True
        srv.hold_all = True
        try:
            srv.entered.clear()
            srv.release.clear()
            nat_to = subprocess.run(
                ["agy", "--print=CLEANUP_TO_NAT", "--output-format=json", "--print-timeout=1s"],
                cwd=project,
                env=env_native,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=15,
            )
            srv.release.set()

            srv.entered.clear()
            srv.release.clear()
            wrp_to = subprocess.run(
                [*cli, "--text", "CLEANUP_TO_WRP", "--output-format", "json", "--timeout", "1s"],
                cwd=project,
                env=env_wrapped,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=15,
            )
            srv.release.set()
        finally:
            srv.release.set()
            srv.hold = False
            srv.hold_all = False
        assert nat_to.returncode == wrp_to.returncode == 3, (nat_to.returncode, wrp_to.returncode, wrp_to.stderr)
        assert json.loads(wrp_to.stdout)["finished_reason"] == "print_timeout"
        assert not list(tmp.glob("harnctl-*"))

        # Gated loss cases: SIGTERM, SIGKILL, stdout disconnect.
        for loss in ("SIGTERM", "SIGKILL", "disconnect"):
            srv.entered.clear()
            srv.release.clear()
            srv.hold = True
            srv.hold_all = True
            tracked = []
            with subprocess.Popen(
                [*setup_cli, "--text", f"LOSS_{loss}", "--output-format", "json", "--timeout", "25s"],
                cwd=project,
                env=env_wrapped,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            ) as proc:
                try:
                    assert srv.entered.wait(timeout=15), f"{loss}: never reached loopback server"
                    info = ps_info(proc.pid)
                    assert info is not None and "antigravity" in info["command"], info
                    tracked = descendants_of(proc.pid)
                    if loss == "SIGTERM":
                        proc.send_signal(signal.SIGTERM)
                        rc = proc.wait(timeout=10)
                        assert rc in (0, 1, 143, -signal.SIGTERM), rc
                    elif loss == "SIGKILL":
                        proc.send_signal(signal.SIGKILL)
                        rc = proc.wait(timeout=10)
                        assert rc == -signal.SIGKILL, rc
                    else:
                        # In print mode, agy writes to stdout once the turn produces output.
                        assert proc.stdout is not None
                        proc.stdout.close()
                        srv.release.set()
                        rc = proc.wait(timeout=10)
                        assert rc in (0, 1, -signal.SIGPIPE), rc
                finally:
                    srv.release.set()
                    srv.hold = False
                    srv.hold_all = False
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
            wait_for_exit(proc.pid)
            for row in tracked:
                wait_for_exit(row["pid"])
            assert not list(tmp.glob("harnctl-*"))

        # Sibling isolation: SIGKILLing target does not disrupt concurrent native agy --print in same project/home.
        with HoldableGeminiServer(response_text="SIBLING_OK") as sib_srv:
            sib_env = isolated_env(home_wrapped, tmp, base_url=sib_srv.url)
            sib_srv.hold = True
            sib_srv.hold_all = True
            srv.entered.clear()
            srv.release.clear()
            srv.hold = True
            srv.hold_all = True

            sib_proc = subprocess.Popen(
                ["agy", "--print=SIBLING_TURN", "--output-format=json", "--print-timeout=25s"],
                cwd=project,
                env=sib_env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            tgt_proc = subprocess.Popen(
                [*setup_cli, "--text", "TARGET_KILL", "--output-format", "json", "--timeout", "25s"],
                cwd=project,
                env=env_wrapped,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            tgt_pid = None
            try:
                assert sib_srv.entered.wait(timeout=15), "sibling never reached server"
                assert srv.entered.wait(timeout=15), "target never reached server"
                tgt_pid = tgt_proc.pid
                tgt_proc.kill()
                assert tgt_proc.wait(timeout=5) == -signal.SIGKILL
                wait_for_exit(tgt_pid)
                srv.release.set()

                assert sib_proc.poll() is None, "sibling exited unexpectedly"
                sib_srv.release.set()
                sib_out, sib_err = sib_proc.communicate(timeout=20)
                assert sib_proc.returncode == 0, sib_err
                assert json.loads(sib_out)["response"].strip() == "SIBLING_OK", sib_out
            finally:
                srv.release.set()
                sib_srv.release.set()
                for p in (sib_proc, tgt_proc):
                    if p.poll() is None:
                        p.kill()
                        p.wait(timeout=5)

        assert snapshot(project) == before_project
        assert not list(tmp.glob("harnctl-*"))
        wrapped_home = normalized_home_entries(home_wrapped)
        native_home = normalized_home_entries(home_native)
        assert wrapped_home == native_home, (
            f"home write mismatch: extra={sorted(wrapped_home - native_home)} missing={sorted(native_home - wrapped_home)}"
        )


if __name__ == "__main__":
    main()
