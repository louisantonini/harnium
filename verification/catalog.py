"""Read development catalogs and compare them with Rust declarations."""
from contextlib import closing
from pathlib import Path
import sqlite3

ROOT = Path(__file__).resolve().parents[1]
CATALOG = ROOT / "catalog.sqlite3"


def _connect():
    return closing(sqlite3.connect(CATALOG.as_uri() + "?mode=ro", uri=True))


def harness_names():
    with _connect() as db:
        return [row[0] for row in db.execute("SELECT name FROM harnesses ORDER BY name")]


def load(harness):
    with _connect() as db:
        row = db.execute("SELECT revision, platform, sdk_revision, sdk_sha256 "
                         "FROM harnesses WHERE name = ?", (harness,)).fetchone()
        if row is None:
            raise ValueError(f"unknown harness {harness}")
        revision, platform, sdk_revision, sha256 = row
        target = dict(revision=revision, platform=platform)
        if sdk_revision is not None:
            target["sdk"] = dict(revision=sdk_revision, sha256=sha256)
        native, derived = {}, {}
        for ns, key, kind, source, description in db.execute(
                "SELECT c.interface, c.key, c.kind, o.source, o.description "
                "FROM catalog c LEFT JOIN operations o ON o.id = c.operation_id "
                "WHERE c.harness = ? ORDER BY c.interface, c.key", (harness,)):
            if kind == "derived":
                derived.setdefault(ns, []).append(key)
            else:
                native.setdefault(ns, {})[key] = dict(source=source, description=description)
        return target, native, {ns: tuple(keys) for ns, keys in derived.items()}


def validate_interface(namespace, native_members, bindings, derived_members=()):
    derived_list = list(derived_members)
    derived_set = set(derived_list)
    if len(derived_list) != len(derived_set):
        raise ValueError(f"duplicate derived declarations in {namespace}")
    if overlap := sorted(set(native_members) & derived_set):
        raise ValueError(f"ambiguous catalog declaration in {namespace}: {overlap}")
    for key, binding in bindings.items():
        if binding["namespace"] != namespace or (key not in native_members and key not in derived_set):
            raise ValueError(f"undeclared binding {namespace}/{key}")
    missing_derived = sorted(derived_set - bindings.keys())
    if missing_derived:
        raise ValueError(f"unimplemented derived declarations in {namespace}: {missing_derived}")


def partition(bindings, native_catalog):
    """Split validated, interface-local bindings without inferring origin from access."""
    native, derived = {}, {}
    for namespace, entries in bindings.items():
        for key, binding in entries.items():
            bucket = native if key in native_catalog.get(namespace, {}) else derived
            bucket.setdefault(namespace, {})[key] = binding
    return native, derived


def validate(target, native, derived, caps):
    if target["revision"] != caps["reference_version"]:
        raise ValueError("binary and catalog target different revisions")
    requirements = caps["compatibility"]
    if requirements.keys() != caps["interfaces"].keys():
        raise ValueError("revision requirements differ from registered interfaces")
    for namespace in sorted(set(derived) - set(caps["interfaces"])):
        if derived[namespace]:
            raise ValueError(f"unimplemented derived declarations in {namespace}: {sorted(derived[namespace])}")
    for namespace, bindings in caps["interfaces"].items():
        gate = requirements[namespace]
        package = target.get(namespace)
        if isinstance(package, dict):
            expected = {"check": "package", "revision": package["revision"]}
        elif gate["check"] == "cli":
            expected = {"check": "cli", "revision": target["revision"]}
        else:
            expected = {"check": "none"}
        if gate != expected:
            raise ValueError(f"invalid revision requirement for {namespace}")
        validate_interface(namespace, native.get(namespace, {}), bindings, derived.get(namespace, ()))
