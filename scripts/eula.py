#!/usr/bin/env python3
"""Writes the setup's plain-text copy of the tester licence from docs/legal/tester-eula.md (#73),
and checks that the setup page's version (tester-eula.nsh) matches the text's.

    python3 -I scripts/eula.py           # write the copy
    python3 -I scripts/eula.py --check   # fail if the copy differs

The copy is the text between the eula:start and eula:end markers, with CRLF line
endings for the NSIS licence page. The text must be ASCII, so the page shows it
the same on every code page.
"""

import hashlib
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "docs" / "legal" / "tester-eula.md"
NSIS = ROOT / "apps" / "hub" / "src-tauri" / "windows" / "nsis"
COPY = NSIS / "tester-eula.txt"
# The setup compares this version with the one a player accepted (#73).
PAGE = NSIS / "tester-eula.nsh"
# Each version the owner approved, with the SHA-256 of its plain-text copy.
# Setup shows the licence again only when the version changes, so changed text
# needs a new version, the owner's approval, and a new line here.
APPROVED = {
    "tester-1": "dfad0a9cd25be79c5f371c9c4c596a634f76f03438bd09a21139d732ac8895eb",  # owner, 2026-12-19
    # The owner approved adding section 12 (crash reports) on 2026-12-21 and left its wording to the captain, who wrote it.
    # A first draft and a revised text were both shown to the owner that day; one sentence changed after that,
    # and the owner then approved the final text (docs/decisions.md).
    "tester-2": "5c462358850b387d5ce65a783839782d8087b6afbe6a1cf92a77d2dfbe621adb",  # owner, 2026-12-21
    # The owner approved the final text on 2026-12-21, shown the whole of section 12. The captain wrote the wording;
    # the owner had seen two earlier drafts of its MedSim paragraph that evening (docs/decisions.md).
    "tester-3": "5209824f2d23b759262c48b78ea1d636a1129ffe82068c24e11b012da65671a3",  # owner, 2026-12-21
}
# A line that defines or undefines the version's symbol, with any flags (!define /ifndef, /redef...).
DEFINES_VERSION = re.compile(r"^\s*!(?:define|undef)\s+(?:/\S+\s+)*BUILDMED_EULA_VERSION\b", re.IGNORECASE)
START, END = "<!-- eula:start -->", "<!-- eula:end -->"


def render(markdown: str) -> bytes:
    lines = markdown.replace("\r\n", "\n").split("\n")
    if lines.count(START) != 1 or lines.count(END) != 1:
        raise ValueError(f"{SOURCE.name} needs exactly one {START} line and one {END} line")
    body = lines[lines.index(START) + 1 : lines.index(END)]
    if not body or any(line != line.rstrip() for line in body):
        raise ValueError("the licence text is empty or has trailing spaces")
    versions = [line[len("Version ") :] for line in body if line.startswith("Version ")]
    if len(versions) != 1:
        raise ValueError("the licence text needs exactly one 'Version <version>' line")
    page = f'!define BUILDMED_EULA_VERSION "{versions[0]}"'
    lines = PAGE.read_text(encoding="utf-8").replace("\r\n", "\n").split("\n")
    # Exactly one line of the page mentions the version's symbol being defined, and it is this one,
    # so no other (conditional or redefined) version can sit beside it.
    defines = [line.strip() for line in lines if DEFINES_VERSION.match(line)]
    if defines != [page]:
        raise ValueError(f"{PAGE.relative_to(ROOT)} must define BUILDMED_EULA_VERSION once, as {page}, as the licence text does")
    text = "\r\n".join(body) + "\r\n"
    try:
        copy = text.encode("ascii")
    except UnicodeEncodeError as error:
        raise ValueError(f"the licence text must be ASCII: {error}") from None
    if APPROVED.get(versions[0]) != hashlib.sha256(copy).hexdigest():
        raise ValueError(f"version {versions[0]} isn't the text the owner approved: changed text needs a new version and approval")
    return copy


def main(argv: list[str]) -> int:
    if argv not in ([], ["--check"]):
        print(__doc__, file=sys.stderr)
        return 2
    try:
        expected = render(SOURCE.read_text(encoding="utf-8"))
    except ValueError as error:
        print(f"eula: {error}", file=sys.stderr)
        return 1
    if argv == ["--check"]:
        if not COPY.is_file() or COPY.read_bytes() != expected:
            print(f"eula: {COPY.relative_to(ROOT)} is out of date; run python3 -I scripts/eula.py", file=sys.stderr)
            return 1
        return 0
    COPY.write_bytes(expected)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
