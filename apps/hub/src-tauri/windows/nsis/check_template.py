"""Check the custom NSIS template against Tauri's upstream template.

1. `upstream/installer.nsi` must be byte-identical to Tauri's template at the
   pinned tauri-bundler tag (downloaded from GitHub, or read from a local file).
2. `installer.diff` must be the current diff between `upstream/installer.nsi`
   and `installer.nsi`.

Developer tool, never shipped. Usage:
    python check_template.py            # check
    python check_template.py --update   # rewrite installer.diff
    python check_template.py --upstream <path to tauri-bundler installer.nsi>

On a Tauri upgrade: bump PINNED_TAG, copy the new upstream template into
`upstream/`, re-apply the `BuildMed:` changes to `installer.nsi`, then run
with --update and review the diff.
"""

import argparse
import difflib
import sys
import urllib.request
from pathlib import Path

PINNED_TAG = "tauri-bundler-v2.11.1"
UPSTREAM_URL = (
    "https://raw.githubusercontent.com/tauri-apps/tauri/"
    f"{PINNED_TAG}/crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi"
)

HERE = Path(__file__).resolve().parent
PINNED = HERE / "upstream" / "installer.nsi"
OURS = HERE / "installer.nsi"
DIFF = HERE / "installer.diff"


def lines(path: Path) -> list[str]:
    # Compare text with LF endings, whatever git's autocrlf did to the checkout.
    return path.read_bytes().decode("utf-8").replace("\r\n", "\n").splitlines(keepends=True)


def current_diff() -> str:
    return "".join(
        difflib.unified_diff(
            lines(PINNED),
            lines(OURS),
            fromfile="upstream/installer.nsi",
            tofile="installer.nsi",
        )
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--update", action="store_true", help="rewrite installer.diff")
    parser.add_argument("--upstream", type=Path, help="local upstream installer.nsi to compare with")
    args = parser.parse_args()

    if args.upstream:
        upstream = args.upstream.read_bytes()
    else:
        with urllib.request.urlopen(UPSTREAM_URL, timeout=30) as response:
            upstream = response.read()
    upstream = upstream.replace(b"\r\n", b"\n")
    pinned = PINNED.read_bytes().replace(b"\r\n", b"\n")
    if upstream != pinned:
        print(f"upstream/installer.nsi differs from Tauri's template at {PINNED_TAG}")
        return 1

    diff = current_diff()
    if args.update:
        DIFF.write_text(diff, encoding="utf-8", newline="\n")
        print(f"wrote {DIFF.name}")
        return 0
    if not DIFF.exists() or DIFF.read_text(encoding="utf-8").replace("\r\n", "\n") != diff:
        print("installer.diff is stale: run with --update and review the diff")
        return 1
    print(f"template matches {PINNED_TAG} plus installer.diff")
    return 0


if __name__ == "__main__":
    sys.exit(main())
