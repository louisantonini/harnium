"""Build and smoke-test one native Harnium archive from the repository root."""

import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile


def output(*args):
    return subprocess.check_output(args, text=True).strip()


def notices(target, destination):
    packages = {}
    for manifest in ("Cargo.toml", "host/Cargo.toml"):
        metadata = output("cargo", "metadata", "--locked", "--format-version", "1",
                          "--manifest-path", manifest, "--filter-platform", target)
        for package in json.loads(metadata)["packages"]:
            if package["source"]:
                packages[package["id"]] = package

    with destination.open("w", encoding="utf-8") as out:
        for pkg in sorted(packages.values(), key=lambda p: (p["name"], p["version"])):
            root = Path(pkg["manifest_path"]).parent
            files = sorted(p for p in root.iterdir() if p.is_file() and
                           p.name.lower().startswith(("license", "licence", "notice", "copyright", "copying")))
            if not files:
                raise RuntimeError(f"No licence files for {pkg['id']}")
            print(f"{pkg['name']} {pkg['version']}  {pkg['license']}", file=out)
            print(", ".join(pkg["authors"]), file=out)
            for path in files:
                print(f"\n--- {path.name} ---\n{path.read_text(encoding='utf-8')}\n", file=out)


def smoke(archive, directory, version, team=None):
    revision = output("sh", "release/revision.sh")
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        home = Path(tmp)
        env = {"HOME": tmp, "PATH": "/usr/bin:/bin"}
        subprocess.run(["tar", "-xzf", archive, "-C", home], check=True)
        package = home / directory
        if team:
            from macos import verify
            verify(package, team)
        for binary, name in [("harnium-host", "harnium"), ("harnctl", "harnctl")]:
            if output(package / binary, "--version") != f"{name} {version} ({revision})":
                raise RuntimeError(f"Unexpected version of {binary}")
        subprocess.run([package / "harnium-host", "install", "--no-service"], env=env, check=True)
        cli = home / ".local/bin/harnium"
        with subprocess.Popen([cli, "serve"], env=env, stdout=subprocess.PIPE) as host:
            try:
                if b"desktop ready" not in host.stdout.readline():
                    raise RuntimeError("Host startup failed")
                status = subprocess.check_output([cli, "status"], env=env, timeout=10)
                if b"running" not in status or f"{version} ({revision})".encode() not in status:
                    raise RuntimeError("Installed host unavailable")
            finally:
                host.terminate()
                host.wait(timeout=10)
        subprocess.run([cli, "uninstall"], env=env, check=True)
        if cli.is_symlink() or cli.exists():
            raise RuntimeError("Host removal failed")


def main():
    target = next(line.split()[1] for line in output("rustc", "-vV").splitlines() if line.startswith("host:"))
    arch = {"aarch64": "arm64", "arm64": "arm64", "x86_64": "x86_64"}[platform.machine()]
    system = platform.system().lower()
    notarize = sys.argv[1:] == ["darwin-arm64", "--notarize"] and (system, arch) == ("darwin", "arm64")
    team = os.environ.get("TEAM") if notarize else None
    if notarize and (not team or not os.environ.get("NOTARY_PROFILE") or output("git", "status", "--porcelain")):
        raise SystemExit("A clean checkout, TEAM and NOTARY_PROFILE are required")
    if not notarize and sys.argv[1:] != [f"{system}-{arch}"]:
        raise SystemExit(f"Expected native platform argument {system}-{arch}")

    build = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve()
    for manifest in ("Cargo.toml", "host/Cargo.toml"):
        subprocess.run(["cargo", "build", "--release", "--locked", "--manifest-path",
                        manifest, "--target-dir", build], check=True)
    version = output(build / "release/harnctl", "--version").split()[1]
    if os.environ.get("GITHUB_REF_TYPE") == "tag" and os.environ["GITHUB_REF_NAME"] != f"v{version}":
        raise SystemExit("Tag does not match the binary version")

    name = f"harnium-{version}-{system}-{arch}"
    destination = build / "notarized" if notarize else build
    destination.mkdir(exist_ok=True)
    archive = destination / f"{name}.tar.gz"
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp) / name
        folder.mkdir()
        for binary in ("harnium-host", "harnctl"):
            shutil.copy2(build / "release" / binary, folder / binary)
        shutil.copyfile("LICENSE", folder / "LICENSE")
        notices(target, folder / "THIRD-PARTY-NOTICES.txt")
        if notarize:
            from macos import sign
            sign(folder, team, os.environ["NOTARY_PROFILE"])
        candidate = Path(tmp) / archive.name
        with tarfile.open(candidate, "w:gz") as tar:
            for path in sorted(folder.iterdir()):
                info = tar.gettarinfo(str(path), arcname=f"{name}/{path.name}")
                info.uid = info.gid = 0
                info.uname = info.gname = ""
                with path.open("rb") as source:
                    tar.addfile(info, source)
        smoke(candidate, name, version, team)
        shutil.move(candidate, archive)
    print(archive)


if __name__ == "__main__":
    main()
