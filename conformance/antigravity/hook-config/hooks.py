"""Check registration receipts during the live hook scenario."""
MEMBERS = ['hooks.PostInvocation', 'hooks.PostToolUse', 'hooks.PreInvocation', 'hooks.PreToolUse', 'hooks.SessionStart', 'hooks.Stop', 'hooks.register.config']
REQUIRES = ["account"]

from pathlib import Path
import runpy

runpy.run_path(str(Path(__file__).resolve().parents[1] / "hooks" / "delivery.py"), run_name="__main__")
