#!/usr/bin/env python3
"""Tests for tester-keys.py, with a fake wrangler that keeps KV in a JSON file. Never touches Cloudflare.

    python3 -I worker/scripts/test_tester_keys.py
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "tester-keys.py"
KEY_RE = re.compile(r"bmhub_tk_[A-Za-z0-9_-]{43}")

FAKE_WRANGLER = textwrap.dedent(
    """
    import json, sys
    store, log = sys.argv[1], sys.argv[2]
    args = sys.argv[3:]
    with open(log, "a") as f:
        f.write(json.dumps(args) + "\\n")
    try:
        kv = json.load(open(store))
    except FileNotFoundError:
        kv = {}
    assert args[:2] == ["kv", "key"], args
    if args[2] == "put":
        name, value = args[3], args[4]
        metadata = json.loads(args[args.index("--metadata") + 1])
        kv[name] = {"value": value, "metadata": metadata}
    elif args[2] == "list":
        prefix = args[args.index("--prefix") + 1]
        print("[wrangler] banner with a [bracket]")
        print("[1]")
        print(json.dumps([{"name": n, "metadata": e["metadata"]} for n, e in kv.items() if n.startswith(prefix)]))
    json.dump(kv, open(store, "w"))
    """
)


class TesterKeys(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir, ignore_errors=True)
        (self.dir / "fake.py").write_text(FAKE_WRANGLER)
        self.store = self.dir / "kv.json"
        self.log = self.dir / "calls.log"
        fake = [sys.executable, "-I", str(self.dir / "fake.py"), str(self.store), str(self.log)]
        self.env = {**os.environ, "TESTER_KEYS_WRANGLER": shlex.join(fake)}

    def run_script(self, *args, stdin=None, check=True):
        result = subprocess.run(
            [sys.executable, "-I", str(SCRIPT), *args], input=stdin, capture_output=True, text=True, env=self.env
        )
        if check:
            self.assertEqual(result.returncode, 0, result.stderr)
        return result

    def kv(self):
        return json.loads(self.store.read_text())

    def calls(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def create(self, label):
        """Creates a key through --out (stdout isn't a terminal here) and returns it."""
        path = self.dir / f"{label}.key.txt"
        out = self.run_script("--local", "create", "--label", label, "--out", str(path)).stdout
        self.assertNotIn("bmhub_tk_", out)
        return path.read_text().strip()

    def test_create_stores_only_the_hash(self):
        key = self.create("Ada")
        self.assertRegex(key, f"^{KEY_RE.pattern}$")
        name = "tk:" + hashlib.sha256(key.encode()).hexdigest()
        self.assertEqual(self.kv(), {name: {"value": "active", "metadata": self.kv()[name]["metadata"]}})
        self.assertEqual(self.kv()[name]["metadata"]["label"], "Ada")
        self.assertNotIn("bmhub_tk_", self.store.read_text())
        self.assertNotIn("bmhub_tk_", self.log.read_text())
        self.assertIn("--local", self.calls()[0])
        self.assertIn("--binding", self.calls()[0])

    def test_no_key_on_stdout_that_isnt_a_terminal(self):
        result = self.run_script("--local", "create", "--label", "Ada", check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("bmhub_tk_", result.stdout + result.stderr)
        self.assertFalse(self.store.exists())

    def test_create_to_a_private_file(self):
        self.create("Ada")
        out_file = self.dir / "Ada.key.txt"
        if os.name != "nt":
            self.assertEqual(stat.S_IMODE(out_file.stat().st_mode), 0o600)
        again = self.run_script("--local", "create", "--label", "Bo", "--out", str(out_file), check=False)
        self.assertNotEqual(again.returncode, 0)
        self.assertEqual(len(self.kv()), 1)

    def test_revoke_one_key_by_id_prefix_or_stdin(self):
        first = self.create("Ada")
        second = self.create("Bo")
        first_id = hashlib.sha256(first.encode()).hexdigest()
        self.run_script("--local", "revoke", "--id", first_id[:12])
        kv = self.kv()
        self.assertEqual(kv["tk:" + first_id]["value"], "revoked")
        self.assertEqual(kv["tk:" + first_id]["metadata"]["label"], "Ada")
        self.assertIn("revoked", kv["tk:" + first_id]["metadata"])
        self.assertEqual(kv["tk:" + hashlib.sha256(second.encode()).hexdigest()]["value"], "active")
        self.run_script("--local", "revoke", "--key-stdin", stdin=second + "\n")
        self.assertTrue(all(e["value"] == "revoked" for e in self.kv().values()))
        self.assertNotIn("bmhub_tk_", self.log.read_text())

    def test_revoke_refuses_unknown_and_short_ids(self):
        self.create("Ada")
        self.assertNotEqual(self.run_script("--local", "revoke", "--id", "0" * 64, check=False).returncode, 0)
        self.assertNotEqual(self.run_script("--local", "revoke", "--id", "abc", check=False).returncode, 0)
        bad = self.run_script("--local", "revoke", "--key-stdin", stdin="not a key\n", check=False)
        self.assertNotEqual(bad.returncode, 0)

    def test_list_never_shows_a_key(self):
        self.create("Ada")
        self.create("Íris Ünal")
        out = self.run_script("--local", "list").stdout
        self.assertIn("Ada", out)
        self.assertIn("active", out)
        self.assertNotIn("bmhub_tk_", out)

    def test_a_location_is_required(self):
        result = self.run_script("create", "--label", "Ada", check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.store.exists())
        self.run_script("--remote", "list")
        self.assertIn("--remote", self.calls()[-1])

    def test_api_prints_the_entry_and_calls_nothing(self):
        path = self.dir / "api.key.txt"
        out = self.run_script("--api", "create", "--label", "Ada", "--out", str(path)).stdout
        key = path.read_text().strip()
        self.assertRegex(key, f"^{KEY_RE.pattern}$")
        self.assertNotIn("bmhub_tk_", out)
        entry = json.loads(out.strip().splitlines()[-1])
        self.assertEqual(entry["name"], "tk:" + hashlib.sha256(key.encode()).hexdigest())
        self.assertEqual(entry["value"], "active")
        self.assertEqual(entry["metadata"]["label"], "Ada")
        self.assertFalse(self.log.exists(), "wrangler must not run")
        self.assertFalse(self.store.exists())
        # The key file is required, and only create works this way.
        no_out = self.run_script("--api", "create", "--label", "Bo", check=False)
        self.assertNotEqual(no_out.returncode, 0)
        self.assertNotIn("bmhub_tk_", no_out.stdout + no_out.stderr)
        self.assertNotEqual(self.run_script("--api", "list", check=False).returncode, 0)
        self.assertFalse(self.log.exists())


if __name__ == "__main__":
    unittest.main()
