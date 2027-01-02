#!/usr/bin/env python3
"""Builds the Windows installer without the build machine's folder names in what ships.

    python -I scripts/build_installer.py
    python -I scripts/build_installer.py --release

`--release` builds what players get: with the public addresses and IDs of `apps/hub/release-build.json`, which the hub
can't download or sign in without, and only from a clean checkout that the build leaves as it was. It fails if one of
them isn't in the executable.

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
import functools
import getpass
import json
import os
import platform
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import traceback
import unicodedata
from pathlib import Path, PureWindowsPath

ROOT = Path(__file__).resolve().parent.parent
HUB = "BuildMed Hub.exe"
SETUP = "BuildMed Hub_*-setup.exe"

# Set for the build this script starts; `--before-bundle` refuses without it.
STARTED = "BUILDMED_HUB_INSTALLER_BUILD"

# What a release is built with. All of it is public, and every player's copy holds it.
RELEASE = "apps/hub/release-build.json"
RELEASE_VALUES = {
    "BUILDMED_HUB_WORKER_URL": r"https://[a-z0-9.-]+",
    "BUILDMED_HUB_ACCOUNT_URL": r"https://[a-z0-9.-]+",
    "BUILDMED_HUB_SUPABASE_URL": r"https://[a-z0-9.-]+",
    # Never a secret key, which starts otherwise.
    "BUILDMED_HUB_SUPABASE_PUBLISHABLE_KEY": r"sb_publishable_[A-Za-z0-9_-]+",
    "BUILDMED_HUB_OAUTH_CLIENT_ID": r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}",
}

# Variables that change what Tauri, Cargo or a build script makes.
CHANGES_A_BUILD = ("BUILDMED_HUB_", "CARGO_PROFILE_", "CARGO_TARGET_", "TAURI_", "TRUNK_BUILD_")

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
            if name.lower().strip(".") not in GENERIC | {""} and name.lower() not in map(str.lower, names):
                names[name] = what
    for name in [name for name in names if len(name) < 3]:
        print(f"build_installer: {names.pop(name)} is too short to search for", file=sys.stderr)
    return names


@functools.cache
def spellings() -> dict[str, list[str]]:
    """For each letter in lower case, every letter that has it as its lower case."""
    out: dict[str, list[str]] = {}
    for c in map(chr, range(sys.maxunicode + 1)):
        out.setdefault("\u03c3" if c == "\u03c2" else c.lower(), []).append(c)
    return out


def spelled(text: str, encoding: str) -> bytes | None:
    """A pattern for `text` in `encoding`, in either case and with any run of slashes for a slash. None if `encoding`
    can't write it."""
    pattern = b""
    # "i\u0307" is the lower case of one letter, the dotted capital I: the only one that takes two.
    for part in re.findall(r"[\\/]+|i\u0307|[^\\/]", text.lower().replace("\u03c2", "\u03c3")):
        if part[0] in "\\/":
            options = ["\\", "/"]
        elif len(part) == 2:
            options = ["i\u0307", "I\u0307", "\u0130"]
        else:
            options = spellings().get(part, [part])
        written = []
        for option in options:
            with contextlib.suppress(UnicodeEncodeError):
                written.append(re.escape(option.encode(encoding)))
        if not written:
            return None
        pattern += b"(?:" + b"|".join(written) + b")" + (b"+" if part[0] in "\\/" else b"")
    return pattern


def occurrences(data: bytes, text: str) -> list[tuple[int, int, str]]:
    """Where `data` holds `text`: the start, the end and the encoding."""
    found = {}
    for encoding, _ in VIEWS:
        pattern = spelled(text, encoding)
        for match in re.finditer(pattern, data) if pattern else ():
            found.setdefault(match.span(), encoding)
    return [(start, end, encoding) for (start, end), encoding in found.items()]


def looks_compressed(data: bytes, start: int, end: int) -> bool:
    """Whether the 64 bytes on each side are as varied as chance makes them. 128 random bytes hold about 101 different
    values; text in any language, tables and machine code repeat themselves and hold far fewer. On the hub's own setup,
    0.78 of that takes in 99% of the compressed data and none of the machine code."""
    around = data[max(0, start - 64) : start] + data[end : end + 64]
    by_chance = 256 * (1 - (255 / 256) ** len(around))
    return len(around) >= 64 and len(set(around)) > 0.78 * by_chance


def continues_word(c: str) -> bool:
    """Whether `c` beside a name makes it part of a longer word: a digit, a letter of the alphabets that put spaces
    between words, or an accent. Two stray bytes read as a letter of some other script too easily."""
    if c.isalnum() and c < "\u0250":
        return True
    return len(c) == 1 and unicodedata.name(c, "").startswith(("LATIN ", "GREEK ", "CYRILLIC ", "COMBINING "))


def next_to(data: bytes, start: int, end: int, encoding: str) -> list[str]:
    """The letters or digits that touch a match and continue its word."""
    if encoding.startswith("utf-16"):
        sides = [side.decode(encoding, "replace") for side in (data[max(0, start - 2) : start], data[end : end + 2])]
        return [c for c in sides if continues_word(c)]
    out = []
    # Control characters mean binary data, where a byte that could be an accented letter is just a byte.
    text = not re.search(rb"[\x01-\x08\x0b\x0c\x0e-\x1f\x7f]", data[max(0, start - 16) : start] + data[end : end + 16])
    before = [data[max(0, start - n) : start] for n in range(1, 5)]
    after = [data[end : end + n] for n in range(1, 5)]
    for sides in (before, after):
        for side in sides:
            with contextlib.suppress(UnicodeDecodeError):
                c = side.decode("utf-8")
                break
        else:
            # 0xff is filler far more often than a "\u00ff".
            c = "" if sides[0] == b"\xff" else sides[0].decode("cp1252", "replace")
        if continues_word(c) and (c.isascii() or text):
            out.append(c)
    return out


def names_machine(data: bytes, name: str, start: int, end: int, encoding: str) -> bool:
    """Whether a match really is `name`. A long one is, anywhere. A short one must be a whole word ("ann" is in
    "channel"), and one of 3 or 4 letters doesn't count inside compressed data, where chance spells it."""
    if len(name) >= 8:
        return True
    if len(name) < 5 and not encoding.startswith("utf-16") and looks_compressed(data, start, end):
        return False
    return not next_to(data, start, end, encoding)


def separates(c: str) -> bool:
    """Whether `c`, no part of a word, is something text puts beside one: an end, ASCII, a no-break space, a soft
    hyphen, or punctuation, a space or a sign past U+00FF."""
    return c in "\t\n\r\0\xa0\xad" or " " <= c <= "~" or (c > "\xff" and unicodedata.category(c[0])[0] in "PSZ")


def outvoted(data: bytes, match: tuple[int, int, str], other: tuple[int, int, str]) -> bool:
    """Whether `other`, the same name read in the other UTF-16 byte order one byte along, shows that `match` is part
    of a longer word. Beside the name, one reading then has a U+00xx and the other a character with the same low byte.
    A separator settles it for `match`, so a real name is never lost to the wrong reading. What's left is the start or
    end of the data, a character that makes no sense there, or a Vietnamese letter that reads as a Latin-1 sign."""
    (start, end, encoding), (other_start, other_end, other_encoding) = match, other

    def read(at: int, order: str) -> str:
        # A lone last byte reads as U+FFFD.
        return data[max(0, at) : max(0, at + 2)].decode(order, "replace")

    for at, other_at, step in ((start - 2, other_start - 2, -2), (end, other_end, 2)):
        mine, theirs, beyond = read(at, encoding), read(other_at, other_encoding), read(other_at + step, other_encoding)
        if beyond == "\ufffd":
            beyond = ""
        # A "\u00ff" may be a 0xff that belongs to other data.
        if not continues_word(theirs) or theirs == "\u00ff" or (mine != "\ufffd" and separates(mine)):
            continue
        if "\xa1" <= mine <= "\xff":
            if "\u1ea0" <= theirs <= "\u1eff" and beyond <= "~":
                return True
        elif beyond <= "\xff" or continues_word(beyond):
            return True
    return False


def name_starts(data: bytes, name: str) -> list[int]:
    """Where `data` really names `name`. Latin text in UTF-16 matches in both byte orders, one byte apart."""
    matches = occurrences(data, name)
    wide = {match[0]: match for match in matches if match[2].startswith("utf-16")}
    starts = []
    for match in matches:
        beside = (match[0] - 1, match[0] + 1) if match[2].startswith("utf-16") and len(name) < 8 else ()
        others = [wide[at] for at in beside if at in wide]
        if names_machine(data, name, *match) and not any(outvoted(data, match, other) for other in others):
            starts.append(match[0])
    return starts


def seen(what: str, starts: list[int]) -> str:
    """A finding without the text it found: the output may be public."""
    # Latin text in UTF-16 also reads as the other byte order, one byte along: count it once.
    known = set(starts)
    count = sum(1 for start in known if start - 1 not in known)
    return f"{what}: {count} found, the first at byte {min(known):#x}"


def path_starts(data: bytes) -> list[int]:
    """Where text shaped like a path to a source or build file starts."""
    starts = []
    for encoding, errors in VIEWS:
        wide = encoding.startswith("utf-16")
        for skip in (0, 1) if wide else (0,):
            view = data[skip : len(data) - (len(data) - skip) % 2] if wide else data
            text = view.decode(encoding, errors)
            at, offset = 0, skip
            for match in BUILD_FILE.finditer(text.replace("\\", "/")):
                between = text[at : match.start()]
                # "replace" keeps one character for each Windows-1252 byte.
                offset += len(between) if encoding == "cp1252" else len(between.encode(encoding, errors))
                at = match.start()
                starts.append(offset)
    return starts


def find_paths(data: bytes, folders: dict[str, Path], names: dict[str, str]) -> list[str]:
    """What `data` says about the build machine, described without repeating it."""
    found = []
    for what, folder in folders.items():
        starts = [start for start, _, _ in occurrences(data, str(folder).rstrip("\\/"))]
        if starts:
            found.append(seen(f"the {what} folder's path", starts))
    for name, what in names.items():
        if starts := name_starts(data, name):
            found.append(seen(what, starts))
    if starts := path_starts(data):
        found.append(seen("a path to a source or build file", starts))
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
    out += [f"has a file name that holds {found}" for found in find_paths(path.name.encode(), {}, names)]
    if path.suffix == ".exe":
        if not is_executable(data):
            out.append("isn't a Windows executable")
        starts = [start for start, name in pdb_names(data) if re.search(r"[\\/:]", name)]
        if starts:
            out.append(f"holds {seen('its .pdb named by path', starts)}")
    return out


def label(path: Path, number: int) -> str:
    """What to call a file in the output: its name only if this repo chose all of it, else its place in the list."""
    if path.name in (HUB, "hub-anchor.exe", "uninstall.exe"):
        return path.name
    if path.match(SETUP):
        return "the setup"
    kind = path.suffix if path.suffix in (".bmp", ".css", ".dll", ".html", ".js", ".svg", ".wasm") else ""
    return f"file {number}{kind and f' ({kind})'}"


def check(files: list[Path], folders: dict[str, Path]) -> bool:
    names = machine_names(folders)
    ok = True
    for number, path in enumerate(files, 1):
        file = label(path, number)
        if not path.is_file():
            print(f"build_installer: {file} is missing", file=sys.stderr)
            ok = False
            continue
        found = problems(path, folders, names)
        for problem in found:
            print(f"build_installer: {file} {problem}", file=sys.stderr)
        if not found:
            print(f"build_installer: {file}: no build paths")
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
    subprocess.run([tool, "x", "-y", f"-o{into}", str(setup)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return sorted(p for p in into.rglob("*") if p.is_file())


def noticed_plugins() -> set[str]:
    return {
        name.lower()
        for notice in (ROOT / "licenses/extra").glob("nsis*.txt")
        for line in notice.read_text(encoding="utf-8").splitlines()
        if line.startswith("NSIS plug-ins:")
        for name in line.removeprefix("NSIS plug-ins:").split()
    }


def check_setup(tool: str, setup: Path, folders: dict[str, Path]) -> bool:
    with tempfile.TemporaryDirectory() as into:
        files = unpack(tool, setup, Path(into))
        names = [path.name for path in files]
        notices = ROOT / "licenses/THIRD-PARTY-NOTICES.txt"
        for name in (HUB, "hub-anchor.exe", "uninstall.exe", notices.name):
            if names.count(name) != 1:
                print(f"build_installer: the setup holds {names.count(name)} of {name}, not one", file=sys.stderr)
                return False
        bundled = files[names.index(notices.name)]
        if bundled.parent != files[names.index(HUB)].parent or bundled.read_bytes() != notices.read_bytes():
            print("build_installer: expected the checked notices beside the launcher", file=sys.stderr)
            return False
        plugins = {p.name.lower() for p in files if p.parent.name.upper() == "$PLUGINSDIR" and p.suffix.lower() == ".dll"}
        if not plugins or plugins != noticed_plugins():
            print("build_installer: NSIS plug-ins differ from licenses/extra/nsis*.txt", file=sys.stderr)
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


def release_values() -> dict[str, str]:
    """The build-time values of a release. Each must be there and have its own form, so none can be left out or
    swapped for a secret."""
    values = json.loads((ROOT / RELEASE).read_text(encoding="utf-8"))
    wrong = {name for name, form in RELEASE_VALUES.items() if not re.fullmatch(form, str(values.get(name)))}
    wrong |= values.keys() - RELEASE_VALUES.keys()
    for name in sorted(wrong):
        # Never the value: it may be a secret that was put there by mistake.
        print(f"build_installer: {RELEASE}: {name} is missing, unknown or not of its kind", file=sys.stderr)
    return {} if wrong else values


def release_ready() -> bool:
    """Whether what is built is exactly a commit, with nothing set beside it that changes the build."""
    ours = sorted(name for name in os.environ if name.upper().startswith(CHANGES_A_BUILD))
    if ours:
        print(f"build_installer: unset {', '.join(ours)} first: a release is built from its commit alone", file=sys.stderr)
        return False
    return unchanged()


def unchanged() -> bool:
    """Whether the checkout is still exactly the commit."""
    status = subprocess.run(
        ["git", "status", "--porcelain", "--untracked-files=all"], cwd=ROOT, check=True, capture_output=True, text=True
    )
    if status.stdout.strip():
        print("build_installer: a release is built from a commit, and this checkout has changes", file=sys.stderr)
        return False
    return True


def holds(hub: Path, values: dict[str, str]) -> bool:
    """Whether the hub was really built with `values`."""
    data = hub.read_bytes()
    missing = [name for name, value in values.items() if value.encode() not in data]
    for name in missing:
        print(f"build_installer: the hub was built without {name}", file=sys.stderr)
    return not missing


def build(release: bool = False) -> int:
    for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_TARGET"):
        if os.environ.get(name):
            print(f"build_installer: unset {name} first", file=sys.stderr)
            return 2
    tool = seven_zip()
    if not tool:
        print("build_installer: 7-Zip (7z) is needed to check the setup executable", file=sys.stderr)
        return 2
    values = {}
    if release:
        if not release_ready():
            return 2
        values = release_values()
        if not values:
            return 2
        # Trunk brings a lock file up to date before it builds, even with `--locked`. This one only looks.
        look = ["cargo", "metadata", "--locked", "--format-version", "1"]
        if subprocess.run(look, cwd=ROOT, stdout=subprocess.DEVNULL).returncode != 0:
            print("build_installer: Cargo.lock isn't up to date, so the commit can't be built as it is", file=sys.stderr)
            return 2
    for files in outputs():
        for path in files:
            path.unlink()
    folders = build_folders()
    flags = [f"--remap-path-prefix={path}={name}" for path, name in folders]
    env = os.environ | values | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags), STARTED: "1"}
    # From apps/hub: at the repo root, the Tauri CLI takes worker/package.json as the frontend.
    command = ["cargo", "tauri", "build"]
    if release:
        # What is built is what the lock file says, in the UI as well.
        command += ["--", "--locked"]
        env["TRUNK_BUILD_LOCKED"] = "true"
    if subprocess.run(command, cwd=ROOT / "apps/hub", env=env).returncode != 0:
        return 1
    if release and not unchanged():
        return 1
    built = outputs()
    if not all(len(files) == 1 for files in built):
        print("build_installer: expected one hub, one hub-anchor.exe and one setup under target", file=sys.stderr)
        return 1
    if not holds(built[0][0], values):
        return 1
    files = [path for group in built for path in group]
    paths = {what: path for path, what in folders}
    return 0 if check([*files, *ui_files()], paths) and check_setup(tool, built[2][0], paths) else 1


def main(args: list[str]) -> int:
    if args == ["--before-bundle"]:
        return before_bundle()
    if args in ([], ["--release"]):
        return build(release=bool(args))
    print(__doc__, file=sys.stderr)
    return 2


def run(args: list[str]) -> int:
    """`main`, with a failure told by its kind and place only: messages and tracebacks can name folders."""
    try:
        return main(args)
    except Exception as error:
        what = type(error).__name__
        if isinstance(error, subprocess.CalledProcessError):
            what = f"{PureWindowsPath(error.cmd[0]).stem} failed with exit code {error.returncode}"
        trace = traceback.walk_tb(error.__traceback__)
        lines = [line for frame, line in trace if frame.f_code.co_filename == __file__]
        print(f"build_installer: {what}, at line {lines[-1]} of this script", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(run(sys.argv[1:]))
