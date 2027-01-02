#!/usr/bin/env python3
"""Tests for build_installer.py's search for build paths, and for what it lets Tauri bundle.

    python -I scripts/test_build_installer.py
"""

import contextlib
import io
import json
import os
import random
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_installer as b

REPO = b.ROOT
FOLDER = "D:\\Quvbert Zyxnor\\cargo"
FOLDERS = {"cargo": Path(FOLDER)}
NAMES = {"quvb": "the user name", "zyxnor-pc": "the computer name"}
ENCODINGS = ("utf-8", "cp1252", "utf-16-le", "utf-16-be")
HEADER = b"MZ" + bytes(0x3A) + (0x40).to_bytes(4, "little") + b"PE\0\0"


def rsds(name: bytes) -> bytes:
    return b"RSDS" + bytes(range(20)) + name + b"\0"


class Problems(unittest.TestCase):
    def problems(self, data: bytes) -> list[str]:
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "hub.exe"
            path.write_bytes(HEADER + data)
            return b.problems(path, FOLDERS, NAMES)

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
                data = before + r"C:\USERS\RENÉE\x".encode(encoding)
                found = b.find_paths(data, {"home": Path(r"C:\Users\Renée")}, {})
                self.assertRegex(found[0], "^the home folder's path: 1 found, the first at byte 0x[01]$")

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
            names = b.machine_names({"cargo": Path("/home/zyx/.cargo"), "hub": Path("/src/clinic/buildmed-hub")})
        way = "a folder name on the way to the {} folder".format
        expected = {"zyx": "the user name", "QUV-PC": "the computer name", "clinic": way("hub"), "quvtemp": way("temp")}
        self.assertEqual(names, expected)

    def names_in(self, name: str, data: bytes) -> list[str]:
        return b.find_paths(data, {}, {name: "the user name"})

    def test_a_short_name_doesnt_count_inside_compressed_data(self):
        noise = random.Random(7).randbytes(4000)
        for name in ("zyx", "quvb"):
            self.assertEqual(self.names_in(name, noise + b"\0" + name.encode() + b"\0" + noise), [], name)

    def test_a_short_name_counts_everywhere_else(self):
        code = bytes.fromhex("488b014c8b51084c8b024c8b4a084889c14c89d2e947b5ffff") * 3
        for name in ("zyx", "zÿx", "quvb"):
            for encoding in ENCODINGS:
                text = name.upper().encode(encoding)
                for before, after in (
                    (b"", b""),
                    (b"\0\0", b"\0\0"),
                    ("built by ".encode(encoding), " today".encode(encoding)),
                    ("by \u4f60\u597d ".encode("utf-8" if encoding == "cp1252" else encoding), b"\0\0"),
                    (bytes(40) + b"\x01\x02\x80\xff", b"\0\0\x90\x91" + bytes(40)),
                    (bytes(40) + b"\xff\xff", b"\0\0"),
                    (code + b"\0\0", b"\0\0" + code),
                ):
                    self.assertTrue(self.names_in(name, before + text + after), (name, encoding, before))
        # From five letters on, chance no longer spells a name, so it counts among any bytes.
        for data in (random.Random(7).randbytes(400), code):
            self.assertTrue(self.names_in("quvbe", data + b"\0quvbe\0" + data))
            self.assertTrue(self.names_in("quvbe", data + b"\xe9quvbe\0" + data), "a stray byte is no letter")

    def test_short_text_in_any_language_isnt_taken_for_compressed_data(self):
        russian = "Это обычный текст, который собрал "
        for data in (
            b"\x93Ann\x94",
            b"\xabann\xbb",
            (russian + "Ann. " + russian).encode("cp1251"),
            (russian * 3 + "Ann. " + russian * 3).encode("cp1251"),
            ("\u4f60\u597d\u4e16\u754c" * 9 + " ann " + "\u4f60\u597d\u4e16\u754c" * 9).encode("gbk"),
            ("\u4f60\u597d\u4e16\u754c" * 9 + " ann " + "\u4f60\u597d\u4e16\u754c" * 9).encode(),
        ):
            self.assertTrue(self.names_in("ann", data), data)

    def test_a_name_between_words_of_any_language_is_found(self):
        words = ("Имя", "όνομα", "imię", "tên", "nom", "名前", "이름", "שם", "اسم", "x1", "žluť", "ếch", "")
        breaks = [" ", "\t", "\r\n", "\0", *"\"'()[]{}<>.,;:!?/\\|@#$%&*+-=_~^`"]
        breaks += [*"\u00a0\u00ad\u00ab\u00bb\u00a1\u00bf\u00b7\u00a9\u00ae\u00a7\u2013\u2014\u2018\u2019\u201c\u201d\u201e\u2026\u2022\u202f\u2009\u20ac\u2030\u2032\u2122\u3000\u3001\u300c\uff08"]
        for encoding in ENCODINGS:
            for word in words:
                for gap in breaks:
                    for text in (f"{word}{gap}Ann{gap}{word}", f"{word}{gap}Ann ", f" Ann{gap}{word}"):
                        with contextlib.suppress(UnicodeEncodeError):
                            data = text.encode(encoding)
                            self.assertTrue(self.names_in("ann", data), (text, encoding))
                            self.assertTrue(self.names_in("ann", b"\0" + data + b"\0\0"), (text, encoding))

    def test_every_case_of_a_name_is_found(self):
        for name, texts in (
            ("\u0130pek", ("\u0130pek", "\u0130PEK", "i\u0307pek")),
            ("i\u0307pek", ("\u0130PEK",)),
            ("Lab\u00b5m", ("Lab\u00b5m", "LAB\u00b5M")),
            ("Stra\u00dfe", ("Stra\u00dfe", "STRA\u1e9eE")),
            ("\u039d\u03af\u03ba\u03bf\u03c2", ("\u039d\u038a\u039a\u039f\u03a3", "\u03bd\u03af\u03ba\u03bf\u03c2")),
        ):
            for text in texts:
                for encoding in ENCODINGS:
                    for before in (b"\0\0", b"\0\0\0"):
                        try:
                            data = before + text.encode(encoding) + b"\0\0"
                        except UnicodeEncodeError:
                            continue
                        self.assertTrue(self.names_in(name, data), (name, text, encoding))
        folder = {"hub": Path("D:/Lab\u00b5m/foo")}
        for encoding in ENCODINGS:
            self.assertTrue(b.find_paths("D:/\\Lab\u00b5m//foo".encode(encoding), folder, {}), encoding)

    def test_many_findings_stay_quick(self):
        data = b"quvb E:\\a\\x.rs\0" * 5000
        started = time.monotonic()
        found = b.find_paths(data, {}, NAMES)
        self.assertLess(time.monotonic() - started, 10)
        self.assertEqual([text.split(",")[0] for text in found], [
            "the user name: 5000 found", "a path to a source or build file: 5000 found"
        ])

    def test_an_accented_neighbour_continues_a_word(self):
        for data in (b"caf\xe9ann", b"\xe9ann is a longer word", b"ann\xe9\0more letters", "\u00e9ann".encode()):
            self.assertEqual(self.names_in("ann", data), [], data)
        for name in ("ann", "quvbe"):
            for word in (f"é{name}", f"{name}é", f"Jo\u00e9{name}", f"{name}\u00fcx", f"caf\u00e0{name}\u00f1o"):
                for encoding in ENCODINGS:
                    text = f"a word like {word} among others".encode(encoding)
                    self.assertEqual(self.names_in(name, text), [], (word, encoding))
        for encoding in ("utf-8", "utf-16-le", "utf-16-be"):
            self.assertEqual(self.names_in("ysa", "Eug\u00e8ne Ysa\u00ffe".encode(encoding)), [], encoding)
        # At the very start and end too, where one of UTF-16's two byte orders has no whole neighbour to read.
        for word in ("\u00e9ann", "ann\u00e9", "\u1ebfann", "ann\u1ebf", "e\u0301ann", "\u0436ann", "ann\u03c9", "\u0119ann"):
            for encoding in ("utf-8", "utf-16-le", "utf-16-be"):
                for around in ("", " ", "\0", "\0\0 text \0"):
                    data = (around + word + around).encode(encoding)
                    self.assertEqual(self.names_in("ann", data), [], (word, encoding, around))
                    self.assertEqual(self.names_in("ann", b"\0" + data + b"\0"), [], (word, encoding, around))
        for text in ("_ann_", "\u00a9ann\u00ae", "\u00abann\u00bb", "-ann."):
            for encoding in ("utf-16-le", "utf-16-be"):
                for after in (b"\1\2\3", b"\x90\x91\xff", b"\0\0"):
                    self.assertTrue(self.names_in("ann", text.encode(encoding) + after), (text, encoding, after))
        for text in ("\u00abann\u00bb", "\u00a9ann", "ann\u2019s", "\u00e9 ann"):
            for encoding in ENCODINGS:
                self.assertTrue(self.names_in("ann", f"words {text} words".encode(encoding)), (text, encoding))

    def test_findings_say_where_but_never_what(self):
        secrets = FOLDER, "E:\\Quvsecret\\x.rs", "quvb", "zyxnor-pc"
        for encoding in ENCODINGS:
            data = b"\0\0".join(text.encode(encoding) for text in secrets) + b"\0\0" + rsds(b"E:\\Quvsecret\\hub.pdb")
            with tempfile.TemporaryDirectory() as folder:
                path = Path(folder) / "hub.exe"
                path.write_bytes(HEADER + data)
                output = io.StringIO()
                with (
                    contextlib.redirect_stdout(output),
                    contextlib.redirect_stderr(output),
                    mock.patch.object(b, "machine_names", lambda folders: NAMES),
                ):
                    self.assertFalse(b.check([path], FOLDERS))
            text = output.getvalue()
            for said in (
                "the cargo folder's path: 1 found",
                "the user name: 1 found",
                "the computer name: 1 found",
                "a path to a source or build file: 2 found",
                "its .pdb named by path: 1 found",
            ):
                self.assertIn(said, text, encoding)
            for word in ("quv", "zyx", "e:\\", "e:/"):
                self.assertNotIn(word, text.lower().replace("hub.exe", ""), encoding)

    def test_the_offset_leads_to_the_finding(self):
        data = b"\xc3\xa9\xff\x81" * 9 + b" at E:\\a\\x.rs"
        self.assertEqual(b.find_paths(data, {}, {}), ["a path to a source or build file: 1 found, the first at byte 0x28"])
        data = b"by quvb, by quvb"
        self.assertEqual(self.names_in("quvb", data), ["the user name: 2 found, the first at byte 0x3"])

    def test_a_name_too_short_to_search_for_isnt_printed(self):
        output = io.StringIO()
        with (
            contextlib.redirect_stderr(output),
            mock.patch.object(b.getpass, "getuser", lambda: "qz"),
            mock.patch.dict(os.environ, {"USERNAME": "qz"}),
        ):
            self.assertNotIn("qz", b.machine_names({}))
        self.assertIn("the user name is too short", output.getvalue())
        self.assertNotIn("qz", output.getvalue())

    def test_a_failure_names_no_folder(self):
        for error, said in (
            (subprocess.CalledProcessError(2, [FOLDER + "\\7z.exe", "x", FOLDER]), "7z failed with exit code 2"),
            (PermissionError(13, "Permission denied", FOLDER), "PermissionError"),
            (FileNotFoundError(2, f"No usable temporary directory found in {[FOLDER]}"), "FileNotFoundError"),
            (ValueError(FOLDER), "ValueError"),
        ):
            # Raised as `rustc` or 7-Zip would, so the script's own line is in the traceback.
            output = io.StringIO()
            with contextlib.redirect_stderr(output), mock.patch.object(b.subprocess, "run", side_effect=error):
                with mock.patch.object(b, "seven_zip", lambda: "7z"), mock.patch.object(b, "outputs", lambda: ()):
                    with mock.patch.dict(os.environ, {"RUSTFLAGS": "", "CARGO_TARGET_DIR": ""}):
                        self.assertEqual(b.run([]), 1)
            self.assertNotIn("Quv", output.getvalue())
            self.assertRegex(output.getvalue(), f"^build_installer: {said}, at line [0-9]+ of this script\n$")

    def test_a_file_name_is_checked_but_not_printed(self):
        output = io.StringIO()
        with tempfile.TemporaryDirectory() as folder:
            files = [Path(folder) / "quvb.txt", Path(folder) / "app-quvb.js", Path(folder) / "BuildMed Hub.exe"]
            files.append(Path(folder) / "BuildMed Hub_quvb-setup.exe")
            for path in files:
                path.write_bytes(HEADER)
            with (
                contextlib.redirect_stdout(output),
                contextlib.redirect_stderr(output),
                mock.patch.object(b, "machine_names", lambda folders: NAMES),
            ):
                self.assertFalse(b.check([*files, Path(folder) / "quvb.css"], FOLDERS))
        self.assertNotIn("quvb", output.getvalue())
        for said in ("file 1 has a file name", "file 2 (.js) has a", "BuildMed Hub.exe: no", "the setup has a file name", "file 5 (.css) is"):
            self.assertIn(said, output.getvalue())

    def test_the_installed_7_zip_comes_before_path(self):
        with tempfile.TemporaryDirectory() as folder:
            env = mock.patch.dict(os.environ, {"ProgramFiles": folder})
            with env, mock.patch.object(b.shutil, "which", lambda name: "from-path"):
                self.assertEqual(b.seven_zip(), "from-path")
                installed = Path(folder) / "7-Zip/7z.exe"
                installed.parent.mkdir()
                installed.touch()
                self.assertEqual(b.seven_zip(), str(installed))

    def test_a_pdb_path_is_found(self):
        for name in (b"E:\\x\\buildmed_hub.pdb", b"target\\release\\buildmed_hub.pdb", b"/x/buildmed_hub.pdb"):
            self.assertTrue(self.problems(rsds(name)), name)

    def test_a_file_that_is_no_executable_fails(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "hub.exe"
            path.write_bytes(b"")
            self.assertTrue(b.problems(path, FOLDERS, NAMES))
            self.assertFalse(b.check([Path(folder) / "none.exe"], FOLDERS))


class Bundling(unittest.TestCase):
    """A clean executable from an earlier build must never vouch for the one being bundled."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.hub = self.write("target/release/BuildMed Hub.exe")
        self.write("licenses/THIRD-PARTY-NOTICES.txt", b"checked")
        self.calls = []
        self.stale = 0
        self.packed = {"BuildMed Hub.exe": b"", "hub-anchor.exe": b"", "uninstall.exe": b""}
        self.packed["THIRD-PARTY-NOTICES.txt"] = b"checked"
        for notice in (b.ROOT / "licenses/extra").glob("nsis*.txt"):
            self.write("licenses/extra/" + notice.name).write_bytes(notice.read_bytes())
        for plugin in ("NSISdl", "StartMenu", "System", "nsDialogs", "nsis_tauri_utils"):
            self.packed[f"$PLUGINSDIR/{plugin}.dll"] = b""
        clean = {k: v for k, v in os.environ.items() if not k.startswith(("CARGO_", "RUSTFLAGS", *b.CHANGES_A_BUILD))}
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

    def build(self, *outputs: tuple[str, bytes], args: tuple[str, ...] = (), changes: str = "",
              changed: str = "") -> int:
        """Runs the script with a stand-in for Cargo that writes `outputs`, then runs the hook as Tauri would."""

        def cargo(args, cwd, env=None, **_):
            if args[0] == "git":
                # `changes` are there before the build, and `changed` is what it leaves.
                return subprocess.CompletedProcess(args, 0, changed if self.calls else changes)
            if args[1] == "metadata":
                return subprocess.CompletedProcess(args, self.stale)
            self.env = env
            self.calls.append(args)
            for name, data in outputs:
                self.write(name, data)
            with mock.patch.dict(os.environ, env):
                return subprocess.CompletedProcess(args, b.main(["--before-bundle"]))

        with mock.patch.object(b.subprocess, "run", cargo):
            return b.main(list(args))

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
            ("THIRD-PARTY-NOTICES.txt", b"stale"),
            ("other/THIRD-PARTY-NOTICES.txt", b"checked"),
            ("$PLUGINSDIR/unknown.dll", b""),
        ):
            with mock.patch.dict(self.packed, {name: data}):
                self.assertEqual(self.build(("target/release/BuildMed Hub.exe", b""), *self.REST), 1, name)
        for name in ("uninstall.exe", "THIRD-PARTY-NOTICES.txt", "$PLUGINSDIR/System.dll"):
            with mock.patch.dict(self.packed):
                del self.packed[name]
                self.assertEqual(self.build(("target/release/BuildMed Hub.exe", b""), *self.REST), 1, name)
        self.packed["other/THIRD-PARTY-NOTICES.txt"] = self.packed.pop("THIRD-PARTY-NOTICES.txt")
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

    def release(self, hub: bytes, **options) -> int:
        """A release build that leaves `hub` as the executable."""
        if not (self.root / b.RELEASE).exists():
            self.settings({})
        return self.build(("target/release/BuildMed Hub.exe", hub), *self.REST, args=("--release",), **options)

    def settings(self, change: dict[str, str | None]) -> dict[str, str]:
        """Writes the real release values with `change` made to them; None leaves one out."""
        real = json.loads((REPO / b.RELEASE).read_text(encoding="utf-8"))
        values = {name: value for name, value in (real | change).items() if value is not None}
        path = self.root / b.RELEASE
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(values), encoding="utf-8")
        return values

    def test_a_release_is_built_with_its_values(self):
        values = self.settings({})
        whole = "\n".join(values.values()).encode()
        self.assertEqual(self.release(whole), 0)
        self.assertEqual({name: self.env[name] for name in values}, values)
        # An ordinary build gets none of them, and needs none.
        self.assertEqual(self.build(("target/release/BuildMed Hub.exe", b""), *self.REST), 0)
        self.assertFalse(values.keys() & self.env.keys())
        for name, value in values.items():
            self.assertEqual(self.release(whole.replace(value.encode(), b"")), 1, name)

    def test_a_release_with_a_value_missing_or_of_another_kind_isnt_built(self):
        for name in b.RELEASE_VALUES:
            for value in (None, "", "http://example.org", "sb_" + "secret_abc"):
                self.settings({name: value})
                with self.subTest(name=name, value=value):
                    self.assertIn(name, self.refused())
        self.settings({"BUILDMED_HUB_SENTRY_DSN": "https://example.org"})
        self.assertIn("BUILDMED_HUB_SENTRY_DSN", self.refused())
        self.assertEqual(self.calls, [])

    def refused(self) -> str:
        """What a refused release says: the setting's name, and never its value."""
        said = io.StringIO()
        with contextlib.redirect_stderr(said):
            self.assertEqual(self.release(b""), 2)
        self.assertNotIn("secret_abc", said.getvalue())
        self.assertNotIn("example.org", said.getvalue())
        return said.getvalue()

    def test_a_release_is_exactly_a_commit(self):
        self.assertEqual(self.release(b"", changes=" M Cargo.lock\n"), 2)
        for name in ("BUILDMED_HUB_WORKER_URL", "TAURI_CONFIG", "CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS", "TRUNK_BUILD_LOCKED"):
            with mock.patch.dict(os.environ, {name: "x"}):
                self.assertEqual(self.release(b""), 2, name)
        self.assertEqual(self.calls, [])

    def test_a_release_with_a_stale_lock_file_isnt_built(self):
        self.stale = 101
        self.assertEqual(self.release(b""), 2)
        self.assertEqual(self.calls, [])

    def test_a_release_build_changes_nothing_in_the_checkout(self):
        whole = "\n".join(self.settings({}).values()).encode()
        self.assertEqual(self.release(whole), 0)
        self.assertEqual(self.calls[-1], ["cargo", "tauri", "build", "--", "--locked"])
        self.assertEqual(self.env["TRUNK_BUILD_LOCKED"], "true")
        self.calls.clear()
        self.assertEqual(self.release(whole, changed=" M Cargo.lock\n"), 1)


if __name__ == "__main__":
    unittest.main()
