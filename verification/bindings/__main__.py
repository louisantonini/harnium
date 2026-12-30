"""Run software checks for operations defined by harnctl."""
from verification.checks import run_cli

run_cli(suite="bindings")
