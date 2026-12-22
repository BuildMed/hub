#!/usr/bin/env python3
"""Tests for build_installer.py's search for build paths, and for what it lets Tauri bundle.

    python -I scripts/test_build_installer.py
"""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_installer as b

FOLDER = "D:\\Quvbert Zyxnor\\cargo"
HEADER = b"MZ" + bytes(0x3A) + (0x40).to_bytes(4, "little") + b"PE\0\0"


def rsds(name: bytes) -> bytes:
    return b"RSDS" + bytes(range(20)) + name + b"\0"


class Problems(unittest.TestCase):
    def problems(self, data: bytes) -> list[str]:
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "hub.exe"
            path.write_bytes(HEADER + data)
            return b.problems(path, [FOLDER])

    def test_a_clean_executable_passes(self):
        clean = rb"cargo\registry\src\a-1.0\src\lib.rs /rustc/ab12/library/core/src/fmt.rs C:\Program Files\BuildMed"
        self.assertEqual(self.problems(clean + rsds(b"buildmed_hub.pdb")), [])

    def test_a_build_folder_is_found_in_any_spelling(self):
        for text in (FOLDER, FOLDER.lower(), FOLDER.replace("\\", "/"), FOLDER.replace("\\", "\\\\")):
            for data in (text.encode(), text.encode("utf-16-le"), b"x" + text.encode("utf-16-le")):
                self.assertTrue(self.problems(b"\x01" + data + b"\0"), data)

    def test_another_machines_source_path_is_found_in_every_encoding(self):
        for text in (
            r"E:\other\src\file.cpp",
            "E:/other/src/file.c",
            r"C:\Users\Renée\src\lib.rs",
            r"\\host\share\src\lib.rs",
            r"\\host\Build Files\a.obj",
            r"\\?\UNC\host\share\src\lib.rs",
            r"\\\\host\\share\\src\\lib.rs",
        ):
            for encoding in ("utf-8", "cp1252", "utf-16-le"):
                for before in (b"\0\0", b"\0\0\0", "text".encode(encoding)):
                    data = before + text.encode(encoding) + b"\0\0"
                    self.assertTrue(self.problems(data), (text, encoding, before))

    def test_a_folder_with_an_accent_is_found_in_every_encoding(self):
        for encoding in ("utf-8", "cp1252", "utf-16-le"):
            for before in (b"", b"x"):
                found = b.find_paths(before + r"C:\USERS\RENÉE\x".encode(encoding), [r"C:\Users\Renée"])
                self.assertEqual(found, [r"C:\Users\Renée"], (encoding, before))

    def test_urls_and_other_text_pass(self):
        for text in ("https://example.com/a/src/lib.rs", r"C:\Program Files\BuildMed\Library", r"\\.\pipe\buildmed"):
            for encoding in ("utf-8", "utf-16-le"):
                self.assertEqual(self.problems(b"\0\0" + text.encode(encoding) + b"\0\0"), [], text)

    def test_a_pdb_path_is_found(self):
        for name in (b"E:\\x\\buildmed_hub.pdb", b"target\\release\\buildmed_hub.pdb", b"/x/buildmed_hub.pdb"):
            self.assertTrue(self.problems(rsds(name)), name)

    def test_a_file_that_is_no_executable_fails(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "hub.exe"
            path.write_bytes(b"")
            self.assertTrue(b.problems(path, [FOLDER]))
            self.assertFalse(b.check([Path(folder) / "none.exe"], [FOLDER]))


class Bundling(unittest.TestCase):
    """A clean executable from an earlier build must never vouch for the one being bundled."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.hub = self.write("target/release/BuildMed Hub.exe")
        self.calls = []
        clean = {k: v for k, v in os.environ.items() if not k.startswith(("CARGO_", "RUSTFLAGS", b.STARTED))}
        for patch in (
            mock.patch.object(b, "ROOT", self.root),
            mock.patch.object(b, "build_folders", lambda: [(Path(FOLDER), "cargo")]),
            mock.patch.dict(os.environ, clean, clear=True),
        ):
            patch.start()
            self.addCleanup(patch.stop)

    def write(self, name: str, data: bytes = b"") -> Path:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(HEADER + data)
        return path

    def build(self, *outputs: tuple[str, bytes]) -> int:
        """Runs the script with a stand-in for Cargo that writes `outputs`, then runs the hook as Tauri would."""

        def cargo(args, cwd, env):
            self.calls.append(args)
            for name, data in outputs:
                self.write(name, data)
            with mock.patch.dict(os.environ, env):
                return subprocess.CompletedProcess(args, b.main(["--before-bundle"]))

        with mock.patch.object(b.subprocess, "run", cargo):
            return b.main([])

    REST = (
        ("target/x86_64-pc-windows-msvc/release/hub-anchor.exe", b""),
        ("target/release/bundle/nsis/BuildMed Hub_0.1.0_x64-setup.exe", b""),
    )

    def test_a_clean_build_passes(self):
        self.assertEqual(self.build(("target/release/BuildMed Hub.exe", b""), *self.REST), 0)

    def test_a_build_path_fails(self):
        self.assertEqual(self.build(("target/release/BuildMed Hub.exe", FOLDER.encode()), *self.REST), 1)

    def test_a_plain_tauri_build_is_refused_even_with_a_clean_executable(self):
        self.assertEqual(b.main(["--before-bundle"]), 1)
        with mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": str(self.root / "elsewhere")}):
            self.assertEqual(b.main(["--before-bundle"]), 1)

    def test_a_build_that_goes_elsewhere_fails(self):
        # As a target folder or triple in a Cargo config would do.
        for place in ("elsewhere/release", "target/x86_64-pc-windows-msvc/release"):
            self.write("target/release/BuildMed Hub.exe")
            self.assertEqual(self.build((f"{place}/BuildMed Hub.exe", FOLDER.encode()), *self.REST), 1)
            self.assertFalse(self.hub.exists())

    def test_overrides_are_refused_before_building(self):
        for name in ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_TARGET", "RUSTFLAGS"):
            with mock.patch.dict(os.environ, {name: "x"}):
                self.assertEqual(self.build(), 2)
        self.assertEqual(self.calls, [])


if __name__ == "__main__":
    unittest.main()
