#!/usr/bin/env python3
"""Licence gate and third-party notices for what ships to players.

  python3 -I scripts/licences.py check            fail if a crate that ships has a licence outside the allow list
  python3 -I scripts/licences.py check --release  the same, and also refuse crates awaiting the owner's decision
                                                  and crates whose notice would name nobody
  python3 -I scripts/licences.py notices          regenerate the third-party notices files
  python3 -I scripts/licences.py notices --check  fail if a committed notices file is out of date
  python3 -I scripts/licences.py rust-std         regenerate licenses/rust-std.txt from the local Rust toolchain
  python3 -I scripts/licences.py rust-std --check fail if it differs from what this toolchain generates

What ships: every crate in the normal (not build, dev or proc-macro) dependency graph of each workspace member under
apps/, for that member's release targets and features (from [package.metadata.buildmed], defaulting to deny.toml's
[graph] targets and default features, and cross-checked against tauri.conf.json / index.html). The allow list is
deny.toml's [licenses] allow, with no exceptions: deny.toml's exceptions cover build-only crates, and this check
proves they don't ship. Crates in licenses/shipping-exceptions.toml are approved by name by the owner and pass.
Crates in licenses/pending-owner.toml await the owner's decision: `check` warns about them, and `check --release`
refuses them. Notices come from cargo-about's licence texts for exactly those crates.
Each product that ships gets its own notices file. The launcher's is licenses/THIRD-PARTY-NOTICES.txt, which covers
every member under apps/ that isn't a product of its own, followed by licenses/extra/*.txt. A member under apps/ may
configure [package.metadata.buildmed] with:
  product = "Hub Test App"      # ships on its own -> THIRD-PARTY-NOTICES.txt in its folder (not buildmed-hub)
  targets = ["..."]             # subset of deny.toml [graph] targets this member ships on
  features = ["..."]            # Cargo features enabled in release builds
  no-default-features = true    # release builds disable default features
Every Rust executable also contains the Rust standard library and the crates built into it, so every notices file
carries licenses/rust-std.txt. `rust-std` generates that file from the toolchain's COPYRIGHT-library.html (the
in-tree files), the standard library's own dependency graph and its crates' sources in the rust-src component
(library/vendor/, and the compiler-builtins and libm LICENSE.txt files). It names its toolchain and targets and
carries a digest of itself. `check` fails without it or with a wrong digest, and warns when it came from another
toolchain or target list than the local ones; `check --release` refuses that, and regenerates it to compare.
How to add a dependency: docs/dependencies.md.
"""

import functools
import hashlib
import html
from html.parser import HTMLParser
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NOTICES = ROOT / "licenses" / "THIRD-PARTY-NOTICES.txt"
EXTRA = ROOT / "licenses" / "extra"
ABOUT_CONFIG = ROOT / "about.toml"
PENDING = ROOT / "licenses" / "pending-owner.toml"
SHIPPING_EXCEPTIONS = ROOT / "licenses" / "shipping-exceptions.toml"
OVERRIDES = ROOT / "licenses" / "overrides.toml"
RUST_STD = ROOT / "licenses" / "rust-std.txt"
SHIPPING_DIR = "apps"
LAUNCHER = "BuildMed Hub"
# The launcher's own executable: it always ships with the launcher's notices.
LAUNCHER_EXE = "buildmed-hub"
# A product's notices file, in its member's folder.
PRODUCT_NOTICES = "THIRD-PARTY-NOTICES.txt"
METADATA_KEYS = {"product", "targets", "features", "no-default-features"}


class GateError(Exception):
    pass


def tokenize(expression):
    tokens = re.findall(r"\(|\)|[^\s()]+", expression.replace("/", " OR "))
    return tokens


def licence_allowed(expression, allowed):
    """Evaluate an SPDX expression: true when some choice of its OR branches uses only allowed licences."""
    tokens = tokenize(expression)
    pos = 0

    def peek():
        return tokens[pos] if pos < len(tokens) else None

    def take():
        nonlocal pos
        token = peek()
        if token is None:
            raise GateError(f"unexpected end of licence expression {expression!r}")
        pos += 1
        return token

    def parse_or():
        result = parse_and()
        while peek() == "OR":
            take()
            right = parse_and()
            result = result or right
        return result

    def parse_and():
        result = parse_with()
        while peek() == "AND":
            take()
            right = parse_with()
            result = result and right
        return result

    def parse_with():
        token = take()
        if token == "(":
            value = parse_or()
            if take() != ")":
                raise GateError(f"unbalanced parentheses in {expression!r}")
            return value
        if token in ("AND", "OR", "WITH", ")"):
            raise GateError(f"unexpected {token!r} in licence expression {expression!r}")
        name = token
        if peek() == "WITH":
            take()
            name = f"{name} WITH {take()}"
        return name in allowed

    value = parse_or()
    if peek() is not None:
        raise GateError(f"unexpected {peek()!r} in licence expression {expression!r}")
    return value


def load_deny():
    with open(ROOT / "deny.toml", "rb") as handle:
        deny = tomllib.load(handle)
    allowed = set(deny["licenses"]["allow"])
    targets = deny["graph"]["targets"]
    clarified = {c["crate"]: c["expression"] for c in deny["licenses"].get("clarify", [])}
    return allowed, targets, clarified


def run(args, cwd=ROOT, env=None):
    result = subprocess.run(args, cwd=cwd, capture_output=True, text=True, encoding="utf-8",
                            env={**os.environ, "CARGO_TERM_COLOR": "never", **(env or {})})
    if result.returncode != 0:
        raise GateError(f"{' '.join(args)} failed:\n{result.stderr.strip()}")
    return result.stdout


def locked():
    return ["--locked"] if (ROOT / "Cargo.lock").exists() else []


@functools.cache
def workspace_metadata():
    """The workspace members' `cargo metadata` packages. Cached: the notices files share one run."""
    metadata = json.loads(run(["cargo", "metadata", "--no-deps", "--format-version", "1", "--color", "never",
                               *locked()]))
    ids = set(metadata["workspace_members"])
    return [p for p in metadata["packages"] if p["id"] in ids]


def ships(package):
    return Path(package["manifest_path"]).resolve().relative_to(ROOT).parts[0] == SHIPPING_DIR


class TrunkLinkParser(HTMLParser):
    """Extract `<link data-trunk rel="rust" ...>` attributes from a Trunk index.html."""

    def __init__(self):
        super().__init__()
        self.rust_links = []

    def handle_starttag(self, tag, attrs):
        if tag.lower() != "link":
            return
        attr_map = {k.lower(): v for k, v in attrs}
        if "data-trunk" in attr_map and (attr_map.get("rel") or "").lower() == "rust":
            self.rust_links.append(attr_map)


def check_windows_bundle(folder, cfg):
    windows = folder / "tauri.windows.conf.json"
    try:
        bundle = json.loads(windows.read_text(encoding="utf-8")).get("bundle", {})
    except (OSError, ValueError) as error:
        raise GateError(f"can't read {windows}: {error}") from error
    resources = bundle.get("resources", {})
    source = os.path.relpath(NOTICES, folder).replace(os.sep, "/")
    if not isinstance(resources, dict) or resources.get(source) != NOTICES.name:
        raise GateError(f"{windows} must bundle {source} as {NOTICES.name}")
    base = cfg.get("bundle", {}).get("windows", {}).get("nsis", {})
    overrides = bundle.get("windows", {}).get("nsis", {})
    if overrides.get("compression", base.get("compression")) != "zlib":
        raise GateError("NSIS compression must be explicitly zlib")


def check_packaging_config(package, targets, features, no_default, where):
    """Cross-check `[package.metadata.buildmed]` against Tauri/Trunk packaging configs next to Cargo.toml, so a
    release-only feature in packaging config can't bypass the licence gate."""
    folder = Path(package["manifest_path"]).resolve().parent
    effective = set(features)
    if not no_default:
        effective.add("default")

    tauri_conf = folder / "tauri.conf.json"
    if tauri_conf.is_file():
        try:
            cfg = json.loads(tauri_conf.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            raise GateError(f"can't read {tauri_conf}: {error}") from error
        if package["name"] == LAUNCHER_EXE:
            check_windows_bundle(folder, cfg)
        build_features = (cfg.get("build") or {}).get("features") or []
        if not isinstance(build_features, list) or any(not isinstance(f, str) for f in build_features):
            raise GateError(f"{tauri_conf}: build.features must be a list of strings")
        missing = [f for f in build_features if f not in effective]
        if missing:
            raise GateError(
                f"{package['name']}'s tauri.conf.json enables release feature(s) not covered by {where}.features: "
                f"{', '.join(missing)}"
            )

    index_html = folder / "index.html"
    if index_html.is_file():
        parser = TrunkLinkParser()
        parser.feed(index_html.read_text(encoding="utf-8"))
        for attrs in parser.rust_links:
            if "wasm32-unknown-unknown" not in targets:
                raise GateError(
                    f"{where}.targets must include wasm32-unknown-unknown because {index_html.name} builds a "
                    "Trunk Rust app"
                )
            if "data-cargo-all-features" in attrs:
                declared = sorted(k for k in (package.get("features") or {}) if k != "default")
                missing = [f for f in declared if f not in effective]
                if missing:
                    raise GateError(
                        f"{package['name']}'s index.html sets data-cargo-all-features, but {where}.features "
                        f"misses: {', '.join(missing)}"
                    )
            raw_features = attrs.get("data-cargo-features") or ""
            trunk_features = [f for f in re.split(r"[,\s]+", raw_features.strip()) if f]
            missing = [f for f in trunk_features if f not in effective]
            if missing:
                raise GateError(
                    f"{package['name']}'s index.html enables release feature(s) not covered by {where}.features: "
                    f"{', '.join(missing)}"
                )
            if no_default and "data-cargo-no-default-features" not in attrs:
                raise GateError(
                    f"{where} sets no-default-features = true, but {package['name']}'s index.html builds default "
                    "features"
                )


def app_config(package, deny_targets):
    """Parse and validate `[package.metadata.buildmed]` for a shipping workspace member."""
    where = f"{package['name']}'s [package.metadata.buildmed]"
    own = (package.get("metadata") or {}).get("buildmed")
    if own is None:
        own = {}
    if not isinstance(own, dict):
        raise GateError(f"{where} must be a table")
    unknown = sorted(set(own) - METADATA_KEYS)
    if unknown:
        raise GateError(f"{where} has unknown key(s): {', '.join(unknown)}")

    product = None
    if "product" in own:
        if package["name"] == LAUNCHER_EXE:
            raise GateError(f"{where}: the launcher's executable always uses {NOTICES.relative_to(ROOT).as_posix()}")
        product = own["product"]
        if not isinstance(product, str) or not product.strip():
            raise GateError(f"{where}.product must be a non-empty string")

    if "targets" in own:
        raw_targets = own["targets"]
        if (not isinstance(raw_targets, list) or not raw_targets
                or any(not isinstance(t, str) or not t.strip() for t in raw_targets)):
            raise GateError(f"{where}.targets must be a non-empty list of target triples")
        if len(set(raw_targets)) != len(raw_targets):
            raise GateError(f"{where}.targets lists a target more than once")
        bad_targets = [t for t in raw_targets if t not in deny_targets]
        if bad_targets:
            raise GateError(f"{where}.targets names target(s) not in deny.toml [graph] targets: "
                            f"{', '.join(bad_targets)}")
        targets = tuple(raw_targets)
    else:
        targets = tuple(deny_targets)

    if "features" in own:
        raw_features = own["features"]
        if not isinstance(raw_features, list) or any(not isinstance(f, str) or not f.strip() for f in raw_features):
            raise GateError(f"{where}.features must be a list of feature names")
        if len(set(raw_features)) != len(raw_features):
            raise GateError(f"{where}.features lists a feature more than once")
        if "features" in package:
            declared = set(package["features"])
            bad_features = [f for f in raw_features if f not in declared]
            if bad_features:
                raise GateError(f"{where}.features names unknown feature(s): {', '.join(bad_features)}")
        features = tuple(raw_features)
    else:
        features = ()

    no_default = own.get("no-default-features", False)
    if not isinstance(no_default, bool):
        raise GateError(f"{where}.no-default-features must be a boolean")

    check_packaging_config(package, targets, features, no_default, where)
    return {"product": product, "targets": targets, "features": features, "no_default_features": no_default}


def notice_files(workspace, deny_targets=None):
    """Map each notices file to (product, the shipping members it covers, whether licenses/extra/ belongs in it).
    `workspace` is the workspace members' `cargo metadata` packages. A member that names a product gets
    THIRD-PARTY-NOTICES.txt in its own folder."""
    if deny_targets is None:
        deny_targets = load_deny()[1]
    files = {NOTICES: (LAUNCHER, [], True)}
    for package in sorted(workspace, key=lambda p: p["name"]):
        if not ships(package):
            continue
        cfg = app_config(package, deny_targets)
        product = cfg["product"]
        if product is None:
            files[NOTICES][1].append(package["name"])
            continue
        where = f"{package['name']}'s [package.metadata.buildmed]"
        path = Path(package["manifest_path"]).resolve().parent / PRODUCT_NOTICES
        if path in files:
            raise GateError(f"{where}: another member in the same folder already names a product")
        files[path] = (product, [package["name"]], False)
    if LAUNCHER_EXE not in files[NOTICES][1]:
        raise GateError(f"{LAUNCHER_EXE} isn't a shipping member, so the launcher's notices would miss it")
    return files


def tracked_files():
    """The repo's git-tracked files, as `/`-separated paths relative to the repo root."""
    return [p for p in run(["git", "ls-files", "-z", "--", SHIPPING_DIR]).split("\0") if p]


def stray_notices(files, tracked):
    """Committed product notices files under apps/ that no member produces any more, so a build could ship a stale
    one. Only tracked files count: a staged build folder's notices are untracked and none of this check's business."""
    produced = {path.relative_to(ROOT).as_posix() for path in files}
    return sorted(p for p in tracked
                  if p.startswith(f"{SHIPPING_DIR}/") and p.rsplit("/", 1)[-1] == PRODUCT_NOTICES and p not in produced)


def shipping_crates(targets, only=None):
    """Map (name, version) to the declared licence for every third-party crate that ships, in every shipping member
    or only in the members named by `only`. Only workspace members are first-party: a vendored or patched crate on
    a path inside the repo is checked like any other."""
    workspace = workspace_metadata()
    shipping = [p for p in sorted(workspace, key=lambda p: p["name"]) if ships(p)]
    if not shipping:
        raise GateError(f"the workspace has no member under {SHIPPING_DIR}/, so nothing would be checked")
    workspace_ids = {(p["name"], p["version"]) for p in workspace}
    if only is not None:
        shipping = [p for p in shipping if p["name"] in only]
    members = [p["name"] for p in shipping]
    crates = {}
    for package in shipping:
        cfg = app_config(package, targets)
        tree = member_tree(package["name"], cfg["targets"], cfg["features"], cfg["no_default_features"])
        crates.update((crate, licence) for crate, licence in tree if crate not in workspace_ids)
    return members, crates


def shipping_extra_features(targets):
    """Qualified `member/feature` names for every release feature declared by shipping members, for cargo-about."""
    extra = []
    for package in sorted(workspace_metadata(), key=lambda p: p["name"]):
        if not ships(package):
            continue
        cfg = app_config(package, targets)
        for feature in cfg["features"]:
            extra.append(f"{package['name']}/{feature}")
    return tuple(extra)


@functools.cache
def member_tree(member, targets, features=(), no_default_features=False):
    """((name, version), licence) for every package in `member`'s normal dependency graph, itself included. Cached:
    the gate and every notices file share one `cargo tree` run per member."""
    args = ["cargo", "tree", "-p", member, "-e", "normal,no-proc-macro", "--prefix", "none", "--color", "never",
            "--format", "{p}\t{l}", *locked()]
    if no_default_features:
        args.append("--no-default-features")
    if features:
        args += ["--features", ",".join(features)]
    for target in targets:
        args += ["--target", target]
    return tuple(parse_tree(run(args)))


def parse_tree(output):
    """((name, version), licence) for each line of `cargo tree --prefix none --format "{p}\t{l}"`, in order."""
    for line in output.splitlines():
        if not line.strip():
            continue
        line = line.removesuffix(" (*)")
        package, _, licence = line.partition("\t")
        fields = package.split(" ", 2)
        yield (fields[0], fields[1].lstrip("v")), licence.strip().removesuffix(" (*)")


def has_workspace():
    return (ROOT / "Cargo.toml").exists()


def load_pending():
    if not PENDING.exists():
        return {}
    with open(PENDING, "rb") as handle:
        return {(p["crate"], p["licence"]): p["issue"] for p in tomllib.load(handle).get("pending", [])}


def load_shipping_exceptions():
    if not SHIPPING_EXCEPTIONS.exists():
        return {}
    with open(SHIPPING_EXCEPTIONS, "rb") as handle:
        return {e["crate"]: e["licence"] for e in tomllib.load(handle).get("exception", [])}


def check(release):
    if not has_workspace():
        print("licences: no Cargo.toml yet, so no crate ships; nothing to check.")
        return 0
    allowed, targets, clarified = load_deny()
    _, std_toolchain, std_targets = load_rust_std()
    local = (rustc_version(), ", ".join(targets))
    members, crates = shipping_crates(targets)
    pending = load_pending()
    named = load_shipping_exceptions()
    problems = []
    waiting = []
    for (name, version), licence in sorted(crates.items()):
        expression = clarified.get(name, licence)
        if not expression:
            problems.append(f"{name} {version}: no licence field; add a [[licenses.clarify]] entry to deny.toml")
            continue
        if licence_allowed(expression, allowed):
            continue
        if name in named and licence_allowed(expression, allowed | {named[name]}):
            continue
        issue = pending.get((name, expression))
        if issue is not None and not release:
            waiting.append(f"{name} {version}: {expression} (owner decision pending, #{issue})")
        else:
            problems.append(f"{name} {version}: {expression}")
    print(f"licences: {len(crates)} third-party crates ship in {', '.join(members)}.")
    if waiting:
        print("licences: WARNING: these ship with a licence awaiting the owner's decision; a release refuses them:")
        for line in waiting:
            print(f"  {line}")
    std_stale = (std_toolchain, std_targets) != local
    if std_stale:
        print(f"licences: {'' if release else 'WARNING: '}licenses/rust-std.txt is for {std_toolchain} and "
              f"{std_targets}, but this build uses {local[0]} and {local[1]}. "
              f"Run: python3 -I scripts/licences.py rust-std{'' if release else ' (a release refuses this)'}")
    if problems:
        print("licences: these crates ship with a licence outside AGENTS.md's list (deny.toml [licenses] allow):")
        for problem in problems:
            print(f"  {problem}")
        print("See who pulls each in with: cargo tree -e normal,no-proc-macro --target all -i <crate>")
        print("Adding a licence to the list is the owner's call (docs/dependencies.md).")
        return 1
    if release and std_stale:
        return 1
    if release and rust_std(True):
        return 1
    if release:
        _, unresolved = build_sections()
        if unresolved:
            print("licences: these crates publish no licence file and have no override, so their notice names nobody:")
            for name, version in unresolved:
                print(f"  {name} {version}")
            print("Add each upstream licence to licenses/overrides.toml (docs/dependencies.md) before a release.")
            return 1
    if waiting:
        print("licences: every other crate that ships is on the allow list.")
    else:
        print("licences: every crate that ships is on the allow list.")
    return 0


def about_json(targets, extra_features=()):
    if shutil.which("cargo-about") is None:
        raise GateError("cargo-about is not installed: cargo install --locked cargo-about --features cli")
    args = ["cargo", "about", "generate", "--format", "json", "--workspace", "--fail",
            "-c", str(ABOUT_CONFIG), *locked()]
    if extra_features:
        args += ["--features", " ".join(extra_features)]
    for target in targets:
        args += ["--target", target]
    return json.loads(run(args))


PLACEHOLDER = re.compile(r"<year>|<copyright holders?>|<owner>|<organization>|\[yyyy\]|\[year\]|"
                         r"\[name of copyright owner\]|\[fullname\]", re.IGNORECASE)
LICENCE_FILE = re.compile(r"^(licen[cs]e|copying|notice|copyright)", re.IGNORECASE)


def is_placeholder(licence_id, text):
    """A licence text whose copyright line is still the SPDX template's, so it names nobody."""
    if licence_id.startswith("Apache-2.0"):
        return False
    return bool(PLACEHOLDER.search(text))


@functools.cache
def package_info():
    metadata = json.loads(run(["cargo", "metadata", "--format-version", "1", "--color", "never", *locked()]))
    ids = set(metadata["workspace_members"])
    return {(p["name"], p["version"]): p for p in metadata["packages"] if p["id"] not in ids}


def load_overrides():
    if not OVERRIDES.exists():
        return {}
    with open(OVERRIDES, "rb") as handle:
        entries = tomllib.load(handle).get("override", [])
    return {(e["crate"], e["version"]): e for e in entries}


def label(path, folder):
    try:
        return path.resolve().relative_to(folder.resolve()).as_posix()
    except ValueError:
        return path.name


def own_notice(name, version, licence_name, licence_id, template, package, override):
    """The notice for a crate whose cargo-about text is only a template. Returns (key, section, resolved): an
    override or the crate's own licence files resolve it; otherwise the template is labelled with its authors."""
    if override is not None:
        override_file = OVERRIDES.parent / override["file"]
        if not override_file.is_file():
            raise GateError(f"licenses/overrides.toml names {override['file']} for {name} {version}, but it doesn't exist")
        text = normalise(override_file.read_text(encoding="utf-8"))
        if override.get("terms"):
            terms = OVERRIDES.parent / override["terms"]
            text += "\n\n" + normalise(terms.read_text(encoding="utf-8"))
        if override.get("authors"):
            authors = ", ".join(package.get("authors") or []) or "none listed"
            text = f"Upstream names no copyright holder. Cargo.toml authors: {authors}\n\n{text}"
        title = f"{name} {version} (upstream licence source: {override['source']})"
        return (name, version, ""), (title, [f"{name} {version}"], text), True
    folder = Path(package["manifest_path"]).parent
    files = {p for p in folder.iterdir() if p.is_file() and LICENCE_FILE.match(p.name)}
    if package.get("license_file"):
        declared = folder / package["license_file"]
        if declared.is_file():
            files.add(declared)
    if files:
        texts = [f"[{label(p, folder)}]\n{normalise(p.read_text(encoding='utf-8', errors='replace'))}"
                 for p in sorted(files)]
        title = f"{name} {version} (licence files shipped with the crate)"
        return (name, version, ""), (title, [f"{name} {version}"], "\n\n".join(texts)), True
    authors = ", ".join(package.get("authors") or []) or "not listed"
    source = package.get("repository") or package.get("homepage") or f"https://crates.io/crates/{name}"
    header = (f"This crate publishes no licence file. Copyright: the authors of {name} (Cargo.toml authors: "
              f"{authors}). Source: {source}")
    title = f"{licence_name} ({licence_id}): {name} {version}"
    return (name, version, licence_id), (title, [f"{name} {version}"], f"{header}\n\n{template}"), False


def named_notice(name, version, licence_name, licence_id, text, package):
    """A crate the owner approved by name: its licence, and where to get its unmodified source."""
    source = package.get("repository") or package.get("homepage") or f"https://crates.io/crates/{name}"
    header = (f"Used unmodified under {licence_id}, approved by name (licenses/shipping-exceptions.toml). "
              f"Source code: {source} and https://crates.io/crates/{name}/{version}")
    return (f"{licence_name} ({licence_id}): {name} {version}", [f"{name} {version}"], f"{header}\n\n{text}")


def render(product, crate_sections, extras, rust_std):
    """A notices file for `product`: its crate sections, then the Rust standard library's notices (`rust_std`, the
    text of licenses/rust-std.txt), then licenses/extra/*.txt if `extras`."""
    extra_files = sorted(EXTRA.glob("*.txt")) if extras else []
    lines = [f"{product}: third-party notices", ""]
    if crate_sections:
        lines.append(f"{product} includes the third-party software listed below, and the Rust standard library.")
    else:
        lines.append(f"{product} uses no third-party crates; it includes the Rust standard library, listed below.")
    lines += [
        "Each component is used under the licence shown with it. This file is generated by scripts/licences.py;",
        "don't edit it by hand.",
        "",
    ]
    for title, users, text in crate_sections:
        lines += [SECTION, title, "Used by:"]
        lines += [f"  {user}" for user in users]
        lines += [RULE, text, ""]
    lines += [SECTION, rust_std, ""]
    for path in extra_files:
        lines += [SECTION, normalise(path.read_text(encoding="utf-8")), ""]
    return "\n".join(lines).rstrip("\n") + "\n"


def normalise(text):
    return "\n".join(line.rstrip() for line in text.replace("\r\n", "\n").strip("\n").split("\n"))


def build_sections(only=None, about=None):
    """The crate sections of the notices for every shipping member, or only for the members named by `only`, and
    the crates whose notice names nobody."""
    _, targets, _ = load_deny()
    _, crates = shipping_crates(targets, only)
    if about is None:
        about = about_json(targets, shipping_extra_features(targets))
    packages = package_info()
    named = load_shipping_exceptions()
    overrides = load_overrides()
    covered = set()
    grouped = {}
    own = {}
    unresolved = set()
    for licence in about["licenses"]:
        users = sorted({(u["crate"]["name"], u["crate"]["version"]) for u in licence["used_by"]} & crates.keys())
        if not users:
            continue
        covered.update(users)
        text = normalise(licence["text"])
        for name, version in users:
            if (name, version) not in packages:
                raise GateError(f"no package metadata for {name} {version}")
            if name in named and named[name] == licence["id"]:
                own.setdefault((name, version, licence["id"]),
                               named_notice(name, version, licence["name"], licence["id"], text,
                                            packages[(name, version)]))
        users = [u for u in users if not (u[0] in named and named[u[0]] == licence["id"])]
        if not users:
            continue
        if is_placeholder(licence["id"], text):
            for name, version in users:
                key, section, resolved = own_notice(name, version, licence["name"], licence["id"], text,
                                                    packages[(name, version)], overrides.get((name, version)))
                own.setdefault(key, section)
                if not resolved:
                    unresolved.add((name, version))
            continue
        grouped.setdefault((licence["id"], text), (licence["name"], set()))[1].update(users)
    missing = sorted(set(crates) - covered)
    if missing:
        raise GateError("cargo-about found no licence text for: " + ", ".join(f"{n} {v}" for n, v in missing))
    sections = [(f"{name} ({licence_id})", [f"{n} {v}" for n, v in sorted(users)], text)
                for (licence_id, text), (name, users) in sorted(grouped.items(),
                                                                key=lambda item: (item[0][0], sorted(item[1][1])))]
    sections += [own[key] for key in sorted(own)]
    return sections, sorted(unresolved)


def notices(check_only):
    rust_std_text = load_rust_std()[0]
    if has_workspace():
        targets = load_deny()[1]
        files = notice_files(workspace_metadata(), targets)
        about = about_json(targets, shipping_extra_features(targets))
    else:
        files = {NOTICES: (LAUNCHER, None, True)}
    stale = 0
    if has_workspace():
        # Reported, never deleted: the fix (git rm, or naming the product) is the developer's call.
        for shown in stray_notices(files, tracked_files()):
            print(f"licences: {shown} is committed but belongs to no product. git rm it, or name its product in "
                  "Cargo.toml.")
            stale = 1
    for path, (product, members, extras) in files.items():
        sections = build_sections(members, about)[0] if members is not None else []
        output = render(product, sections, extras, rust_std_text)
        shown = path.relative_to(ROOT).as_posix()
        if check_only:
            current = path.read_text(encoding="utf-8").replace("\r\n", "\n") if path.exists() else ""
            if current != output:
                print(f"licences: {shown} is out of date. Run: python3 -I scripts/licences.py notices")
                stale = 1
            else:
                print(f"licences: {shown} is up to date.")
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(output, encoding="utf-8", newline="\n")
        print(f"licences: wrote {shown} ({len(sections)} crate licence texts).")
    return stale


# The Rust standard library ------------------------------------------------------------------------------------------

# The features the Rust project builds the shipped standard library with (bootstrap's default std features, plus
# compiler-builtins-c, which dist builds enable and which compiles LLVM's compiler-rt). With these the graph is a
# superset of what any one target links, which is the safe side for notices.
STD_FEATURES = "backtrace,panic-unwind,compiler-builtins-c"
STD_TOOLCHAIN = re.compile(r"^Toolchain: (.+)$", re.MULTILINE)
STD_TARGETS = re.compile(r"^Targets: (.+)$", re.MULTILINE)
STD_DIGEST = re.compile(r"^Digest: sha256:([0-9a-f]{64})\n", re.MULTILINE)
STD_CRATE = re.compile(r"^Crate: (\S+) (\S+)$", re.MULTILINE)
SECTION = "=" * 100
RULE = "-" * 100


def rustc_version():
    return run(["rustc", "-V"]).strip()


def std_graph(library, targets):
    """(first-party std crates, third-party crates) the standard library is built from on any of `targets`, read from
    the rust-src component's workspace. Each is a sorted list of ((name, version), licence)."""
    in_tree, third_party = {}, {}
    for target in targets:
        output = run(["cargo", "tree", "-p", "std", "-e", "normal", "--prefix", "none", "--color", "never",
                      "--format", "{p}\t{l}", "--features", STD_FEATURES, "--target", target, "--locked"],
                     cwd=library, env={"RUSTC_BOOTSTRAP": "1"})
        for line in output.splitlines():
            if not line.strip():
                continue
            package = line.partition("\t")[0]
            (crate, licence), = parse_tree(line)
            (in_tree if " (" in package else third_party)[crate] = licence
    return sorted(in_tree.items()), sorted(third_party.items())


def parse_copyright_html(text):
    """The in-tree entries of the toolchain's COPYRIGHT-library.html: (path, licence, copyrights) for each file or
    folder it names, with a nested exception's path joined to its parent's."""
    head, sep, _ = text.partition('id="out-of-tree-dependencies"')
    if not sep or 'id="in-tree-files"' not in head:
        raise GateError("COPYRIGHT-library.html doesn't have the in-tree and out-of-tree sections this script reads")
    head = head.split('id="in-tree-files"', 1)[1]
    entries = []
    stack = []
    tokens = re.finditer(r"<div\b|</div>|<b>File/Directory:</b>\s*<code>(.*?)</code>|<b>License:</b>\s*(.*?)</p>|"
                         r"<b>Copyright:</b>\s*(.*?)</p>", head, re.DOTALL)
    for token in tokens:
        whole = token.group(0)
        if whole.startswith("<div"):
            stack.append(None)
        elif whole == "</div>":
            if stack:
                stack.pop()
        elif token.group(1) is not None:
            part = html.unescape(token.group(1)).strip()
            parent = next((e[0] for e in reversed(stack[:-1]) if e is not None), ".")
            path = "/".join(p for p in [parent, part] if p != ".") or "."
            entry = [path, "", []]
            entries.append(entry)
            if stack:
                stack[-1] = entry
        elif stack and stack[-1] is not None:
            if token.group(2) is not None:
                stack[-1][1] = html.unescape(token.group(2)).strip()
            else:
                stack[-1][2].append(html.unescape(token.group(3)).strip())
    if not entries or any(not licence for _, licence, _ in entries):
        raise GateError("COPYRIGHT-library.html lists no in-tree files, or one without a licence")
    return [(path, licence, tuple(copyrights)) for path, licence, copyrights in entries]


def vendored_crate(library, name, version, licence):
    """The notices of a third-party crate std is built from, from its exact source in rust-src's library/vendor/."""
    folder = library / "vendor" / f"{name}-{version}"
    if not (folder / "Cargo.toml").is_file():
        raise GateError(f"rust-src has no library/vendor/{name}-{version}, which std uses")
    with open(folder / "Cargo.toml", "rb") as handle:
        package = tomllib.load(handle).get("package", {})
    files = sorted(p for p in folder.iterdir() if p.is_file() and LICENCE_FILE.match(p.name))
    if not files:
        raise GateError(f"library/vendor/{name}-{version} has no licence file")
    return {"url": package.get("repository") or f"https://crates.io/crates/{name}/{version}",
            "authors": ", ".join(package.get("authors") or []), "licence": licence,
            "notices": [(p.name, normalise(p.read_text(encoding="utf-8", errors="replace"))) for p in files]}


def rust_std_digest(text):
    """The SHA-256 of licenses/rust-std.txt with its Digest line's value left out."""
    blank = re.sub(r"^Digest: sha256:[0-9a-f]*\n", "Digest: sha256:\n", text, count=1, flags=re.MULTILINE)
    return hashlib.sha256(blank.encode("utf-8")).hexdigest()


def render_rust_std(toolchain, targets, commit, in_tree_crates, entries, licence_texts, builtins, crates):
    """licenses/rust-std.txt: the Rust standard library's notices, as notices sections. `builtins` is
    (name, version, [(file, text)]) for compiler_builtins and the libm sources it compiles in."""
    source = f"https://github.com/rust-lang/rust/tree/{commit}/library"
    lines = [
        "The Rust standard library",
        f"Toolchain: {toolchain}",
        f"Targets: {', '.join(targets)}",
        "Digest: sha256:",
        "Used by:",
        "  every Rust executable in this product",
        RULE,
        "This file is generated by `python3 -I scripts/licences.py rust-std` from the Rust toolchain's",
        "COPYRIGHT-library.html and the standard library's sources (the rust-src component). Don't edit it by hand.",
        "",
        f"Source code: {source}",
        "",
        "Except as noted below, the Rust standard library is licensed under the Apache License, Version 2.0 or the",
        "MIT licence, at your option. Copyright: The Rust Project Developers (see https://thanks.rust-lang.org).",
        "",
        "Crates of the Rust source tree it is built from:",
    ]
    unlicensed = "no licence field: the tree's licence, below"
    lines += [f"  {name} {version} ({licence or unlicensed})" for (name, version), licence in in_tree_crates]
    lines += ["", "Files and folders of the Rust source tree, with their licences and copyright notices:"]
    for path, licence, copyrights in entries:
        lines.append(f"  {path}: {licence}")
        lines += [f"    Copyright: {c}" for c in copyrights]
    if licence_texts:
        lines += ["", "The licence texts below name no copyright holder of their own: the holders are the ones listed "
                  "for each file", "and folder above."]
    for licence_id, text in licence_texts:
        lines += ["", f"[{licence_id}]", text]
    name, version, files = builtins
    lines += ["", SECTION, f"{name} {version} (in the Rust source tree), with LLVM's compiler-rt and the libm crate's "
              "math code", f"Crate: {name} {version}", "Used by:", "  the Rust standard library", RULE,
              f"Source code: {source}/compiler-builtins"]
    for file, text in files:
        lines += ["", f"[{file}]", text]
    for (crate, crate_version), info in sorted(crates.items()):
        lines += ["", SECTION, f"{info['licence']}: {crate} {crate_version}", f"Crate: {crate} {crate_version}",
                  "Used by:", "  the Rust standard library", RULE,
                  f"Source code: {info['url']}"]
        if info["authors"]:
            lines.append(f"Authors: {info['authors']}")
        for file, notice in info["notices"]:
            lines += ["", f"[{file}]", notice]
    text = "\n".join(lines).rstrip("\n") + "\n"
    return text.replace("Digest: sha256:\n", f"Digest: sha256:{rust_std_digest(text)}\n", 1)


def generate_rust_std():
    """licenses/rust-std.txt as the local toolchain gives it, and how many third-party crates std is built from."""
    _, targets, _ = load_deny()
    sysroot = Path(run(["rustc", "--print", "sysroot"]).strip())
    library = sysroot / "lib" / "rustlib" / "src" / "rust" / "library"
    docs = sysroot / "share" / "doc" / "rust"
    if not (library / "Cargo.lock").is_file():
        raise GateError("the toolchain has no rust-src component: rustup component add rust-src")
    if not (docs / "COPYRIGHT-library.html").is_file():
        raise GateError("the toolchain has no rust-docs component: rustup component add rust-docs")
    verbose = run(["rustc", "-vV"])
    commit = re.search(r"^commit-hash: (\S+)$", verbose, re.MULTILINE)
    if not commit or commit.group(1) == "unknown":
        raise GateError("rustc -vV names no commit, so the source can't be linked")
    entries = parse_copyright_html((docs / "COPYRIGHT-library.html").read_text(encoding="utf-8"))
    in_tree, third_party = std_graph(library, targets)
    shipped = {crate: vendored_crate(library, *crate, licence) for crate, licence in third_party}
    builtins = [crate for crate, _ in in_tree if crate[0] == "compiler_builtins"]
    if len(builtins) != 1:
        raise GateError("the standard library's graph has no single compiler_builtins crate")
    # compiler_builtins compiles libm's math code in by path (src/math/mod.rs), so libm never shows in the graph; its
    # LICENSE.txt holds the copyrights compiler-builtins' own licence refers to.
    builtins_files = []
    for relative in ["compiler-builtins/LICENSE.txt", "compiler-builtins/libm/LICENSE.txt"]:
        path = library / relative
        if not path.is_file():
            raise GateError(f"{path} doesn't exist")
        builtins_files.append((f"library/{relative}", normalise(path.read_text(encoding="utf-8"))))
    ids = sorted({part for _, licence, _ in entries for part in re.findall(r"[A-Za-z0-9.+-]+", licence)
                  if part not in ("AND", "OR", "WITH")})
    texts = []
    for licence_id in ids:
        path = docs / "licenses" / f"{licence_id}.txt"
        if not path.is_file():
            raise GateError(f"the toolchain's licenses folder has no {licence_id}.txt")
        texts.append((licence_id, normalise(path.read_text(encoding="utf-8"))))
    output = render_rust_std(rustc_version(), targets, commit.group(1), in_tree, entries, texts,
                             (*builtins[0], builtins_files), shipped)
    return output, len(shipped)


def rust_std(check_only):
    """Regenerate licenses/rust-std.txt from the local toolchain, or with `check_only` compare it with the committed
    file: a difference fails when the file names this toolchain and deny.toml's targets, and only warns otherwise,
    since another toolchain gives other notices."""
    if not check_only:
        output, count = generate_rust_std()
        RUST_STD.write_text(output, encoding="utf-8", newline="\n")
        print(f"licences: wrote {label(RUST_STD, ROOT)} ({count} crates built into std).")
        return 0
    _, toolchain, targets = load_rust_std()
    current = (rustc_version(), ", ".join(load_deny()[1]))
    if (toolchain, targets) != current:
        print(f"licences: WARNING: {label(RUST_STD, ROOT)} is for {toolchain} and {targets}, not {current[0]} and "
              f"{current[1]}, so it can't be compared here. Run: python3 -I scripts/licences.py rust-std")
        return 0
    output, _ = generate_rust_std()
    if RUST_STD.read_text(encoding="utf-8").replace("\r\n", "\n") != output:
        print(f"licences: {label(RUST_STD, ROOT)} differs from what this toolchain generates. "
              "Run: python3 -I scripts/licences.py rust-std")
        return 1
    print(f"licences: {label(RUST_STD, ROOT)} matches what this toolchain generates.")
    return 0


def load_rust_std():
    """licenses/rust-std.txt, the toolchain and the targets it came from. Every notices file needs it, and its digest
    must match, so a hand edit or a damaged file fails."""
    shown = label(RUST_STD, ROOT)
    if not RUST_STD.is_file():
        raise GateError(f"{shown} is missing, so no notices file would cover the Rust standard library. "
                        "Run: python3 -I scripts/licences.py rust-std")
    raw = RUST_STD.read_text(encoding="utf-8").replace("\r\n", "\n")
    text = normalise(raw)
    toolchain, targets, digest = STD_TOOLCHAIN.search(text), STD_TARGETS.search(text), STD_DIGEST.search(raw)
    if not toolchain or not targets or not digest or not STD_CRATE.search(text):
        raise GateError(f"{shown} isn't what `licences.py rust-std` writes. "
                        "Run: python3 -I scripts/licences.py rust-std")
    if digest.group(1) != rust_std_digest(raw):
        raise GateError(f"{shown} was edited by hand or damaged: its digest doesn't match. "
                        "Run: python3 -I scripts/licences.py rust-std")
    return text, toolchain.group(1), targets.group(1)


def main(argv):
    try:
        if argv == ["check"]:
            return check(False)
        if argv == ["check", "--release"]:
            return check(True)
        if argv == ["notices"]:
            return notices(False)
        if argv == ["notices", "--check"]:
            return notices(True)
        if argv == ["rust-std"]:
            return rust_std(False)
        if argv == ["rust-std", "--check"]:
            return rust_std(True)
    except GateError as error:
        print(f"licences: {error}", file=sys.stderr)
        return 2
    print(__doc__.strip(), file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
