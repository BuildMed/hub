#!/usr/bin/env python3
"""Stands in for 1Password's `op` in tests and rehearsals. It keeps items as
files in $FAKE_OP_DIR and logs every argument, so a test can check that no key
was ever passed as one. Never use it with a real key."""
import json, os, secrets, sys

home = os.environ["FAKE_OP_DIR"]
VAULTS = {"Private": ("vault-own", "PERSONAL"), "Publishing": ("vault-job", "USER_CREATED")}
args = sys.argv[1:]
with open(os.path.join(home, "log"), "a") as log:
    log.write(json.dumps(args) + "\n")


def option(name):
    return args[args.index(name) + 1]


def fail(why):
    print(f"[ERROR] {why}", file=sys.stderr)
    sys.exit(1)


if args[:2] == ["vault", "get"]:
    if args[2] not in VAULTS:
        fail(f'"{args[2]}" isn\'t a vault in this account')
    ident, kind = VAULTS[args[2]]
    print(json.dumps({"id": ident, "name": args[2], "type": kind}))
elif args[:3] == ["item", "create", "-"]:
    item = json.load(sys.stdin)
    item["id"] = secrets.token_hex(13)
    item["vault"] = {"id": option("--vault")}
    folder = os.path.join(home, option("--vault"))
    os.makedirs(folder, exist_ok=True)
    with open(os.path.join(folder, item["id"]), "w") as f:
        json.dump(item, f)
    print(json.dumps(item))
elif args[:2] == ["item", "get"]:
    folder = os.path.join(home, option("--vault"))
    found = []
    for name in os.listdir(folder) if os.path.isdir(folder) else []:
        with open(os.path.join(folder, name)) as f:
            item = json.load(f)
        if args[2] in (item["id"], item["title"]):
            found.append(item)
            # A store that changes what it is given.
            if os.environ.get("FAKE_OP_CHANGES") == "yes":
                item["fields"][0]["value"] += "x"
    if len(found) != 1:
        fail(f'"{args[2]}": {len(found)} items match')
    print(json.dumps(found[0]))
elif args[:2] == ["item", "delete"]:
    os.remove(os.path.join(home, option("--vault"), args[2]))
else:
    fail(f"the stand-in doesn't know {args[:2]}")
