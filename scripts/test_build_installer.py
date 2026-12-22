#!/usr/bin/env python3
"""Tests for build_installer.py's search for build paths.

    python -I scripts/test_build_installer.py
"""

import sys
import tempfile
import unittest
from pathlib import Path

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

    def test_another_machines_source_path_is_found(self):
        self.assertTrue(self.problems(b"\0E:\\someone\\a-1.0\\src\\lib.rs\0"))

    def test_a_pdb_path_is_found(self):
        for name in (b"E:\\x\\buildmed_hub.pdb", b"target\\release\\buildmed_hub.pdb", b"/x/buildmed_hub.pdb"):
            self.assertTrue(self.problems(rsds(name)), name)

    def test_a_file_that_is_no_executable_fails(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "hub.exe"
            path.write_bytes(b"")
            self.assertTrue(b.problems(path, [FOLDER]))
            self.assertFalse(b.check([Path(folder) / "none.exe"], [FOLDER]))


if __name__ == "__main__":
    unittest.main()
