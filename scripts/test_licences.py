#!/usr/bin/env python3
"""Unit tests for scripts/licences.py: python3 -I scripts/test_licences.py"""

import importlib.util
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


if __name__ == "__main__":
    sys.exit(unittest.main())
