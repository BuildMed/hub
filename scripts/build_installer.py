#!/usr/bin/env python3
"""Builds the Windows installer without the build machine's folder names in what ships.

    python -I scripts/build_installer.py

A plain `cargo tauri build` leaves absolute paths in the executables: every panic location in a dependency names
Cargo's home folder, which is often inside the user's own. This passes rustc `--remap-path-prefix` for those folders.
Cargo's `trim-paths` would do it from Cargo.toml, but isn't stable. Remapping can't reach what a C compiler or a build
script writes, so the check afterwards is what the promise rests on.

`tauri.windows.conf.json` runs `--before-bundle`, which refuses any build this script didn't start: Tauri doesn't say
which executable it bundles, and a target folder, triple or profile set elsewhere would move it. This script deletes the
old outputs first, so a file it finds afterwards is the one just built, and a build that went elsewhere fails.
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

# Set for the build this script starts; `--before-bundle` refuses without it.
STARTED = "BUILDMED_HUB_INSTALLER_BUILD"

# An absolute Windows path (a drive or a network share) to something a build reads or writes, wherever it was built.
# Strings can touch in an executable, so nothing is asked of the character before. `(?!/)` leaves URLs out.
BUILD_FILE = re.compile(
    r"(?:[a-z]:(?:\\|/(?!/))|\\{2,4}(?:\?\\{1,2}unc\\{1,2})?[\w.$-]{1,255}\\{1,2}[\w.$ -]{1,80}\\)"
    r"[^\x00-\x1f\"<>|*?:]{1,250}?"
    r"\.(?:rs|pdb|cpp|cxx|rlib|rmeta|(?:obj|lib|cc|c|hpp|h|asm|s|toml)(?![a-z0-9]))",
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
    """The build paths in `data`, as UTF-8, Windows-1252 or UTF-16 text at either alignment."""
    found = set()
    wanted = {re.sub(r"[\\/]+", "/", folder).rstrip("/").lower(): folder for folder in folders}
    for start, encoding in ((0, "utf-8"), (0, "cp1252"), (0, "utf-16-le"), (1, "utf-16-le")):
        text = data[start:].decode(encoding, "replace")
        slashes = re.sub(r"[\\/]+", "/", text).lower()
        found.update(folder for spelling, folder in wanted.items() if spelling in slashes)
        found.update(match.group() for match in BUILD_FILE.finditer(text))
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


def before_bundle() -> int:
    if os.environ.get(STARTED) != "1":
        print("build_installer: not started by scripts/build_installer.py, so what gets bundled can't be checked. "
              "Run `python -I scripts/build_installer.py`.", file=sys.stderr)
        return 1
    folders = [str(path) for path, _ in build_folders()]
    return 0 if check([ROOT / "target/release" / HUB, *ui_files()], folders) else 1


def outputs() -> tuple[list[Path], list[Path], list[Path]]:
    """The hub, the installer's helper (which makensis builds) and the setup executable, as far as they exist."""
    target = ROOT / "target"
    return (
        sorted(target.glob(f"release/{HUB}")),
        sorted(target.glob("*-pc-windows-msvc/release/hub-anchor.exe")),
        sorted(target.glob(f"release/bundle/nsis/{SETUP}")),
    )


def build() -> int:
    for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_TARGET"):
        if os.environ.get(name):
            print(f"build_installer: unset {name} first", file=sys.stderr)
            return 2
    for files in outputs():
        for path in files:
            path.unlink()
    folders = build_folders()
    flags = [f"--remap-path-prefix={path}={name}" for path, name in folders]
    env = os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags), STARTED: "1"}
    # From apps/hub: at the repo root, the Tauri CLI takes worker/package.json as the frontend.
    if subprocess.run(["cargo", "tauri", "build"], cwd=ROOT / "apps/hub", env=env).returncode != 0:
        return 1
    built = outputs()
    if not all(len(files) == 1 for files in built):
        print("build_installer: expected one hub, one hub-anchor.exe and one setup under target", file=sys.stderr)
        return 1
    files = [path for group in built for path in group]
    return 0 if check([*files, *ui_files()], [str(path) for path, _ in folders]) else 1


def main(args: list[str]) -> int:
    if args == ["--before-bundle"]:
        return before_bundle()
    if not args:
        return build()
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
