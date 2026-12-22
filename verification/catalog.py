"""Read development catalogs and compare them with Rust declarations."""
from contextlib import contextmanager
import csv
import fcntl
import os
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CATALOG = ROOT / "catalog"


@contextmanager
def _connect(root=ROOT):
    import duckdb

    root_path = Path(root).resolve()
    catalog_path = root_path / "catalog"
    schema_path = catalog_path / "schema.sql"
    escaped_catalog = str(catalog_path).replace("'", "''")
    schema_sql = schema_path.read_text().replace("'catalog/", f"'{escaped_catalog}/")
    conn = duckdb.connect(":memory:")
    try:
        conn.execute(schema_sql)
        yield conn
    finally:
        conn.close()


def record_outcomes(harness, suite, rows, catalog=CATALOG):
    """Merge completed outcomes. Lock the directory because replacement changes the file inode."""
    if suite not in ("cleanup", "transparency"):
        raise ValueError(f"unexpected property {suite}")
    updates = {f"{harness}.{ns}.{key}": row["result"]
               for ns, entries in rows.items() for key, row in entries.items()
               if row["result"] in ("verified", "failing")}
    if not updates:
        return

    path = catalog / "bindings.csv"
    directory = os.open(catalog, os.O_RDONLY)
    try:
        fcntl.flock(directory, fcntl.LOCK_EX)
        with path.open(newline="") as src:
            reader = csv.DictReader(src)
            records = list(reader)
        changed = False
        for record in records:
            outcome = updates.pop(record["key"], None)
            if outcome and record[suite] != outcome:
                record[suite] = outcome
                changed = True
        if updates:
            raise ValueError(f"missing catalog bindings: {sorted(updates)}")
        if not changed:
            return

        with tempfile.NamedTemporaryFile("w", dir=catalog, newline="", delete=False) as dst:
            tmp = Path(dst.name)
            try:
                writer = csv.DictWriter(dst, reader.fieldnames, lineterminator="\n")
                writer.writeheader()
                writer.writerows(records)
                dst.flush()
                tmp.chmod(path.stat().st_mode & 0o777)
                tmp.replace(path)
            finally:
                tmp.unlink(missing_ok=True)
    finally:
        os.close(directory)


def _local_key(full_key):
    return full_key.split(".", 2)[2]


def harness_names(root=ROOT):
    with _connect(root) as db:
        return [row[0] for row in db.execute("SELECT key FROM harnesses ORDER BY key").fetchall()]


_CLI_NAMES = {
    "claude": "claude",
    "codex": "codex",
    "antigravity": "agy",
}
_SDK_NAME = "@anthropic-ai/claude-agent-sdk"


def load(harness, root=ROOT):
    with _connect(root) as db:
        row = db.execute("SELECT key, platform FROM harnesses WHERE key = ?", [harness]).fetchone()
        if row is None:
            raise ValueError(f"unknown harness {harness}")
        _, platform = row
        prefix = f"{harness}."
        deps = {
            key[len(prefix):]: (requirement, sha256)
            for key, requirement, sha256 in db.execute(
                "SELECT key, requirement, sha256 FROM dependencies WHERE starts_with(key, ?)",
                [prefix],
            ).fetchall()
        }
        cli_name = _CLI_NAMES.get(harness)
        if cli_name is None or cli_name not in deps:
            raise ValueError(f"missing CLI dependency {cli_name!r} for harness {harness}")
        cli_requirement, _ = deps[cli_name]
        target = dict(requirement=cli_requirement, platform=platform)
        if _SDK_NAME in deps:
            sdk_requirement, sdk_sha256 = deps[_SDK_NAME]
            target["sdk"] = dict(requirement=sdk_requirement, sha256=sdk_sha256)
        native, derived = {}, {}
        for ns, key, kind, source, description in db.execute(
                "SELECT c.interface, c.key, c.kind, m.source, m.description "
                "FROM catalog c LEFT JOIN members m ON m.key = c.key "
                "WHERE c.harness = ? ORDER BY c.interface, c.key", [harness]).fetchall():
            local_key = _local_key(key)
            if kind == "derived":
                derived.setdefault(ns, []).append(local_key)
            else:
                native.setdefault(ns, {})[local_key] = dict(source=source, description=description)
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
    for namespace in sorted(set(derived) - set(caps["interfaces"])):
        if derived[namespace]:
            raise ValueError(f"unimplemented derived declarations in {namespace}: {sorted(derived[namespace])}")
    for namespace, bindings in caps["interfaces"].items():
        validate_interface(namespace, native.get(namespace, {}), bindings, derived.get(namespace, ()))
