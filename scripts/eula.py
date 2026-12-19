#!/usr/bin/env python3
"""Writes the setup's plain-text copy of the tester licence from docs/legal/tester-eula.md (#73).

    python3 -I scripts/eula.py           # write the copy
    python3 -I scripts/eula.py --check   # fail if the copy differs

The copy is the text between the eula:start and eula:end markers, with CRLF line
endings for the NSIS licence page. The text must be ASCII, so the page shows it
the same on every code page.
"""

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "docs" / "legal" / "tester-eula.md"
COPY = ROOT / "apps" / "hub" / "src-tauri" / "windows" / "nsis" / "tester-eula.txt"
START, END = "<!-- eula:start -->", "<!-- eula:end -->"


def render(markdown: str) -> bytes:
    lines = markdown.replace("\r\n", "\n").split("\n")
    if lines.count(START) != 1 or lines.count(END) != 1:
        raise ValueError(f"{SOURCE.name} needs exactly one {START} line and one {END} line")
    body = lines[lines.index(START) + 1 : lines.index(END)]
    if not body or any(line != line.rstrip() for line in body):
        raise ValueError("the licence text is empty or has trailing spaces")
    text = "\r\n".join(body) + "\r\n"
    try:
        return text.encode("ascii")
    except UnicodeEncodeError as error:
        raise ValueError(f"the licence text must be ASCII: {error}") from None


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
