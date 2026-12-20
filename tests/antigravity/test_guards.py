"""Run CLI checks with isolated ACP peers."""
import os
from pathlib import Path
import subprocess
import sys
import unittest

root = Path(__file__).resolve().parents[2]
binary = Path(os.environ.get("HARNCTL_BIN", root / "target/debug/harnctl")).resolve()


class AntigravityGuards(unittest.TestCase):
    def test_cancel(self):
        subprocess.run([sys.executable, "-B", Path(__file__).with_name("acp_cancel.py"), binary],
                       check=True, timeout=60)

    def test_stream(self):
        subprocess.run([sys.executable, "-B", Path(__file__).with_name("stream.py"), binary],
                       check=True, timeout=60)
