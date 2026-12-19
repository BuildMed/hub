#!/usr/bin/env python3
"""Unit tests for scripts/licences.py: python3 -I scripts/test_licences.py"""

import importlib.util
import os
import subprocess
import sys
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("licences", Path(__file__).resolve().parent / "licences.py")
licences = importlib.util.module_from_spec(spec)
spec.loader.exec_module(licences)

ALLOWED = {"MIT", "Apache-2.0", "BSD-3-Clause", "ISC", "Unicode-3.0", "Zlib"}


class LicenceExpressionTest(unittest.TestCase):
    def allowed(self, expression):
        return licences.licence_allowed(expression, ALLOWED)

    def test_single(self):
        self.assertTrue(self.allowed("MIT"))
        self.assertFalse(self.allowed("MPL-2.0"))

    def test_or_needs_one_allowed_branch(self):
        self.assertTrue(self.allowed("MIT OR Apache-2.0"))
        self.assertTrue(self.allowed("MPL-2.0 OR MIT"))
        self.assertFalse(self.allowed("MPL-2.0 OR GPL-3.0-only"))

    def test_and_needs_every_part(self):
        self.assertTrue(self.allowed("(MIT OR Apache-2.0) AND Unicode-3.0"))
        self.assertFalse(self.allowed("MIT AND BSL-1.0"))

    def test_with_is_one_licence(self):
        self.assertFalse(self.allowed("Apache-2.0 WITH LLVM-exception"))
        self.assertTrue(self.allowed("Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"))
        self.assertTrue(licences.licence_allowed("Apache-2.0 WITH LLVM-exception", {"Apache-2.0 WITH LLVM-exception"}))

    def test_precedence_and_binds_tighter_than_or(self):
        self.assertTrue(self.allowed("BSL-1.0 AND MPL-2.0 OR MIT"))
        self.assertFalse(self.allowed("BSL-1.0 AND (MPL-2.0 OR MIT)"))

    def test_old_slash_syntax_is_or(self):
        self.assertTrue(self.allowed("MIT/Apache-2.0"))

    def test_malformed_expressions_are_errors(self):
        for expression in ["MIT OR", "(MIT", "MIT)", "AND MIT", "MIT Apache-2.0"]:
            with self.assertRaises(licences.GateError, msg=expression):
                self.allowed(expression)


class NoticeTextTest(unittest.TestCase):
    def test_template_copyright_lines_are_placeholders(self):
        self.assertTrue(licences.is_placeholder("MIT", "Copyright (c) <year> <copyright holders>"))
        self.assertTrue(licences.is_placeholder("BSD-3-Clause", "Copyright (c) <YEAR>, <OWNER>"))
        self.assertFalse(licences.is_placeholder("MIT", "Copyright (c) 2019-2025 Frank Denis"))

    def test_apache_appendix_is_not_a_placeholder(self):
        self.assertFalse(licences.is_placeholder("Apache-2.0", "Copyright [yyyy] [name of copyright owner]"))


def package(name, folder, buildmed=None):
    manifest = licences.ROOT / folder / "Cargo.toml"
    return {"name": name, "manifest_path": str(manifest), "metadata": {"buildmed": buildmed} if buildmed else None}


class NoticeFilesTest(unittest.TestCase):
    def test_products_get_their_own_file_and_the_rest_is_the_launcher(self):
        files = licences.notice_files([
            package("buildmed-hub", "apps/hub/src-tauri"),
            package("hub-ui", "apps/hub"),
            package("hub-engine", "crates/hub-engine"),
            package("hub-test-app", "apps/hub-test-app", {"product": "Hub Test App"}),
        ])
        self.assertEqual(files, {
            licences.NOTICES: ("BuildMed Hub", ["buildmed-hub", "hub-ui"], True),
            licences.ROOT / "apps/hub-test-app/THIRD-PARTY-NOTICES.txt": ("Hub Test App", ["hub-test-app"], False),
        })

    def test_bad_product_entries_are_refused(self):
        hub = package("buildmed-hub", "apps/hub/src-tauri")
        for buildmed in [{"notices": "NOTICES.txt"}, {"product": " "}, {"product": 1},
                         {"product": "Hub Test App", "notices": "../NOTICES.txt"}]:
            with self.assertRaises(licences.GateError, msg=buildmed):
                licences.notice_files([hub, package("app", "apps/app", buildmed)])
        same = {"product": "App"}
        with self.assertRaises(licences.GateError):
            licences.notice_files([hub, package("a", "apps/a", same), package("b", "apps/a", same)])

    def test_the_launcher_executable_keeps_the_launcher_notices(self):
        with self.assertRaises(licences.GateError):
            licences.notice_files([package("buildmed-hub", "apps/hub/src-tauri", {"product": "Hub"}),
                                   package("hub-ui", "apps/hub")])
        with self.assertRaises(licences.GateError):
            licences.notice_files([package("hub-ui", "apps/hub")])

    def test_only_committed_product_notices_nobody_produces_are_strays(self):
        files = {licences.NOTICES: None, licences.ROOT / "apps/hub-test-app/THIRD-PARTY-NOTICES.txt": None}
        tracked = ["licenses/THIRD-PARTY-NOTICES.txt", "apps/hub-test-app/THIRD-PARTY-NOTICES.txt",
                   "apps/old-app/THIRD-PARTY-NOTICES.txt", "apps/hub/README.md", "docs/THIRD-PARTY-NOTICES.txt"]
        self.assertEqual(licences.stray_notices(files, tracked), ["apps/old-app/THIRD-PARTY-NOTICES.txt"])

    def test_a_product_with_no_third_party_code_says_so(self):
        text = licences.render("Hub Test App", [], False)
        self.assertTrue(text.startswith("Hub Test App: third-party notices\n\nHub Test App uses no third-party crates"))
        self.assertNotIn("=" * 100, text)

    def test_only_the_launcher_carries_the_extra_notices(self):
        extra = sorted(licences.EXTRA.glob("*.txt"))
        self.assertTrue(extra)
        first = licences.normalise(extra[0].read_text(encoding="utf-8"))
        self.assertIn(first, licences.render("BuildMed Hub", [], True))
        self.assertNotIn(first, licences.render("Hub Test App", [("MIT", ["a 1.0.0"], "text")], False))


class CargoOutputTest(unittest.TestCase):
    def test_cargo_runs_without_colour(self):
        seen = {}

        def fake_run(args, **kwargs):
            seen.update(kwargs)
            return subprocess.CompletedProcess(args, 0, "", "")

        original = licences.subprocess.run
        licences.subprocess.run = fake_run
        try:
            os.environ["CARGO_TERM_COLOR"] = "always"
            licences.run(["cargo", "tree"])
        finally:
            licences.subprocess.run = original
            os.environ.pop("CARGO_TERM_COLOR", None)
        self.assertEqual(seen["env"]["CARGO_TERM_COLOR"], "never")
        self.assertEqual(seen["encoding"], "utf-8")


if __name__ == "__main__":
    sys.exit(unittest.main())
