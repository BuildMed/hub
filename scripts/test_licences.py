#!/usr/bin/env python3
"""Unit tests for scripts/licences.py: python3 -I scripts/test_licences.py"""

import importlib.util
import json
import os
import subprocess
import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("licences", Path(__file__).resolve().parent / "licences.py")
licences = importlib.util.module_from_spec(spec)
spec.loader.exec_module(licences)

STD = "The Rust standard library\nToolchain: rustc 1.0.0\nCrate: std 0.0.0\nnotice"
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


def package(name, folder, buildmed=None, features=None):
    manifest = licences.ROOT / folder / "Cargo.toml"
    pkg = {"name": name, "manifest_path": str(manifest), "metadata": {"buildmed": buildmed} if buildmed else None}
    if features is not None:
        pkg["features"] = features
    return pkg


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

    def test_launcher_executable_may_declare_targets_without_product(self):
        files = licences.notice_files([
            package("buildmed-hub", "apps/hub/src-tauri", {"targets": ["x86_64-pc-windows-msvc"]}),
            package("hub-ui", "apps/hub", {"targets": ["wasm32-unknown-unknown"]}),
        ])
        self.assertEqual(files, {licences.NOTICES: ("BuildMed Hub", ["buildmed-hub", "hub-ui"], True)})

    def test_per_app_targets_and_features_are_validated(self):
        deny_targets = licences.load_deny()[1]
        cfg = licences.app_config(
            package("app", "apps/nonexistent", {
                "targets": ["x86_64-pc-windows-msvc"],
                "features": ["release-only"],
                "no-default-features": True,
            }, features={"default": [], "release-only": []}),
            deny_targets,
        )
        self.assertEqual(cfg["targets"], ("x86_64-pc-windows-msvc",))
        self.assertEqual(cfg["features"], ("release-only",))
        self.assertTrue(cfg["no_default_features"])

        for bad in [
            {"targets": []},
            {"targets": ["x86_64-pc-windows-msvc", "x86_64-pc-windows-msvc"]},
            {"targets": ["sparc-unknown-none"]},
            {"features": ["missing"]},
            {"features": ["release-only", "release-only"]},
            {"no-default-features": "yes"},
        ]:
            with self.assertRaises(licences.GateError, msg=bad):
                licences.app_config(
                    package("app", "apps/nonexistent", bad, features={"release-only": []}),
                    deny_targets,
                )

    def test_windows_bundle_uses_the_checked_file_and_zlib(self):
        with tempfile.TemporaryDirectory(dir=licences.ROOT) as folder:
            root = Path(folder)
            config = root / "tauri.windows.conf.json"
            base = {"bundle": {"windows": {"nsis": {"compression": "zlib"}}}}
            resources = {"../licenses/THIRD-PARTY-NOTICES.txt": "THIRD-PARTY-NOTICES.txt"}
            bundle = {"resources": resources}
            config.write_text(json.dumps({"bundle": bundle}), encoding="utf-8")
            licences.check_windows_bundle(root, base)
            with self.assertRaisesRegex(licences.GateError, "zlib"):
                licences.check_windows_bundle(root, {})
            bundle["windows"] = {"nsis": {"compression": "lzma"}}
            config.write_text(json.dumps({"bundle": bundle}), encoding="utf-8")
            with self.assertRaisesRegex(licences.GateError, "zlib"):
                licences.check_windows_bundle(root, base)
            for wrong in ({"copy.txt": licences.NOTICES.name}, {next(iter(resources)): "subdir/notices.txt"}):
                config.write_text(json.dumps({"bundle": {"resources": wrong}}), encoding="utf-8")
                with self.assertRaisesRegex(licences.GateError, "must bundle"):
                    licences.check_windows_bundle(root, base)

    def test_packaging_config_features_must_be_covered_by_metadata(self):
        deny_targets = licences.load_deny()[1]
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "tauri.conf.json").write_text('{"build": {"features": ["updater"]}}', encoding="utf-8")
            pkg = {"name": "desktop", "manifest_path": str(root / "Cargo.toml"),
                   "metadata": {"buildmed": {"targets": ["x86_64-pc-windows-msvc"]}},
                   "features": {"default": [], "updater": []}}
            with self.assertRaisesRegex(licences.GateError, "tauri.conf.json"):
                licences.app_config(pkg, deny_targets)
            pkg["metadata"]["buildmed"]["features"] = ["updater"]
            self.assertEqual(licences.app_config(pkg, deny_targets)["features"], ("updater",))

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "index.html").write_text(
                '<link data-trunk rel="rust" data-cargo-features="ssr,metrics" />', encoding="utf-8")
            pkg = {"name": "web", "manifest_path": str(root / "Cargo.toml"),
                   "metadata": {"buildmed": {"targets": ["x86_64-pc-windows-msvc"]}},
                   "features": {"default": [], "ssr": [], "metrics": []}}
            with self.assertRaisesRegex(licences.GateError, "wasm32-unknown-unknown"):
                licences.app_config(pkg, deny_targets)
            pkg["metadata"]["buildmed"]["targets"] = ["wasm32-unknown-unknown"]
            with self.assertRaisesRegex(licences.GateError, "index.html"):
                licences.app_config(pkg, deny_targets)
            pkg["metadata"]["buildmed"]["features"] = ["ssr", "metrics"]
            self.assertEqual(licences.app_config(pkg, deny_targets)["features"], ("ssr", "metrics"))
            pkg["metadata"]["buildmed"]["no-default-features"] = True
            with self.assertRaisesRegex(licences.GateError, "no-default-features"):
                licences.app_config(pkg, deny_targets)
            (root / "index.html").write_text(
                '<link data-trunk rel="rust" data-cargo-features="ssr,metrics" data-cargo-no-default-features />',
                encoding="utf-8")
            self.assertTrue(licences.app_config(pkg, deny_targets)["no_default_features"])

    def test_member_tree_passes_per_app_targets_and_features(self):
        seen = []
        saved_run = licences.run
        licences.member_tree.cache_clear()
        try:
            def fake_run(args, **kwargs):
                seen.append(args)
                return "app v0.1.0\tMIT\n"

            licences.run = fake_run
            licences.member_tree("app", ("wasm32-unknown-unknown",), ("csr", "extra"), True)
        finally:
            licences.run = saved_run
            licences.member_tree.cache_clear()
        self.assertEqual(len(seen), 1)
        self.assertIn("--no-default-features", seen[0])
        self.assertIn("--features", seen[0])
        self.assertEqual(seen[0][seen[0].index("--features") + 1], "csr,extra")
        self.assertIn("wasm32-unknown-unknown", seen[0])

    def test_only_committed_product_notices_nobody_produces_are_strays(self):
        files = {licences.NOTICES: None, licences.ROOT / "apps/hub-test-app/THIRD-PARTY-NOTICES.txt": None}
        tracked = ["licenses/THIRD-PARTY-NOTICES.txt", "apps/hub-test-app/THIRD-PARTY-NOTICES.txt",
                   "apps/old-app/THIRD-PARTY-NOTICES.txt", "apps/hub/README.md", "docs/THIRD-PARTY-NOTICES.txt"]
        self.assertEqual(licences.stray_notices(files, tracked), ["apps/old-app/THIRD-PARTY-NOTICES.txt"])

    def test_a_product_with_no_third_party_code_says_so(self):
        text = licences.render("Hub Test App", [], False, STD)
        self.assertTrue(text.startswith("Hub Test App: third-party notices\n\nHub Test App uses no third-party crates"))
        self.assertEqual(text.count("=" * 100), 1)

    def test_every_notices_file_carries_the_rust_standard_library(self):
        for product, sections, extras in [("Hub Test App", [], False), ("BuildMed Hub", [("MIT", ["a 1.0.0"], "x")], True)]:
            text = licences.render(product, sections, extras, STD)
            self.assertIn(f"{'=' * 100}\n{STD}\n", text)

    def test_only_the_launcher_carries_the_extra_notices(self):
        extra = sorted(licences.EXTRA.glob("*.txt"))
        self.assertTrue(extra)
        first = licences.normalise(extra[0].read_text(encoding="utf-8"))
        self.assertIn(first, licences.render("BuildMed Hub", [], True, STD))
        self.assertNotIn(first, licences.render("Hub Test App", [("MIT", ["a 1.0.0"], "text")], False, STD))


class RustStdTest(unittest.TestCase):
    def test_the_committed_file_has_a_valid_digest_and_the_known_sections(self):
        # Regenerating it needs rust-src: CI runs `licences.py rust-std --check` for that.
        text, toolchain, targets = licences.load_rust_std()
        self.assertTrue(toolchain.startswith("rustc "))
        self.assertEqual(targets, ", ".join(licences.load_deny()[1]))
        for crate in ["compiler_builtins", "hashbrown", "rustc-demangle", "addr2line", "gimli", "miniz_oxide",
                      "adler2", "memchr", "dlmalloc"]:
            self.assertRegex(text, rf"(?m)^Crate: {crate} ")
        self.assertIn("LLVM Exceptions to the Apache 2.0 License", text)
        self.assertIn("[library/compiler-builtins/libm/LICENSE.txt]", text)
        self.assertIn("Rich Felker", text)

    def test_a_missing_or_foreign_file_fails(self):
        original = licences.RUST_STD
        with tempfile.TemporaryDirectory() as folder:
            try:
                licences.RUST_STD = Path(folder) / "rust-std.txt"
                with self.assertRaisesRegex(licences.GateError, "missing"):
                    licences.load_rust_std()
                licences.RUST_STD.write_text("hand-written notices\n", encoding="utf-8")
                with self.assertRaisesRegex(licences.GateError, "isn't what"):
                    licences.load_rust_std()
                good = original.read_text(encoding="utf-8")
                start, end = good.index("Crate: dlmalloc "), good.index("Crate: gimli ")
                licences.RUST_STD.write_text(good[:start] + good[end:], encoding="utf-8")
                with self.assertRaisesRegex(licences.GateError, "digest"):
                    licences.load_rust_std()
            finally:
                licences.RUST_STD = original

    def test_a_file_from_another_toolchain_warns_and_a_release_refuses_it(self):
        saved = licences.rustc_version, licences.shipping_crates, licences.rust_std
        try:
            licences.rustc_version = lambda: "rustc 0.0.0 (another)"
            licences.shipping_crates = lambda targets: (["app"], {})
            licences.rust_std = lambda check_only: self.fail("a stale file must be refused before regenerating")
            with contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(licences.check(False), 0)
            self.assertIn("WARNING", out.getvalue())
            with contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(licences.check(True), 1)
            self.assertIn("rustc 0.0.0 (another)", out.getvalue())
        finally:
            licences.rustc_version, licences.shipping_crates, licences.rust_std = saved

    def test_release_check_fails_when_rust_std_regeneration_differs(self):
        _, std_toolchain, _ = licences.load_rust_std()
        saved = (licences.rustc_version, licences.shipping_crates, licences.rust_std, licences.build_sections)
        calls = []
        try:
            licences.rustc_version = lambda: std_toolchain
            licences.shipping_crates = lambda targets: (["app"], {})
            licences.rust_std = lambda check_only: (calls.append(check_only), 1)[1]
            licences.build_sections = lambda *a, **kw: self.fail("should stop once rust_std(True) fails")
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(licences.check(False), 0)
                self.assertEqual(calls, [])
                self.assertEqual(licences.check(True), 1)
                self.assertEqual(calls, [True])
        finally:
            licences.rustc_version, licences.shipping_crates, licences.rust_std, licences.build_sections = saved

    def test_the_rust_std_check_compares_only_on_the_same_toolchain(self):
        original, saved = licences.RUST_STD, (licences.generate_rust_std, licences.rustc_version)
        with tempfile.TemporaryDirectory() as folder:
            try:
                licences.RUST_STD = Path(folder) / "rust-std.txt"
                targets = licences.load_deny()[1]
                made = licences.render_rust_std("rustc 1.0.0", targets, "abc", [], [], [], ("cb", "1", []),
                                                {("x", "1"): {"licence": "MIT", "url": "u", "authors": "",
                                                              "notices": [("LICENSE", "text")]}})
                licences.RUST_STD.write_text(made, encoding="utf-8", newline="\n")
                licences.rustc_version = lambda: "rustc 1.0.0"
                with contextlib.redirect_stdout(io.StringIO()):
                    licences.generate_rust_std = lambda: (made, 1)
                    self.assertEqual(licences.rust_std(True), 0)
                    licences.generate_rust_std = lambda: (made.replace("text", "other text"), 1)
                    self.assertEqual(licences.rust_std(True), 1)
                    licences.rustc_version = lambda: "rustc 2.0.0"
                    licences.generate_rust_std = lambda: self.fail(
                        "rust-std --check must compare toolchain before regenerating"
                    )
                    self.assertEqual(licences.rust_std(True), 0)
            finally:
                licences.RUST_STD = original
                licences.generate_rust_std, licences.rustc_version = saved

    def test_in_tree_entries_join_nested_exceptions_to_their_parent(self):
        page = """<h2 id="in-tree-files">In-tree files</h2>
        <div><p><b>File/Directory:</b> <code>.</code></p><p><b>License:</b> Apache-2.0 OR MIT</p>
          <p><b>Copyright:</b> The Rust Project Developers</p><p><b>Exceptions:</b></p>
          <div><p><b>File/Directory:</b> <code>library/core/src/unicode</code></p>
            <p><b>License:</b> Unicode-3.0</p><p><b>Copyright:</b> Unicode, Inc</p>
            <div><p><b>File/Directory:</b> <code>mod.rs</code></p><p><b>License:</b> Apache-2.0 OR MIT</p></div>
          </div>
          <div><p><b>File/Directory:</b> <code>library/backtrace</code></p><p><b>License:</b> Apache-2.0 OR MIT</p>
            <p><b>Copyright:</b> 2014 Alex Crichton &#60;a@b&#62;</p>
            <div><p><b>File/Directory:</b> <code>src</code></p><p><b>License:</b> MIT</p>
              <div><p><b>File/Directory:</b> <code>deep.rs</code></p><p><b>License:</b> ISC</p></div>
            </div>
          </div>
        </div>
        <h2 id="out-of-tree-dependencies">Out-of-tree dependencies</h2>"""
        self.assertEqual(licences.parse_copyright_html(page), [
            (".", "Apache-2.0 OR MIT", ("The Rust Project Developers",)),
            ("library/core/src/unicode", "Unicode-3.0", ("Unicode, Inc",)),
            ("library/core/src/unicode/mod.rs", "Apache-2.0 OR MIT", ()),
            ("library/backtrace", "Apache-2.0 OR MIT", ("2014 Alex Crichton <a@b>",)),
            ("library/backtrace/src", "MIT", ()),
            ("library/backtrace/src/deep.rs", "ISC", ()),
        ])
        with self.assertRaises(licences.GateError):
            licences.parse_copyright_html("<html>no sections</html>")

    def test_cargo_tree_lines_are_parsed_with_or_without_a_path(self):
        output = ("std v0.0.0 (C:\\rust\\library\\std)\tMIT OR Apache-2.0\n"
                  "hashbrown v0.17.1\tMIT OR Apache-2.0 (*)\n\n"
                  "windows-link v0.0.0 (C:\\rust\\library\\windows_link)\t\n")
        self.assertEqual(list(licences.parse_tree(output)), [
            (("std", "0.0.0"), "MIT OR Apache-2.0"),
            (("hashbrown", "0.17.1"), "MIT OR Apache-2.0"),
            (("windows-link", "0.0.0"), ""),
        ])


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
