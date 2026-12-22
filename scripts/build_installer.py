#!/usr/bin/env python3
"""Builds the Windows installer without the build machine's folder names in what ships.

    python -I scripts/build_installer.py

A plain `cargo tauri build` leaves absolute paths in the executables: every panic location in a dependency names
Cargo's home folder, which is often inside the user's own. This passes rustc `--remap-path-prefix` for those folders.
Cargo's `trim-paths` would do it from Cargo.toml, but isn't stable. Remapping can't reach what a C compiler or a build
script writes, so the check afterwards is what the promise rests on. It has two layers: this machine's own names and
folders, whatever text they're in, then anything shaped like an absolute path to a source or build file. What it finds
is described, never printed, because the output may be public; the byte offset says where to look.

`tauri.windows.conf.json` runs `--before-bundle`, which refuses any build this script didn't start: Tauri doesn't say
which executable it bundles, and a target folder, triple or profile set elsewhere would move it. This script deletes the
old outputs first, so a file it finds afterwards is the one just built, and a build that went elsewhere fails. The
marker it sets for that is a workflow guard, not a security control: anyone can set it by hand.

Needs 7-Zip (`7z`), a developer tool, to unpack the setup executable and check what's really in it.
"""

import contextlib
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

# The texts the search reads the bytes as, with error handlers that keep every byte countable.
VIEWS = (
    ("utf-8", "surrogateescape"),
    ("cp1252", "replace"),
    ("utf-16-le", "surrogatepass"),
    ("utf-16-be", "surrogatepass"),
)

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


def machine_names(folders: dict[str, Path]) -> dict[str, str]:
    """What identifies this machine, each with a description that doesn't: the account, the computer, and each folder
    on the way to `folders` (by what they are)."""
    sources = [
        ("the user name", [getpass.getuser(), os.environ.get("USERNAME", "")]),
        ("the computer name", [platform.node(), os.environ.get("COMPUTERNAME", "")]),
    ]
    for what, folder in (*folders.items(), ("temp", Path(tempfile.gettempdir()))):
        parts = folder.parts[1:] if folder.anchor else folder.parts
        sources.append((f"a folder name on the way to the {what} folder", parts))
    names = {}
    for what, values in sources:
        for name in values:
            if name.lower().strip(".") not in GENERIC | {""}:
                names.setdefault(name.lower(), what)
    for name in [name for name in names if len(name) < 3]:
        print(f"build_installer: {names.pop(name)} is too short to search for", file=sys.stderr)
    return names


def spelled(text: str, encoding: str) -> bytes:
    """A pattern for `text` in `encoding`, in either case and with any run of slashes for a slash."""
    pattern = b""
    for part in re.findall(r"[\\/]+|[^\\/]", text):
        if part[0] in "\\/":
            pattern += b"(?:" + b"|".join(re.escape(slash.encode(encoding)) for slash in "\\/") + b")+"
        else:
            cases = sorted({part.encode(encoding), part.lower().encode(encoding), part.upper().encode(encoding)})
            pattern += b"(?:" + b"|".join(re.escape(case) for case in cases) + b")"
    return pattern


def occurrences(data: bytes, text: str) -> list[tuple[int, int, str]]:
    """Where `data` holds `text`: the start, the end and the encoding."""
    found = {}
    for encoding, _ in VIEWS:
        try:
            pattern = spelled(text, encoding)
        except UnicodeEncodeError:
            continue
        for match in re.finditer(pattern, data):
            found.setdefault(match.span(), encoding)
    return [(start, end, encoding) for (start, end), encoding in found.items()]


def junk_around(data: bytes, start: int, end: int) -> float:
    """How much of the 32 bytes on each side isn't text: about 0.6 in compressed data, almost none among strings.
    UTF-8 counts as text, and so do the zeros that end strings."""
    around = data[max(0, start - 32) : start], data[end : end + 32]
    junk = sum(
        c == "\ufffd" or (ord(c) < 32 and c not in "\0\t\n\r") or c == "\x7f"
        for side in around
        for c in side.decode("utf-8", "replace")
    )
    return junk / max(1, len(around[0]) + len(around[1]))


def next_to(data: bytes, start: int, end: int, encoding: str) -> list[str]:
    """The characters before and after a match, "" at the end of the data. Outside UTF-16, a neighbour is read as
    UTF-8 if it is that, else as Windows-1252, but only if text goes on behind it: otherwise it's a stray byte."""
    if encoding.startswith("utf-16"):
        return [side.decode(encoding, "replace") for side in (data[max(0, start - 2) : start], data[end : end + 2])]
    before = [data[max(0, start - n) : start] for n in range(1, 5)]
    after = [data[end : end + n] for n in range(1, 5)]
    out = []
    for sides, beyond in ((before, data[max(0, start - 2) : max(0, start - 1)]), (after, data[end + 1 : end + 2])):
        for side in sides:
            with contextlib.suppress(UnicodeDecodeError):
                out.append(side.decode("utf-8"))
                break
        else:
            goes_on = beyond.isascii() and beyond.decode("ascii").isprintable() and beyond != b""
            out.append(sides[0].decode("cp1252", "replace") if goes_on else "")
    return out


def names_machine(data: bytes, name: str, start: int, end: int, encoding: str) -> bool:
    """Whether a match really is `name`. A long one is, anywhere. A short one must be a whole word ("ann" is in
    "channel"), and one of 3 or 4 letters doesn't count inside compressed data, where chance spells it."""
    if len(name) >= 8:
        return True
    junk = 0.0 if encoding.startswith("utf-16") else junk_around(data, start, end)
    if len(name) < 5 and junk > 0.4:
        return False
    for c in next_to(data, start, end, encoding):
        # Among strings, an accented letter continues a word. Next to other data it's a stray byte.
        if c.isalnum() and (c.isascii() or (c < "\u0250" and junk < 0.1)):
            return False
    return True


def seen(what: str, starts: list[int]) -> str:
    """A finding without the text it found: the output may be public."""
    # Latin text in UTF-16 also reads as the other byte order, one byte along: count it once.
    count = sum(1 for start in starts if start - 1 not in starts)
    return f"{what}: {count} found, the first at byte {min(starts):#x}"


def find_paths(data: bytes, folders: dict[str, Path], names: dict[str, str]) -> list[str]:
    """What `data` says about the build machine, described without repeating it."""
    found = []
    for what, folder in folders.items():
        starts = [start for start, _, _ in occurrences(data, str(folder).rstrip("\\/"))]
        if starts:
            found.append(seen(f"the {what} folder's path", starts))
    for name, what in names.items():
        starts = [match[0] for match in occurrences(data, name) if names_machine(data, name, *match)]
        if starts:
            found.append(seen(what, starts))
    paths = set()
    for encoding, errors in VIEWS:
        for skip in (0, 1) if encoding.startswith("utf-16") else (0,):
            bytes_read = data[skip : len(data) - (len(data) - skip) % 2] if encoding.startswith("utf-16") else data
            text = bytes_read.decode(encoding, errors)
            for match in BUILD_FILE.finditer(text.replace("\\", "/")):
                before = match.start() if encoding == "cp1252" else len(text[: match.start()].encode(encoding, errors))
                paths.add(skip + before)
    if paths:
        found.append(seen("a path to a source or build file", sorted(paths)))
    return found


def pdb_names(data: bytes) -> list[tuple[int, str]]:
    """Each `.pdb` name in the executable's CodeView records ("RSDS", a 16-byte ID, a 4-byte age, the name), and
    where it starts."""
    records = re.finditer(rb"RSDS.{20}([^\x00]{1,1024}?\.pdb)\x00", data, re.DOTALL | re.IGNORECASE)
    return [(match.start(1), match.group(1).decode("utf-8", "replace")) for match in records]


def is_executable(data: bytes) -> bool:
    if data[:2] != b"MZ" or len(data) < 0x40:
        return False
    at = struct.unpack_from("<I", data, 0x3C)[0]
    return data[at : at + 4] == b"PE\0\0"


def problems(path: Path, folders: dict[str, Path], names: dict[str, str]) -> list[str]:
    data = path.read_bytes()
    out = [f"holds {found}" for found in find_paths(data, folders, names)]
    if path.suffix == ".exe":
        if not is_executable(data):
            out.append("isn't a Windows executable")
        starts = [start for start, name in pdb_names(data) if re.search(r"[\\/:]", name)]
        if starts:
            out.append(f"holds {seen('its .pdb named by path', starts)}")
    return out


def check(files: list[Path], folders: dict[str, Path]) -> bool:
    names = machine_names(folders)
    ok = True
    for path in files:
        if not path.is_file():
            print(f"build_installer: {path.name} is missing", file=sys.stderr)
            ok = False
            continue
        found = problems(path, folders, names)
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
    folders = {what: path for path, what in build_folders()}
    return 0 if check([ROOT / "target/release" / HUB, *ui_files()], folders) else 1


def seven_zip() -> str | None:
    """The installed 7-Zip, which only an administrator can replace, before whichever `PATH` finds first."""
    installed = Path(os.environ.get("ProgramFiles", "C:/Program Files")) / "7-Zip/7z.exe"
    return str(installed) if installed.is_file() else shutil.which("7z")


def unpack(tool: str, setup: Path, into: Path) -> list[Path]:
    """Every file in the setup executable, the uninstaller included."""
    subprocess.run([tool, "x", "-y", f"-o{into}", str(setup)], check=True, stdout=subprocess.DEVNULL)
    return sorted(p for p in into.rglob("*") if p.is_file())


def check_setup(tool: str, setup: Path, folders: dict[str, Path]) -> bool:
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
    paths = {what: path for path, what in folders}
    return 0 if check([*files, *ui_files()], paths) and check_setup(tool, built[2][0], paths) else 1


def main(args: list[str]) -> int:
    if args == ["--before-bundle"]:
        return before_bundle()
    if not args:
        return build()
    print(__doc__, file=sys.stderr)
    return 2


def run(args: list[str]) -> int:
    """`main`, without the traceback of an ordinary failure: it would name this machine's folders."""
    try:
        return main(args)
    except subprocess.CalledProcessError as error:
        print(f"build_installer: {Path(error.cmd[0]).stem} failed with exit code {error.returncode}", file=sys.stderr)
    except OSError as error:
        print(f"build_installer: {type(error).__name__}: {error.strerror}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(run(sys.argv[1:]))
