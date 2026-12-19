#!/usr/bin/env python3
"""Licence gate and third-party notices for what ships to players.

  python3 -I scripts/licences.py check            fail if a crate that ships has a licence outside the allow list
  python3 -I scripts/licences.py check --release  the same, and also refuse crates awaiting the owner's decision
                                                  and crates whose notice would name nobody
  python3 -I scripts/licences.py notices          regenerate the third-party notices files
  python3 -I scripts/licences.py notices --check  fail if a committed notices file is out of date

What ships: every crate in the normal (not build, dev or proc-macro) dependency graph of each workspace member under
apps/, for every target in deny.toml's [graph] targets, with default features. The allow list is deny.toml's
[licenses] allow, with no exceptions: deny.toml's exceptions cover build-only crates, and this check proves they
don't ship. Crates in licenses/shipping-exceptions.toml are approved by name by the owner and pass. Crates in
licenses/pending-owner.toml await the owner's decision: `check` warns about them, and
`check --release` refuses them. Notices come from cargo-about's licence texts for exactly those crates.
Each product that ships gets its own notices file. The launcher's is licenses/THIRD-PARTY-NOTICES.txt, which covers
every member under apps/ that isn't a product of its own, followed by licenses/extra/*.txt. A member that ships on
its own (the Hub Test App) names its product in Cargo.toml, and gets THIRD-PARTY-NOTICES.txt in its own folder:
  [package.metadata.buildmed]
  product = "Hub Test App"
How to add a dependency: docs/dependencies.md.
"""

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
SHIPPING_DIR = "apps"
LAUNCHER = "BuildMed Hub"
# The launcher's own executable: it always ships with the launcher's notices.
LAUNCHER_EXE = "buildmed-hub"
# A product's notices file, in its member's folder.
PRODUCT_NOTICES = "THIRD-PARTY-NOTICES.txt"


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


def run(args):
    result = subprocess.run(args, cwd=ROOT, capture_output=True, text=True, encoding="utf-8",
                            env={**os.environ, "CARGO_TERM_COLOR": "never"})
    if result.returncode != 0:
        raise GateError(f"{' '.join(args)} failed:\n{result.stderr.strip()}")
    return result.stdout


def locked():
    return ["--locked"] if (ROOT / "Cargo.lock").exists() else []


def workspace_metadata():
    metadata = json.loads(run(["cargo", "metadata", "--no-deps", "--format-version", "1", "--color", "never",
                               *locked()]))
    ids = set(metadata["workspace_members"])
    return [p for p in metadata["packages"] if p["id"] in ids]


def ships(package):
    return Path(package["manifest_path"]).resolve().relative_to(ROOT).parts[0] == SHIPPING_DIR


def shipping_members():
    workspace = workspace_metadata()
    members = sorted(p["name"] for p in workspace if ships(p))
    if not members:
        raise GateError(f"the workspace has no member under {SHIPPING_DIR}/, so nothing would be checked")
    return members, {(p["name"], p["version"]) for p in workspace}


def notice_files(workspace):
    """Map each notices file to (product, the shipping members it covers, whether licenses/extra/ belongs in it).
    `workspace` is the workspace members' `cargo metadata` packages. A member that names a product gets
    THIRD-PARTY-NOTICES.txt in its own folder."""
    files = {NOTICES: (LAUNCHER, [], True)}
    for package in sorted(workspace, key=lambda p: p["name"]):
        if not ships(package):
            continue
        own = ((package.get("metadata") or {}).get("buildmed") or {})
        if not own:
            files[NOTICES][1].append(package["name"])
            continue
        product = own.get("product")
        where = f"{package['name']}'s [package.metadata.buildmed]"
        if package["name"] == LAUNCHER_EXE:
            raise GateError(f"{where}: the launcher's executable always uses {NOTICES.relative_to(ROOT).as_posix()}")
        if set(own) != {"product"} or not isinstance(product, str) or not product.strip():
            raise GateError(f"{where} must hold exactly one key, product, naming the product")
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
    members, workspace = shipping_members()
    if only is not None:
        members = [m for m in members if m in only]
    crates = {}
    for member in members:
        args = ["cargo", "tree", "-p", member, "-e", "normal,no-proc-macro", "--prefix", "none", "--color", "never",
                "--format", "{p}\t{l}", *locked()]
        for target in targets:
            args += ["--target", target]
        for line in run(args).splitlines():
            if not line.strip():
                continue
            line = line.removesuffix(" (*)")
            package, _, licence = line.partition("\t")
            fields = package.split(" ", 2)
            name, version = fields[0], fields[1].lstrip("v")
            if (name, version) in workspace:
                continue
            crates[(name, version)] = licence.strip()
    return members, crates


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
    if problems:
        print("licences: these crates ship with a licence outside AGENTS.md's list (deny.toml [licenses] allow):")
        for problem in problems:
            print(f"  {problem}")
        print("See who pulls each in with: cargo tree -e normal,no-proc-macro --target all -i <crate>")
        print("Adding a licence to the list is the owner's call (docs/dependencies.md).")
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


def about_json(targets):
    if shutil.which("cargo-about") is None:
        raise GateError("cargo-about is not installed: cargo install --locked cargo-about --features cli")
    args = ["cargo", "about", "generate", "--format", "json", "--workspace", "--fail",
            "-c", str(ABOUT_CONFIG), *locked()]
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
        title = f"{name} {version} (licence text from upstream: {override['source']})"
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


def render(product, crate_sections, extras):
    """A notices file for `product`: its crate sections, then licenses/extra/*.txt if `extras`."""
    extra_files = sorted(EXTRA.glob("*.txt")) if extras else []
    lines = [f"{product}: third-party notices", ""]
    if crate_sections or extra_files:
        lines += [
            f"{product} includes the third-party software listed below. Each component is used under the licence",
            "shown with it. This file is generated by scripts/licences.py; don't edit it by hand.",
            "",
        ]
    else:
        lines += [
            f"{product} uses no third-party crates, so this file lists none.",
            "This file is generated by scripts/licences.py; don't edit it by hand.",
            "",
        ]
    for title, users, text in crate_sections:
        lines += ["=" * 100, title, "Used by:"]
        lines += [f"  {user}" for user in users]
        lines += ["-" * 100, text, ""]
    for path in extra_files:
        lines += ["=" * 100, normalise(path.read_text(encoding="utf-8")), ""]
    return "\n".join(lines).rstrip("\n") + "\n"


def normalise(text):
    return "\n".join(line.rstrip() for line in text.replace("\r\n", "\n").strip("\n").split("\n"))


def build_sections(only=None, about=None):
    """The crate sections of the notices for every shipping member, or only for the members named by `only`, and
    the crates whose notice names nobody."""
    _, targets, _ = load_deny()
    _, crates = shipping_crates(targets, only)
    if about is None:
        about = about_json(targets)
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
    if has_workspace():
        files = notice_files(workspace_metadata())
        about = about_json(load_deny()[1])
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
        output = render(product, sections, extras)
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
    except GateError as error:
        print(f"licences: {error}", file=sys.stderr)
        return 2
    print(__doc__.strip(), file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
