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
NAMES = ["quvb", "ZYXNOR-PC"]
ENCODINGS = ("utf-8", "cp1252", "utf-16-le", "utf-16-be")
HEADER = b"MZ" + bytes(0x3A) + (0x40).to_bytes(4, "little") + b"PE\0\0"


def rsds(name: bytes) -> bytes:
    return b"RSDS" + bytes(range(20)) + name + b"\0"


class Problems(unittest.TestCase):
    def problems(self, data: bytes) -> list[str]:
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "hub.exe"
            path.write_bytes(HEADER + data)
            return b.problems(path, [FOLDER], NAMES)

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
            r"\\server/share\src\file.cpp",
            "//server/share/src/file.cpp",
            "\\\\?\\E:\\" + "subdir\\" * 40 + "file.cpp",
            "E:\\" + "subdir\\" * 4000 + "file.cpp",
            r"E:\a\lib.rsE:\b\main.txt",
        ):
            for encoding in ENCODINGS:
                for before in (b"\0\0", b"\0\0\0", "text".encode(encoding)):
                    data = before + text.encode(encoding) + b"\0\0"
                    self.assertTrue(self.problems(data), (text, encoding, before))

    def test_a_folder_with_an_accent_is_found_in_every_encoding(self):
        for encoding in ENCODINGS:
            for before in (b"", b"x"):
                found = b.find_paths(before + r"C:\USERS\RENÉE\x".encode(encoding), [r"C:\Users\Renée"], [])
                self.assertEqual(found, [r"the build folder C:\Users\Renée"], (encoding, before))

    def test_urls_and_other_text_pass(self):
        for text in ("https://example.com/a/src/lib.rs", r"C:\Program Files\BuildMed\Library", r"\\.\pipe\buildmed", r"C:\data\config.rss"):
            for encoding in ENCODINGS:
                self.assertEqual(self.problems(b"\0\0" + text.encode(encoding) + b"\0\0"), [], text)

    def test_a_machine_name_is_found_without_a_path(self):
        for text in ("built by QUVB", "quvb_cache", "xzyxnor-pcx"):
            for encoding in ENCODINGS:
                for before in (b"\0\0", b"\0\0\0"):
                    self.assertTrue(self.problems(before + text.encode(encoding) + b"\0\0"), (text, encoding))
        self.assertEqual(self.problems(b"a quvbert"), [], "a short name counts only as a whole word")

    def test_machine_names_leave_out_generic_folders(self):
        with (
            mock.patch.object(b.getpass, "getuser", lambda: "zyx"),
            mock.patch.object(b.platform, "node", lambda: "QUV-PC"),
            mock.patch.object(b.tempfile, "gettempdir", lambda: "/tmp/quvtemp"),
            mock.patch.dict(os.environ, {"USERNAME": "Admin", "COMPUTERNAME": "QUV-PC"}),
        ):
            names = b.machine_names([Path("/home/zyx/.cargo"), Path("/src/clinic/buildmed-hub")])
        self.assertEqual(names, ["clinic", "quv-pc", "quvtemp", "zyx"])

    def test_a_pdb_path_is_found(self):
        for name in (b"E:\\x\\buildmed_hub.pdb", b"target\\release\\buildmed_hub.pdb", b"/x/buildmed_hub.pdb"):
            self.assertTrue(self.problems(rsds(name)), name)

    def test_a_file_that_is_no_executable_fails(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "hub.exe"
            path.write_bytes(b"")
            self.assertTrue(b.problems(path, [FOLDER], NAMES))
            self.assertFalse(b.check([Path(folder) / "none.exe"], [Path(FOLDER)]))


class Bundling(unittest.TestCase):
    """A clean executable from an earlier build must never vouch for the one being bundled."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.hub = self.write("target/release/BuildMed Hub.exe")
        self.calls = []
        self.packed = {"BuildMed Hub.exe": b"", "hub-anchor.exe": b"", "uninstall.exe": b""}
        clean = {k: v for k, v in os.environ.items() if not k.startswith(("CARGO_", "RUSTFLAGS", b.STARTED))}
        for patch in (
            mock.patch.object(b, "ROOT", self.root),
            mock.patch.object(b, "build_folders", lambda: [(Path(FOLDER), "cargo")]),
            mock.patch.object(b, "machine_names", lambda folders: NAMES),
            mock.patch.object(b, "seven_zip", lambda: "7z"),
            mock.patch.object(b, "unpack", lambda tool, setup, into: self.unpacked()),
            mock.patch.dict(os.environ, clean, clear=True),
        ):
            patch.start()
            self.addCleanup(patch.stop)

    def write(self, name: str, data: bytes = b"") -> Path:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(HEADER + data)
        return path

    def unpacked(self) -> list[Path]:
        return [self.write(f"unpacked/{name}", data) for name, data in self.packed.items()]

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

    def test_what_the_setup_really_holds_is_checked(self):
        for name, data in (
            ("BuildMed Hub.exe", FOLDER.encode()),
            ("uninstall.exe", "quvb".encode("utf-16-le")),
            ("buildmed_hub.pdb", b""),
        ):
            with mock.patch.dict(self.packed, {name: data}):
                self.assertEqual(self.build(("target/release/BuildMed Hub.exe", b""), *self.REST), 1, name)
        del self.packed["uninstall.exe"]
        self.assertEqual(self.build(("target/release/BuildMed Hub.exe", b""), *self.REST), 1)

    def test_no_7_zip_stops_the_build(self):
        with mock.patch.object(b, "seven_zip", lambda: None):
            self.assertEqual(self.build(), 2)
        self.assertEqual(self.calls, [])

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
