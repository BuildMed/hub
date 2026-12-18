#!/usr/bin/env python3
"""Licence gate and third-party notices for what ships to players.

  python3 -I scripts/licences.py check            fail if a crate that ships has a licence outside the allow list
  python3 -I scripts/licences.py check --release  the same, and also refuse crates awaiting the owner's decision
  python3 -I scripts/licences.py notices          regenerate licenses/THIRD-PARTY-NOTICES.txt
  python3 -I scripts/licences.py notices --check  fail if the committed notices file is out of date

What ships: every crate in the normal (not build, dev or proc-macro) dependency graph of each workspace member under
apps/, for every target in deny.toml's [graph] targets, with default features. The allow list is deny.toml's
[licenses] allow, with no exceptions: deny.toml's exceptions cover build-only crates, and this check proves they
don't ship. Crates in licenses/shipping-exceptions.toml are approved by name by the owner and pass. Crates in
licenses/pending-owner.toml await the owner's decision: `check` warns about them, and
`check --release` refuses them. Notices come from cargo-about's licence texts for exactly those crates, followed by licenses/extra/*.txt.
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
SHIPPING_DIR = "apps"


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


def shipping_members():
    metadata = json.loads(run(["cargo", "metadata", "--no-deps", "--format-version", "1", "--color", "never",
                               *locked()]))
    members = []
    for package in metadata["packages"]:
        relative = Path(package["manifest_path"]).resolve().relative_to(ROOT)
        if relative.parts[0] == SHIPPING_DIR:
            members.append(package["name"])
    if not members:
        raise GateError(f"the workspace has no member under {SHIPPING_DIR}/, so nothing would be checked")
    return sorted(members)


def inside_repo(path_text):
    try:
        Path(path_text).resolve().relative_to(ROOT)
        return True
    except ValueError:
        return False


def shipping_crates(targets):
    """Map (name, version) to the declared licence for every third-party crate that ships."""
    members = shipping_members()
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
            source = fields[2].strip() if len(fields) > 2 else ""
            if source.startswith("(") and source.endswith(")") and inside_repo(source[1:-1]):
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
    info = {}
    for package in metadata["packages"]:
        if package["source"] is None and inside_repo(package["manifest_path"]):
            continue
        info[(package["name"], package["version"])] = package
    return info


def own_notice(name, version, licence_name, licence_id, template, package):
    """The notice for a crate whose cargo-about text is only a template: its own licence files, verbatim."""
    folder = Path(package["manifest_path"]).parent
    files = sorted(p for p in folder.iterdir() if p.is_file() and LICENCE_FILE.match(p.name))
    title = f"{licence_name} ({licence_id}): {name} {version}"
    if files:
        texts = [f"[{p.name}]\n{normalise(p.read_text(encoding='utf-8', errors='replace'))}" for p in files]
        return (title, [f"{name} {version}"], "\n\n".join(texts))
    authors = ", ".join(package.get("authors") or []) or "not listed"
    source = package.get("repository") or package.get("homepage") or f"https://crates.io/crates/{name}"
    header = (f"This crate publishes no licence file. Copyright: the authors of {name} (Cargo.toml authors: "
              f"{authors}). Source: {source}")
    return (title, [f"{name} {version}"], f"{header}\n\n{template}")


def named_notice(name, version, licence_name, licence_id, text, package):
    """A crate the owner approved by name: its licence, and where to get its unmodified source."""
    source = package.get("repository") or package.get("homepage") or f"https://crates.io/crates/{name}"
    header = (f"Used unmodified under {licence_id}, approved by name (licenses/shipping-exceptions.toml). "
              f"Source code: {source} and https://crates.io/crates/{name}/{version}")
    return (f"{licence_name} ({licence_id}): {name} {version}", [f"{name} {version}"], f"{header}\n\n{text}")


def render(crate_sections):
    lines = [
        "BuildMed Hub: third-party notices",
        "",
        "BuildMed Hub includes the third-party software listed below. Each component is used under the licence",
        "shown with it. This file is generated by scripts/licences.py; don't edit it by hand.",
        "",
    ]
    for title, users, text in crate_sections:
        lines += ["=" * 100, title, "Used by:"]
        lines += [f"  {user}" for user in users]
        lines += ["-" * 100, text, ""]
    for path in sorted(EXTRA.glob("*.txt")):
        lines += ["=" * 100, normalise(path.read_text(encoding="utf-8")), ""]
    return "\n".join(lines).rstrip("\n") + "\n"


def normalise(text):
    return "\n".join(line.rstrip() for line in text.replace("\r\n", "\n").strip("\n").split("\n"))


def notices(check_only):
    sections = []
    if has_workspace():
        _, targets, _ = load_deny()
        _, crates = shipping_crates(targets)
        about = about_json(targets)
        packages = package_info()
        named = load_shipping_exceptions()
        covered = set()
        grouped = {}
        own = {}
        for licence in about["licenses"]:
            users = sorted({(u["crate"]["name"], u["crate"]["version"]) for u in licence["used_by"]} & crates.keys())
            if not users:
                continue
            covered.update(users)
            text = normalise(licence["text"])
            for name, version in users:
                if name in named and named[name] == licence["id"]:
                    own.setdefault((name, version), named_notice(name, version, licence["name"], licence["id"], text,
                                                                 packages[(name, version)]))
            users = [u for u in users if not (u[0] in named and named[u[0]] == licence["id"])]
            if not users:
                continue
            if is_placeholder(licence["id"], text):
                for name, version in users:
                    if (name, version) not in packages:
                        raise GateError(f"no package metadata for {name} {version}")
                    own.setdefault((name, version), own_notice(name, version, licence["name"], licence["id"], text,
                                                               packages[(name, version)]))
                continue
            key = (licence["id"], text)
            grouped.setdefault(key, (licence["name"], set()))[1].update(users)
        missing = sorted(set(crates) - covered)
        if missing:
            raise GateError("cargo-about found no licence text for: "
                            + ", ".join(f"{n} {v}" for n, v in missing))
        for (licence_id, text), (name, users) in sorted(grouped.items(), key=lambda item: (item[0][0], sorted(item[1][1]))):
            sections.append((f"{name} ({licence_id})", [f"{n} {v}" for n, v in sorted(users)], text))
        sections += [own[key] for key in sorted(own)]
    output = render(sections)
    if check_only:
        current = NOTICES.read_text(encoding="utf-8").replace("\r\n", "\n") if NOTICES.exists() else ""
        if current != output:
            print(f"licences: {NOTICES.relative_to(ROOT)} is out of date. Run: python3 -I scripts/licences.py notices")
            return 1
        print(f"licences: {NOTICES.relative_to(ROOT)} is up to date.")
        return 0
    NOTICES.parent.mkdir(parents=True, exist_ok=True)
    NOTICES.write_text(output, encoding="utf-8", newline="\n")
    print(f"licences: wrote {NOTICES.relative_to(ROOT)} ({len(sections)} crate licence texts).")
    return 0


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
