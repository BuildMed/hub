#!/usr/bin/env python3
"""Tests for package_test_app.py: what it writes beside the folder, and when it refuses.

    python -I scripts/test_package_test_app.py
"""

import contextlib
import hashlib
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import package_test_app as p

COMMIT = "0123456789abcdef0123456789abcdef01234567"


class Packaging(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.out = Path(folder.name).resolve() / "app"
        self.changes = ""
        self.shown = "1.0.0"
        self.built = 0
        for patch in (
            mock.patch.object(p, "run", self.run_command),
            mock.patch.object(p, "build", self.build),
            mock.patch.object(p.shutil, "which", lambda name: name),
            mock.patch.dict(os.environ, {k: v for k, v in os.environ.items() if not k.startswith(("CARGO_", "RUSTFLAGS"))}, clear=True),
        ):
            patch.start()
            self.addCleanup(patch.stop)

    def build(self) -> Path:
        self.built += 1
        return Path("target/release") / p.PROGRAM

    def run_command(self, *args: str, **_) -> str:
        """A stand-in for git, rustc, the staging script and the program."""
        if args[:2] == ("git", "status"):
            return self.changes
        if args[:2] == ("git", "rev-parse"):
            return COMMIT
        if args[0] == "rustc":
            return "rustc 1.2.3"
        if args[0] == "bash":
            for name, data in ((p.PROGRAM, b"program"), ("version.txt", b"1.0.0\n"), ("data/a.txt", b"a")):
                path = Path(args[4]) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            return ""
        self.assertEqual(args, (str(self.out / p.PROGRAM), "--print-version"))
        return self.shown

    def package(self, *args: str) -> int:
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            return p.main(list(args) or ["v1", str(self.out)])

    def test_it_writes_every_file_and_the_facts(self):
        self.assertEqual(self.package(), 0)
        listed = (self.out.parent / "app.files.txt").read_bytes().decode().split("\n")
        self.assertEqual(listed.pop(), "")
        digest = {name: hashlib.sha256(data).hexdigest() for name, data in ((p.PROGRAM, b"program"), ("a", b"a"))}
        self.assertEqual(len(listed), 3)
        self.assertEqual(listed[0], f"{digest['a']}  1  data/a.txt")
        self.assertEqual(listed[1], f"{digest[p.PROGRAM]}  7  {p.PROGRAM}")
        facts = json.loads((self.out.parent / "app.build.json").read_text(encoding="utf-8"))
        self.assertEqual(facts["program"], {"path": p.PROGRAM, "sha256": digest[p.PROGRAM], "size": 7})
        self.assertEqual((facts["version"], facts["commit"], facts["keys"]), ("1.0.0", COMMIT, []))
        self.assertEqual((facts["product"], facts["track"]), ("hub-test-app", "development/windows-x86_64"))

    def test_nothing_is_built_from_changed_files_or_over_something(self):
        self.changes = " M Cargo.lock"
        self.assertEqual(self.package(), 2)
        self.changes = ""
        (self.out.parent / "app.build.json").write_text("{}")
        self.assertEqual(self.package(), 2)
        self.assertEqual(self.package("v1", str(p.ROOT / "new-folder")), 2)
        with mock.patch.dict(os.environ, {"RUSTFLAGS": "x"}):
            self.assertEqual(self.package("v1", str(self.out.parent / "other")), 2)
        self.assertEqual(self.built, 0)

    def test_a_program_that_shows_another_version_fails(self):
        self.shown = "2.0.0"
        self.assertEqual(self.package(), 1)

    def test_a_failed_step_stops_it(self):
        failed = subprocess.CalledProcessError(1, "cargo")
        with mock.patch.object(p, "build", mock.Mock(side_effect=failed)), self.assertRaises(subprocess.CalledProcessError):
            self.package()
        self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
