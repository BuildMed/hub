#!/usr/bin/env python3
"""Builds the Windows installer without the build machine's folder names in what ships.

    python -I scripts/build_installer.py

A plain `cargo tauri build` leaves absolute paths in the executables: every panic location in a dependency names
Cargo's home folder, which is often inside the user's own. This passes rustc `--remap-path-prefix` for those folders.
Cargo's `trim-paths` would do it from Cargo.toml, but isn't stable. Remapping can't reach what a C compiler or a build
script writes, so the check afterwards is what the promise rests on. It has two layers: this machine's own names and
folders, whatever text they're in, then anything shaped like an absolute path to a source or build file.

`tauri.windows.conf.json` runs `--before-bundle`, which refuses any build this script didn't start: Tauri doesn't say
which executable it bundles, and a target folder, triple or profile set elsewhere would move it. This script deletes the
old outputs first, so a file it finds afterwards is the one just built, and a build that went elsewhere fails. The
marker it sets for that is a workflow guard, not a security control: anyone can set it by hand.

Needs 7-Zip (`7z`), a developer tool, to unpack the setup executable and check what's really in it.
"""

import getpass
import os
import platform
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HUB = "BuildMed Hub.exe"
SETUP = "BuildMed Hub_*-setup.exe"

# Set for the build this script starts; `--before-bundle` refuses without it.
STARTED = "BUILDMED_HUB_INSTALLER_BUILD"

# Every text the search reads the bytes as. UTF-16 can start at an odd offset.
VIEWS = ((0, "utf-8"), (0, "cp1252"), (0, "utf-16-le"), (1, "utf-16-le"), (0, "utf-16-be"), (1, "utf-16-be"))

# An absolute Windows path (a drive or a network share) to something a build reads or writes, wherever it was built,
# in text whose backslashes were made slashes. Strings can touch in an executable, so a path may follow a letter and
# another path may follow it; `://` is left out as a URL's.
BUILD_FILE = re.compile(
    r"(?:[a-z]:/(?!/)|(?<![a-z])[a-z]://|(?<![:/])/{2,4}(?:\?/{1,2}unc/{1,2})?[\w.$-]+/{1,2}[\w.$ -]+/)"
    r"[^\x00-\x1f\"<>|*?:]{1,32767}?"
    r"\.(?:rs|pdb|cpp|cxx|cc|c|hpp|h|asm|s|obj|lib|rlib|rmeta|toml)(?:(?![a-z0-9])|(?=[a-z]:/))",
    re.IGNORECASE,
)

# Folder and account names that say nothing about whose machine it is.
GENERIC = frozenset(
    """admin administrator appdata build buildmed buildmed-hub builds cache cargo code default desktop dev documents git
    github home hub local packages private program programs projects public repo repos root runner runneradmin rust
    rustup source src stable target temp tmp toolchains user users usr var work workspace worktree worktrees""".split()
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


def machine_names(folders: list[Path]) -> list[str]:
    """This machine's identifying names: the account, the computer and each folder on the way to `folders`."""
    names = {getpass.getuser(), platform.node(), os.environ.get("USERNAME", ""), os.environ.get("COMPUTERNAME", "")}
    for folder in (*folders, Path(tempfile.gettempdir())):
        names.update(folder.parts[1:] if folder.anchor else folder.parts)
    names = {name.lower() for name in names if name.lower().strip(".") not in GENERIC | {""}}
    for name in sorted(name for name in names if len(name) < 3):
        print(f"build_installer: {name!r} is too short to search for by name", file=sys.stderr)
    return sorted(name for name in names if len(name) >= 3)


def name_pattern(name: str) -> re.Pattern[str]:
    """A short name counts only as a whole word: "ann" is in "channel". A long one counts anywhere."""
    text = re.escape(name.lower())
    return re.compile(text if len(name) >= 8 else rf"(?<![^\W_]){text}(?![^\W_])")


def find_paths(data: bytes, folders: list[str], names: list[str]) -> list[str]:
    """What `data` says about the build machine, in any of the `VIEWS`."""
    found = set()
    wanted = {re.sub(r"[\\/]+", "/", folder).rstrip("/").lower(): folder for folder in folders}
    patterns = {name: name_pattern(name) for name in names}
    for start, encoding in VIEWS:
        text = data[start:].decode(encoding, "replace").replace("\\", "/")
        lower = text.lower()
        single = re.sub("/+", "/", lower)
        found.update(f"the build folder {folder}" for spelling, folder in wanted.items() if spelling in single)
        found.update(f"this machine's name {name}" for name, pattern in patterns.items() if pattern.search(lower))
        found.update(f"the build path {match.group()}" for match in BUILD_FILE.finditer(text))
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


def problems(path: Path, folders: list[str], names: list[str]) -> list[str]:
    data = path.read_bytes()
    out = [f"holds {found}" for found in find_paths(data, folders, names)]
    if path.suffix == ".exe":
        if not is_executable(data):
            out.append("isn't a Windows executable")
        out += [f"names its .pdb by path: {n}" for n in pdb_names(data) if re.search(r"[\\/:]", n)]
    return out


def check(files: list[Path], folders: list[Path]) -> bool:
    names = machine_names(folders)
    spellings = [str(folder) for folder in folders]
    ok = True
    for path in files:
        if not path.is_file():
            print(f"build_installer: {path.name} is missing", file=sys.stderr)
            ok = False
            continue
        found = problems(path, spellings, names)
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
    folders = [path for path, _ in build_folders()]
    return 0 if check([ROOT / "target/release" / HUB, *ui_files()], folders) else 1


def seven_zip() -> str | None:
    installed = Path(os.environ.get("ProgramFiles", "C:/Program Files")) / "7-Zip/7z.exe"
    return shutil.which("7z") or (str(installed) if installed.is_file() else None)


def unpack(tool: str, setup: Path, into: Path) -> list[Path]:
    """Every file in the setup executable, the uninstaller included."""
    subprocess.run([tool, "x", "-y", f"-o{into}", str(setup)], check=True, stdout=subprocess.DEVNULL)
    return sorted(p for p in into.rglob("*") if p.is_file())


def check_setup(tool: str, setup: Path, folders: list[Path]) -> bool:
    with tempfile.TemporaryDirectory() as into:
        files = unpack(tool, setup, Path(into))
        names = [path.name for path in files]
        for name in (HUB, "hub-anchor.exe", "uninstall.exe"):
            if names.count(name) != 1:
                print(f"build_installer: the setup holds {names.count(name)} of {name}, not one", file=sys.stderr)
                return False
        if any(name.lower().endswith(".pdb") for name in names):
            print("build_installer: the setup holds a .pdb", file=sys.stderr)
            return False
        return check(files, folders)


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
    tool = seven_zip()
    if not tool:
        print("build_installer: 7-Zip (7z) is needed to check the setup executable", file=sys.stderr)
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
    paths = [path for path, _ in folders]
    return 0 if check([*files, *ui_files()], paths) and check_setup(tool, built[2][0], paths) else 1


def main(args: list[str]) -> int:
    if args == ["--before-bundle"]:
        return before_bundle()
    if not args:
        return build()
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
