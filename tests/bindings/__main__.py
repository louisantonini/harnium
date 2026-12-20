"""Run software checks for operations defined by harnctl."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from checks import run_cli

run_cli(suite="bindings")
