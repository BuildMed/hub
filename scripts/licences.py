#!/usr/bin/env python3
"""Licence gate and third-party notices for what ships to players.

  python3 -I scripts/licences.py check            fail if a crate that ships has a licence outside the allow list
  python3 -I scripts/licences.py notices          regenerate licenses/THIRD-PARTY-NOTICES.txt
  python3 -I scripts/licences.py notices --check  fail if the committed notices file is out of date

What ships: every crate in the normal (not build, dev or proc-macro) dependency graph of each workspace member under
apps/, for every target in deny.toml's [graph] targets, with default features. The allow list is deny.toml's
[licenses] allow, with no exceptions: deny.toml's exceptions cover build-only crates, and this check proves they
don't ship. Notices come from cargo-about's licence texts for exactly those crates, followed by licenses/extra/*.txt.
How to add a dependency: docs/dependencies.md.
"""

import json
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
    result = subprocess.run(args, cwd=ROOT, capture_output=True, text=True)
    if result.returncode != 0:
        raise GateError(f"{' '.join(args)} failed:\n{result.stderr.strip()}")
    return result.stdout


def locked():
    return ["--locked"] if (ROOT / "Cargo.lock").exists() else []


def shipping_members():
    metadata = json.loads(run(["cargo", "metadata", "--no-deps", "--format-version", "1", *locked()]))
    members = []
    for package in metadata["packages"]:
        relative = Path(package["manifest_path"]).resolve().relative_to(ROOT)
        if relative.parts[0] == SHIPPING_DIR:
            members.append(package["name"])
    return sorted(members), {p["name"] for p in metadata["packages"]}


def shipping_crates(targets):
    """Map (name, version) to the declared licence for every third-party crate that ships."""
    members, workspace = shipping_members()
    crates = {}
    for member in members:
        args = ["cargo", "tree", "-p", member, "-e", "normal,no-proc-macro", "--prefix", "none",
                "--format", "{p}\t{l}", *locked()]
        for target in targets:
            args += ["--target", target]
        for line in run(args).splitlines():
            if not line.strip():
                continue
            line = line.removesuffix(" (*)")
            package, _, licence = line.partition("\t")
            fields = package.split()
            name, version = fields[0], fields[1].lstrip("v")
            if name in workspace:
                continue
            crates[(name, version)] = licence.strip()
    return members, crates


def has_workspace():
    return (ROOT / "Cargo.toml").exists()


def check():
    if not has_workspace():
        print("licences: no Cargo.toml yet, so no crate ships; nothing to check.")
        return 0
    allowed, targets, clarified = load_deny()
    members, crates = shipping_crates(targets)
    problems = []
    for (name, version), licence in sorted(crates.items()):
        expression = clarified.get(name, licence)
        if not expression:
            problems.append(f"{name} {version}: no licence field; add a [[licenses.clarify]] entry to deny.toml")
            continue
        if not licence_allowed(expression, allowed):
            problems.append(f"{name} {version}: {expression}")
    print(f"licences: {len(crates)} third-party crates ship in {', '.join(members) or 'no apps/ member'}.")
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
        covered = set()
        grouped = {}
        for licence in about["licenses"]:
            users = sorted({(u["crate"]["name"], u["crate"]["version"]) for u in licence["used_by"]} & crates.keys())
            if not users:
                continue
            covered.update(users)
            text = normalise(licence["text"])
            key = (licence["id"], text)
            grouped.setdefault(key, (licence["name"], set()))[1].update(users)
        missing = sorted(set(crates) - covered)
        if missing:
            raise GateError("cargo-about found no licence text for: "
                            + ", ".join(f"{n} {v}" for n, v in missing))
        for (licence_id, text), (name, users) in sorted(grouped.items(), key=lambda item: (item[0][0], sorted(item[1][1]))):
            sections.append((f"{name} ({licence_id})", [f"{n} {v}" for n, v in sorted(users)], text))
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
            return check()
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
