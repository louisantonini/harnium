"""Common adapter invocation with optional disposable verification receipts."""
from pathlib import Path
import sys

binary = Path(sys.argv[1]).resolve(strict=True)
harnctl = [str(binary), "claude"]
if len(sys.argv) > 2:
    harnctl.append(f"--trace={Path(sys.argv[2]).resolve(strict=True)}")
