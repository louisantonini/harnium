"""Shared layout and snapshot helpers for Codex CLI version-probe residue cleanup checks."""
import json
import os
from pathlib import Path
import subprocess
import sys

from verification.fixtures.filesystem_fixture import snapshot

LAYOUTS = ("nested", "siblings")


def setup_layout(root: Path, layout: str) -> tuple[Path, Path, Path, Path, dict]:
    """Create an isolated caller directory with CODEX_HOME inside (nested) or outside (siblings) TMPDIR."""
    base = (root / layout).resolve()
    home = base / "home"
    project = base / "project"
    xdg = base / "xdg"
    xdg_dirs = {
        "XDG_CONFIG_HOME": xdg / "config",
        "XDG_CACHE_HOME": xdg / "cache",
        "XDG_DATA_HOME": xdg / "data",
        "XDG_STATE_HOME": xdg / "state",
    }
    if layout == "siblings":
        tmpdir = base / "tmp"
        codex_home = base / "codex_home"
    elif layout == "nested":
        tmpdir = base
        codex_home = base / ".codex"
    else:
        raise ValueError(f"unknown layout: {layout}")

    for directory in (home, project, tmpdir, codex_home, *xdg_dirs.values()):
        directory.mkdir(parents=True, exist_ok=True)
    (project / "note.txt").write_text("untouched\n", encoding="utf-8")
    nested_tmp = tmpdir / "preexisting" / "nested"
    nested_tmp.mkdir(parents=True, exist_ok=True)
    (tmpdir / "preexisting.txt").write_text("keep\n", encoding="utf-8")
    (nested_tmp / "entry.txt").write_text("keep-nested\n", encoding="utf-8")

    resolved_home = codex_home.resolve()
    resolved_tmp = tmpdir.resolve()
    if layout == "siblings":
        assert not resolved_home.is_relative_to(resolved_tmp)
    else:
        assert resolved_home.is_relative_to(resolved_tmp)

    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "TMPDIR": str(resolved_tmp),
        "CODEX_HOME": str(resolved_home),
        "NO_COLOR": "1",
        **{k: str(v) for k, v in xdg_dirs.items()},
    }
    return base, resolved_home, resolved_tmp, project, env


def _diff_paths(before: dict, after: dict) -> list[str]:
    added = sorted(str(p) for p in after.keys() - before.keys())
    removed = sorted(str(p) for p in before.keys() - after.keys())
    changed = sorted(str(p) for p in before.keys() & after.keys() if before[p] != after[p])
    parts = []
    if added:
        parts.append(f"added={added}")
    if removed:
        parts.append(f"removed={removed}")
    if changed:
        parts.append(f"changed={changed}")
    return parts


def _normalize_snapshot(snap: dict, watch_root: Path, tmpdir: Path) -> dict:
    """Tolerate only the root TMPDIR directory's own mtime while keeping all contents and other roots strict."""
    rel_tmp = tmpdir.relative_to(watch_root) if tmpdir != watch_root and tmpdir.is_relative_to(watch_root) else None
    if rel_tmp is None:
        return snap
    return {
        path: (entry[0], entry[1], None, entry[3]) if path == rel_tmp else entry
        for path, entry in snap.items()
    }


def invoke_checked(
    binary: Path,
    trace: Path | None,
    args: list[str],
    *,
    env: dict,
    cwd: Path,
    watch_root: Path,
    before: dict,
    layout: str,
    fail: bool = False,
):
    """Run harnctl with a bounded timeout and verify watch_root has zero residue."""
    cmd = [str(binary), "codex"]
    if trace is not None:
        cmd.append(f"--trace={trace}")
    cmd.extend(args)

    watch_root_resolved = watch_root.resolve()
    tmpdir = Path(env["TMPDIR"]).resolve()
    tmp_before_stat = tmpdir.lstat()

    res = subprocess.run(
        cmd,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=15,
    )
    tmp_after_stat = tmpdir.lstat()
    assert (tmp_after_stat.st_ino, tmp_after_stat.st_mode) == (tmp_before_stat.st_ino, tmp_before_stat.st_mode), (
        f"{layout}: TMPDIR inode/mode modified by {args}"
    )
    expected = _normalize_snapshot(before, watch_root_resolved, tmpdir)
    after = _normalize_snapshot(snapshot(watch_root), watch_root_resolved, tmpdir)
    if after != expected:
        diff = ", ".join(_diff_paths(expected, after))
        raise AssertionError(f"{layout}: fixture modified by {args}: {diff}")

    if fail:
        assert res.returncode != 0 and not res.stdout, (layout, args, res.returncode, res.stdout, res.stderr)
        return None
    assert res.returncode == 0, (layout, args, res.returncode, res.stderr)
    return json.loads(res.stdout)


def cli_targets() -> tuple[Path, Path | None]:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
    return binary, trace
