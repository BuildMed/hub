#!/usr/bin/env python3
"""Builds the Windows installer without the build machine's folder names in what ships.

    python -I scripts/build_installer.py            build it, then check it
    python -I scripts/build_installer.py --check    only check the last build's files

A plain `cargo tauri build` leaves absolute paths in the executables: every panic location in a dependency names
Cargo's home folder, which is often inside the user's own. This passes rustc `--remap-path-prefix` for those folders.
Cargo's `trim-paths` would do it from Cargo.toml, but isn't stable. `tauri.windows.conf.json` runs `--check` before
bundling, so a plain `cargo tauri build` with paths left in fails instead of making an installer.
"""

import os
import re
import struct
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HUB = "BuildMed Hub.exe"
SETUP = "BuildMed Hub_*-setup.exe"

# An absolute Windows path to something a build reads or writes, wherever it was built.
BUILD_FILE = re.compile(
    rb"(?<![A-Za-z0-9])[A-Za-z]:[\\/][^\x00-\x1f\"<>|*?:]{1,250}?\.(?:rs|pdb|rlib|rmeta|obj|lib|cpp|cc|c|h|toml)(?![A-Za-z0-9])",
    re.IGNORECASE,
)


def build_folders() -> list[tuple[Path, str]]:
    """This machine's folders and the names that replace them, outermost first: rustc uses the last that matches."""
    home = Path.home()
    sysroot = subprocess.run(
        ["rustc", "--print", "sysroot"], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout.strip()
    return [
        (home, "home"),
        (Path(os.environ.get("RUSTUP_HOME") or home / ".rustup"), "rustup"),
        (Path(sysroot), "rust"),
        (Path(os.environ.get("CARGO_HOME") or home / ".cargo"), "cargo"),
        (ROOT, "hub"),
    ]


def find_paths(data: bytes, folders: list[str]) -> list[str]:
    """The build paths in `data`, as UTF-8 or UTF-16 text."""
    found = set()
    # Dropping the zero bytes turns UTF-16 ASCII text into plain text, at either alignment.
    for text in (data, data.replace(b"\0", b"")):
        slashes = re.sub(rb"[\\/]+", b"/", text).lower()
        for folder in folders:
            if re.sub(r"[\\/]+", "/", folder).rstrip("/").lower().encode() in slashes:
                found.add(folder)
    for match in BUILD_FILE.finditer(data):
        found.add(match.group().decode("utf-8", "replace"))
    return sorted(found)


def pdb_names(data: bytes) -> list[str]:
    """The `.pdb` names in the executable's CodeView records ("RSDS", a 16-byte ID, a 4-byte age, the name)."""
    names = []
    for match in re.finditer(rb"RSDS.{20}([^\x00]{1,1024}?\.pdb)\x00", data, re.DOTALL | re.IGNORECASE):
        names.append(match.group(1).decode("utf-8", "replace"))
    return names


def is_executable(data: bytes) -> bool:
    if data[:2] != b"MZ" or len(data) < 0x40:
        return False
    at = struct.unpack_from("<I", data, 0x3C)[0]
    return data[at : at + 4] == b"PE\0\0"


def problems(path: Path, folders: list[str]) -> list[str]:
    data = path.read_bytes()
    out = [f"holds the build path {found}" for found in find_paths(data, folders)]
    if path.suffix == ".exe":
        if not is_executable(data):
            out.append("isn't a Windows executable")
        out += [f"names its .pdb by path: {n}" for n in pdb_names(data) if re.search(r"[\\/:]", n)]
    return out


def check(files: list[Path], folders: list[str]) -> bool:
    ok = True
    for path in files:
        if not path.is_file():
            print(f"build_installer: {path.name} is missing", file=sys.stderr)
            ok = False
            continue
        found = problems(path, folders)
        for problem in found:
            print(f"build_installer: {path.name} {problem}", file=sys.stderr)
        if not found:
            print(f"build_installer: {path.name}: no build paths")
        ok = ok and not found
    return ok


def ui_files() -> list[Path]:
    """The UI's files. Tauri compresses them into the hub's executable, where a search can't see into them."""
    return sorted(p for p in (ROOT / "apps/hub/dist").rglob("*") if p.is_file())


def main(args: list[str]) -> int:
    if args not in ([], ["--check"]):
        print(__doc__, file=sys.stderr)
        return 2
    folders = build_folders()
    names = [str(path) for path, _ in folders]
    release = ROOT / "target/release"
    if args:
        if not check([release / HUB, *ui_files()], names):
            print("build_installer: build with `python -I scripts/build_installer.py`", file=sys.stderr)
            return 1
        return 0

    for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"):
        if os.environ.get(name):
            print(f"build_installer: unset {name} first", file=sys.stderr)
            return 2
    flags = [f"--remap-path-prefix={path}={name}" for path, name in folders]
    env = os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags)}
    # From apps/hub: at the repo root, the Tauri CLI takes worker/package.json as the frontend.
    if subprocess.run(["cargo", "tauri", "build"], cwd=ROOT / "apps/hub", env=env).returncode != 0:
        return 1
    # The installer builds this helper itself, after Tauri's check of the hub.
    anchors = sorted((ROOT / "target").glob("*-pc-windows-msvc/release/hub-anchor.exe"))
    setups = sorted((release / "bundle/nsis").glob(SETUP))
    if not anchors or not setups:
        print("build_installer: the installer or its hub-anchor.exe is missing", file=sys.stderr)
        return 1
    return 0 if check([release / HUB, *anchors, *setups, *ui_files()], names) else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
