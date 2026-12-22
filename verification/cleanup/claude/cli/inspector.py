"""Compare native and wrapped inspector sockets after normal interactive exit."""
MEMBERS = ["launch.inspect-socket"]

import os
from pathlib import Path
import socket
import tempfile

from verification.fixtures.claude.inspector_fixture import (
    HARNCTL_RAW, TRACE_ARG, LoopbackMessagesServer, harnctl_with_trace, managed_tui,
)
from verification.fixtures.claude.launch_fixture import prepare_workspace


def after_exit(root, server, wrapped):
    ws = prepare_workspace(root, server, "inspector cleanup", {})
    sock = root / "probe.sock"
    if wrapped:
        cli = harnctl_with_trace(TRACE_ARG) if TRACE_ARG else HARNCTL_RAW
        cmd = [*cli, "cli", "launch", "--inspect-socket", str(sock)]
    else:
        ws["env"]["BUN_INSPECT"] = f"ws+unix://{sock}"
        cmd = ["claude"]
    with managed_tui(ws["project"], ws["env"], cmd=cmd) as (proc, master, _, _):
        assert sock.is_socket()
        with socket.socket(socket.AF_UNIX) as probe:
            probe.settimeout(1)
            probe.connect(str(sock))
        inode = sock.stat().st_ino
        os.write(master, b"/exit\r")
        assert proc.wait(timeout=10) == 0
    if not sock.exists():
        return "absent"
    assert sock.is_socket() and sock.stat().st_ino == inode
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(1)
        try:
            client.connect(str(sock))
        except ConnectionRefusedError:
            return "unreachable socket"
    raise AssertionError("inspector still reachable after client exit")


with tempfile.TemporaryDirectory(dir="/tmp") as tmp, LoopbackMessagesServer() as server:
    native = after_exit(Path(tmp).resolve() / "native", server, False)
    wrapped = after_exit(Path(tmp).resolve() / "wrapped", server, True)
    print(f"Inspector exit: native={native}, wrapped={wrapped}")
    assert native == wrapped
