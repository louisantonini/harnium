import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]

from verification.catalog import load, partition
from verification.contracts import contracts
from verification.suite import discover


class Transparency(unittest.TestCase):
    def test_module_entrypoint_lists_native_and_derived_without_running(self):
        bindings = contracts("claude")["interfaces"]
        native, derived = partition(bindings, load("claude")[1])
        self.assertTrue(native and derived)
        res = subprocess.run([sys.executable, "-B", "-m", "verification.transparency", "claude", "--json"],
                             cwd=ROOT, capture_output=True, text=True, check=False)
        self.assertEqual(res.returncode, 0, res.stderr)
        payload = json.loads(res.stdout)
        self.assertEqual(payload["suite"], "transparency")
        self.assertEqual(payload["harness"], "claude")
        self.assertLessEqual(set(payload["cases"].values()), {"not-run"})
        self.assertEqual({ns: set(entries) for ns, entries in payload["interfaces"].items()},
                         {ns: set(entries) for ns, entries in bindings.items()})
        self.assertEqual(payload["counts"], {"verified": 0, "failing": 0,
                                             "unverified": sum(len(v) for v in bindings.values())})

    def test_discovery_is_independent_from_cleanup_across_native_and_derived(self):
        bindings = contracts("claude")["interfaces"]
        native, derived = partition(bindings, load("claude")[1])
        nat_ns, nat_keys = next((ns, keys) for ns, keys in native.items() if keys)
        der_ns, der_keys = next((ns, keys) for ns, keys in derived.items() if keys)
        nat_key, der_key = next(iter(nat_keys)), next(iter(der_keys))
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            for rel, member in [(f"transparency/claude/{nat_ns}/t_nat.py", nat_key),
                                (f"transparency/claude/{der_ns}/t_der.py", der_key),
                                (f"cleanup/claude/{nat_ns}/c_only.py", nat_key)]:
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(f"MEMBERS = [{member!r}]\n")
            t_cases = discover("claude", bindings, root / "transparency", bindings=bindings)
            c_cases = discover("claude", bindings, root / "cleanup", bindings=bindings)
            self.assertEqual({c.name for c in t_cases}, {f"{nat_ns}/t_nat", f"{der_ns}/t_der"})
            self.assertEqual({c.name for c in c_cases}, {f"{nat_ns}/c_only"})
            real_cleanup = discover("claude", bindings, ROOT / "verification" / "cleanup", bindings=bindings)
            self.assertTrue(real_cleanup)
            self.assertTrue({c.path for c in t_cases}.isdisjoint({c.path for c in real_cleanup}))
