"""Reuse a native scenario under the derived binding trace assertions."""
from pathlib import Path
import runpy


def exercise(path, namespace=None):
    root = Path(__file__).resolve().parent
    case = Path(path).resolve().relative_to(root)
    if namespace:
        case = case.parent.parent / namespace / case.name
    runpy.run_path(str(root.parents[1] / "conformance" / case), run_name="__main__")
