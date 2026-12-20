#!/usr/bin/env python3
"""Create, revoke and list tester keys in the Worker's Workers KV namespace (binding TESTER_KEYS).

    python3 -I worker/scripts/tester-keys.py (--local | --remote) create --label "Tester name" [--out FILE]
    python3 -I worker/scripts/tester-keys.py (--local | --remote) revoke (--id ID | --key-stdin)
    python3 -I worker/scripts/tester-keys.py (--local | --remote) list
    python3 -I worker/scripts/tester-keys.py --api create --label "Tester name" --out FILE

KV never holds a key: each key's entry is named "tk:" + the hex SHA-256 of the key (worker/src/access.rs), its
value is "active" or "revoked", and its metadata holds the label and dates. A key is shown once, when it is
created: on the terminal (only when stdout is a terminal, so it can't land in a log), or in a new file with --out.
On Linux and macOS that file is readable only by you; on Windows it takes the folder's permissions, so keep it
under your user profile. In Git Bash's mintty, Windows Python sees no terminal, so use --out there. Hand the key to the tester over a private channel and don't keep a copy. This script
never logs a key and never passes one to wrangler; it only passes the hash. `list` reads each key's status from
its metadata, which this script keeps in step with the value; don't edit entries by hand.

--local edits the Miniflare state `wrangler dev` uses (worker/.wrangler/, ignored by git). --remote edits the
real namespace on Cloudflare, which needs `wrangler login` (or CLOUDFLARE_API_TOKEN in the environment, never in
a file in the repo) and the owner's go-ahead. One of the two is required, so nothing reaches Cloudflare by
accident. A revocation reaches every Cloudflare location within KV's propagation time (up to about a minute).

--api calls nothing: `create` writes the key to --out (required) and prints the KV entry to write (its name,
value and metadata, never the key) as one line of JSON, for whoever holds Cloudflare access to PUT through the
Cloudflare API (worker/DEPLOY.md, "Tester keys through the API"). Only `create` works this way.

Runs wrangler from worker/node_modules with node (cd worker && npm ci), never through a .cmd shim, so a label
can't reach cmd.exe. Set TESTER_KEYS_WRANGLER to use another command.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import re
import secrets
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

PREFIX = "bmhub_tk_"
KV_PREFIX = "tk:"
BINDING = "TESTER_KEYS"
WORKER_DIR = Path(__file__).resolve().parent.parent
KEY_RE = re.compile(r"bmhub_tk_[A-Za-z0-9_-]{43}")
ID_RE = re.compile(r"(?:tk:)?([0-9a-f]{12,64})")


def new_key() -> str:
    return PREFIX + secrets.token_urlsafe(32)


def entry_name(key: str) -> str:
    return KV_PREFIX + hashlib.sha256(key.encode("ascii")).hexdigest()


def today() -> str:
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


class Wrangler:
    def __init__(self, remote: bool):
        override = os.environ.get("TESTER_KEYS_WRANGLER")
        if override:
            self.base = shlex.split(override)
        else:
            script = WORKER_DIR / "node_modules" / "wrangler" / "bin" / "wrangler.js"
            node = shutil.which("node")
            if not script.exists() or not node:
                sys.exit("tester-keys: wrangler isn't installed. Install Node, then run: cd worker && npm ci")
            self.base = [node, str(script)]
        self.location = "--remote" if remote else "--local"

    def run(self, *args: str) -> str:
        command = [*self.base, "kv", "key", *args, "--binding", BINDING, self.location]
        # wrangler writes UTF-8 whatever the locale (labels may hold any printable character).
        result = subprocess.run(command, cwd=WORKER_DIR, capture_output=True, encoding="utf-8", errors="replace")
        if result.returncode != 0:
            # wrangler's output never holds a key: only hashes are passed to it.
            sys.stderr.write(result.stderr or result.stdout)
            sys.exit(f"tester-keys: wrangler kv key {args[0]} failed")
        return result.stdout

    def put(self, name: str, value: str, metadata: dict) -> None:
        self.run("put", name, value, "--metadata", json.dumps(metadata, separators=(",", ":")))

    def entries(self) -> list[dict]:
        out = self.run("list", "--prefix", KV_PREFIX)
        # The JSON array comes after any banner lines, some of which may also start with "[".
        decoder = json.JSONDecoder()
        for line in re.finditer(r"^\[", out, re.MULTILINE):
            try:
                entries, end = decoder.raw_decode(out, line.start())
            except json.JSONDecodeError:
                continue
            # The key list is the last thing printed, and every entry is an object with a name.
            if (
                isinstance(entries, list)
                and not out[end:].strip()
                and all(isinstance(e, dict) and "name" in e for e in entries)
            ):
                return entries
        if not out.strip():
            return []
        sys.exit("tester-keys: couldn't read wrangler's key list")


class EntryPrinter:
    """--api: keeps the entry `create` would write, to print it, and calls nothing."""

    def __init__(self) -> None:
        self.entry: dict | None = None

    def put(self, name: str, value: str, metadata: dict) -> None:
        self.entry = {"name": name, "value": value, "metadata": metadata}

    def entries(self) -> list[dict]:
        sys.exit("tester-keys: --api works only with create")


def create(wrangler: Wrangler | EntryPrinter, label: str, out: str | None) -> None:
    label = label.strip()
    if not label or len(label) > 200 or not label.isprintable():
        sys.exit("tester-keys: --label must be 1 to 200 printable characters")
    if not out and not sys.stdout.isatty():
        sys.exit("tester-keys: stdout isn't a terminal, so the key would land in a log; use --out FILE")
    key = new_key()
    name = entry_name(key)
    target = None
    if out:
        # Create the file first, readable only by its owner, so a key never sits in KV without its holder.
        target = Path(out).expanduser()
        try:
            fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        except FileExistsError:
            sys.exit(f"tester-keys: {target} already exists; choose a new file")
        with os.fdopen(fd, "w", encoding="ascii") as f:
            f.write(key + "\n")
    wrangler.put(name, "active", {"label": label, "created": today()})
    print(f"Created tester key for {label!r}. Its ID is {name[len(KV_PREFIX):]}.")
    if target:
        print(f"The key is in {target}. Send it privately, then delete the file.")
    else:
        print("The key is shown once below. Send it privately; it can't be shown again.")
        print(key)
    if isinstance(wrangler, EntryPrinter):
        print("KV entry to write through the Cloudflare API (no key in it):")
        print(json.dumps(wrangler.entry, separators=(",", ":")))


def revoke(wrangler: Wrangler, key_id: str | None, key_stdin: bool) -> None:
    if key_stdin:
        key = sys.stdin.readline().strip()
        if not KEY_RE.fullmatch(key):
            sys.exit("tester-keys: stdin doesn't hold a tester key")
        name = entry_name(key)
    else:
        match = ID_RE.fullmatch((key_id or "").strip().lower())
        if not match:
            sys.exit("tester-keys: --id takes at least the first 12 characters of the ID `create` or `list` printed")
        name = KV_PREFIX + match.group(1)
    found = [e for e in wrangler.entries() if str(e.get("name", "")).startswith(name)]
    if not found:
        sys.exit("tester-keys: no such key")
    if len(found) > 1:
        sys.exit("tester-keys: that ID prefix matches more than one key; give more of it")
    entry = found[0]
    name = entry["name"]
    metadata = dict(entry.get("metadata") or {})
    metadata["revoked"] = today()
    wrangler.put(name, "revoked", metadata)
    print(f"Revoked the key for {metadata.get('label', '?')!r} ({name[len(KV_PREFIX):]}).")


def list_keys(wrangler: Wrangler) -> None:
    entries = wrangler.entries()
    if not entries:
        print("No tester keys.")
        return
    print(f"{'ID':<16}  {'Status':<8}  {'Created':<20}  Label")
    for entry in sorted(entries, key=lambda e: (e.get("metadata") or {}).get("created", "")):
        metadata = entry.get("metadata") or {}
        status = "revoked" if "revoked" in metadata else "active"
        print(f"{entry['name'][len(KV_PREFIX):][:16]:<16}  {status:<8}  {metadata.get('created', '?'):<20}  "
              f"{metadata.get('label', '?')}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    where = parser.add_mutually_exclusive_group(required=True)
    where.add_argument("--local", action="store_true", help="the local state wrangler dev uses")
    where.add_argument("--remote", action="store_true", help="the real namespace on Cloudflare")
    where.add_argument("--api", action="store_true",
                       help="create only: print the KV entry for the Cloudflare API, call nothing")
    commands = parser.add_subparsers(dest="command", required=True)
    c = commands.add_parser("create", help="issue a new key")
    c.add_argument("--label", required=True, help="who the key is for, such as the tester's name")
    c.add_argument("--out", help="write the key to this new file instead of the terminal")
    r = commands.add_parser("revoke", help="revoke one key")
    which = r.add_mutually_exclusive_group(required=True)
    which.add_argument("--id", help="the key's ID, as `create` or `list` printed it")
    which.add_argument("--key-stdin", action="store_true", help="read the key itself from stdin")
    commands.add_parser("list", help="list keys (IDs, labels, status; never the keys)")
    args = parser.parse_args()

    if args.api:
        if args.command != "create":
            sys.exit("tester-keys: --api works only with create")
        if not args.out:
            sys.exit("tester-keys: --api needs --out FILE (stdout carries the KV entry)")
        create(EntryPrinter(), args.label, args.out)
        return
    wrangler = Wrangler(remote=args.remote)
    if args.command == "create":
        create(wrangler, args.label, args.out)
    elif args.command == "revoke":
        revoke(wrangler, args.id, args.key_stdin)
    else:
        list_keys(wrangler)


if __name__ == "__main__":
    main()
