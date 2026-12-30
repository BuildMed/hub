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


ACCOUNTS = [
    {"url": f"{n}.example.com", "email": f"{n}@example.com", "user_uuid": f"USER-{n}", "account_uuid": f"ACC-{n}"}
    for n in os.environ.get("FAKE_OP_ACCOUNTS", "one").split()
]


def option(name):
    return args[args.index(name) + 1]


def fail(why):
    print(f"[ERROR] {why}", file=sys.stderr)
    sys.exit(1)


if args[:2] == ["account", "list"]:
    print(json.dumps(ACCOUNTS))
    sys.exit(0)
if ACCOUNTS and option("--account") not in [a["user_uuid"] for a in ACCOUNTS]:
    fail("no such account")


def items(vault):
    folder = os.path.join(home, vault)
    for name in os.listdir(folder) if os.path.isdir(folder) else []:
        with open(os.path.join(folder, name)) as f:
            yield json.load(f)


# What a store that changes what it is given does to it.
CHANGES = {"text": lambda v: v + "x", "end": str.rstrip, "breaks": lambda v: v.replace("\n", "\r\n")}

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
elif args[:2] == ["item", "list"]:
    print(json.dumps([{"id": i["id"], "title": i["title"]} for i in items(option("--vault"))]))
elif args[:2] == ["item", "get"]:
    found = [i for i in items(option("--vault")) if args[2] in (i["id"], i["title"])]
    if len(found) != 1:
        fail(f'"{args[2]}": {len(found)} items match')
    for field in found[0]["fields"]:
        # By field name, so a test can choose which one comes back changed.
        change = os.environ.get("FAKE_OP_CHANGES", "").split(":")
        if change[0] == field["label"]:
            field["value"] = CHANGES[change[1]](field["value"])
    print(json.dumps(found[0]))
elif args[0] == "read":
    vault, title, label = args[1].removeprefix("op://").split("/")
    found = [i for i in items(VAULTS[vault][0]) if i["title"] == title]
    if len(found) != 1:
        fail(f'"{title}": {len(found)} items match')
    value = next(f["value"] for f in found[0]["fields"] if f["label"] == label)
    print(value + os.environ.get("FAKE_OP_READ_ADDS", ""))
elif args[:2] == ["item", "delete"]:
    os.remove(os.path.join(home, option("--vault"), args[2]))
else:
    fail(f"the stand-in doesn't know {args[:2]}")
