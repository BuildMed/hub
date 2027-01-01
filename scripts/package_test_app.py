#!/usr/bin/env python3
"""Builds the Hub Test App and packages it for `hub-release`.

    python -I scripts/package_test_app.py <version: v1 | v2> <new folder>

It makes the folder a player gets, and beside it `<folder>.files.txt` and `<folder>.build.json`, in the form of
tools/hub-release/README.md. Run it on Windows, where `hub-release` publishes for, and from a clean checkout: the build
is named after the commit. rustc's `--remap-path-prefix` keeps this machine's folder names out of the program, as in
build_installer.py, and its search makes sure of it. Nothing is written beside the folder before every check has passed,
so what a failed run leaves can't be published.
"""

import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_installer

ROOT = Path(__file__).resolve().parent.parent
PRODUCT = "hub-test-app"
TRACK = "development/windows-x86_64"
PROGRAM = f"{PRODUCT}.exe" if os.name == "nt" else PRODUCT


def run(*args: str, **options) -> str:
    return subprocess.run(args, cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True, **options).stdout.strip()


def bash() -> str | None:
    """Git's own bash on Windows, where the first one on `PATH` can be WSL's, which has other paths."""
    if os.name != "nt":
        return shutil.which("bash")
    for folder in Path(run("git", "--exec-path")).parents:
        if (folder / "bin/bash.exe").is_file():
            return str(folder / "bin/bash.exe")
    return None


def unmarked(program: Path) -> bool:
    """Whether the program says nothing about this machine."""
    return build_installer.check([program], {what: path for path, what in build_installer.build_folders()})


def build() -> Path:
    """The program, built afresh by this commit's sources."""
    program = ROOT / "target/release" / PROGRAM
    program.unlink(missing_ok=True)
    flags = [f"--remap-path-prefix={path}={name}" for path, name in build_installer.build_folders()]
    env = os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags)}
    run("cargo", "build", "-p", PRODUCT, "--release", "--locked", env=env)
    return program


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def version_of(folder: Path) -> str:
    return (folder / "version.txt").read_text(encoding="utf-8").strip()


def describe(folder: Path, commit: str, toolchain: str) -> None:
    """Writes the list of files and the facts beside `folder`."""
    files = {p.relative_to(folder).as_posix(): p for p in folder.rglob("*") if p.is_file()}
    lines = [f"{sha256(files[name])}  {files[name].stat().st_size}  {name}\n" for name in sorted(files)]
    facts = {
        "schema": 1,
        "product": PRODUCT,
        "track": TRACK,
        # It starts without a launch pass.
        "keys": [],
        "version": version_of(folder),
        "commit": commit,
        "program": {"path": PROGRAM, "sha256": sha256(files[PROGRAM]), "size": files[PROGRAM].stat().st_size},
        "toolchain": toolchain,
    }
    beside(folder, ".files.txt").write_text("".join(lines), encoding="utf-8", newline="\n")
    beside(folder, ".build.json").write_text(json.dumps(facts, indent=2) + "\n", encoding="utf-8", newline="\n")


def beside(folder: Path, ending: str) -> Path:
    return folder.with_name(folder.name + ending)


def main(args: list[str]) -> int:
    if len(args) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    version, folder = args[0], Path(args[1]).resolve()
    for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_TARGET"):
        if os.environ.get(name):
            print(f"package_test_app: unset {name} first", file=sys.stderr)
            return 2
    if any(path.exists() for path in (folder, beside(folder, ".files.txt"), beside(folder, ".build.json"))):
        print("package_test_app: the folder, its list or its facts exist already; name a new one", file=sys.stderr)
        return 2
    if folder.is_relative_to(ROOT):
        print("package_test_app: name a folder outside the repository", file=sys.stderr)
        return 2
    if run("git", "status", "--porcelain", "--untracked-files=all"):
        print("package_test_app: the build is named after a commit, and this checkout has changes", file=sys.stderr)
        return 2
    shell = bash()
    if not shell:
        print("package_test_app: bash is needed (Git for Windows has it)", file=sys.stderr)
        return 2
    commit = run("git", "rev-parse", "HEAD")
    program = build()
    run(shell, "scripts/stage-test-app.sh", version, program.as_posix(), folder.as_posix())
    if not unmarked(folder / PROGRAM):
        print("package_test_app: the program names this machine, as said above", file=sys.stderr)
        return 1
    shown, number = run(str(folder / PROGRAM), "--print-version"), version_of(folder)
    if shown != number:
        print(f"package_test_app: the program says it is {shown}, not {number}", file=sys.stderr)
        return 1
    describe(folder, commit, run("rustc", "--version"))
    print(f"package_test_app: {number}-{commit[:7]}, for {TRACK}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
