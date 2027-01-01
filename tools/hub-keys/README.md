# hub-keys

Makes, tests and replaces BuildMed Hub's signing keys (#17). It is a developer tool and never ships. What the owner does is in [`docs/keys.md`](../../docs/keys.md), and the reasons are in [ADR 0006](../../docs/adr/0006-key-custody.md). `hub-keys --help` lists every option.

| Part | What it does |
|---|---|
| `src/role.rs` | The four roles and the one channel each release key may sign |
| `src/secret.rs` | A private key and its password, in memory: making, opening and proving them |
| `src/store.rs` | 1Password (through `op`) and a second copy in a folder |
| `src/snapshot.rs` | The public folder (`keys/`): reading, checking, signing and writing it |
| `src/ops.rs` | The ceremony, replacing keys, renewing, the test, the second copy |
| `src/launch.rs`, `src/backup.rs` | Two keys for other services, made in the same sitting |
| `ceremony.ps1` | What the owner runs: checks the program's attestation, then starts the ceremony |

## The public folder

```text
embedded.json                     the trust values compiled into the hub (ADR 0005)
roots/<n>.json, .sig              every root version
roles.json, .sig                  which epoch is which role, signed by the current root key
key-auth/<channel>.json, .sig     each release key's current authorisation
product-root.pub, release-*.pub   the keys in use, as minisign .pub files
tauri-updater.pub                 the line for tauri.conf.json's plugins.updater.pubkey
```

It is checked whole each time it is read, and again after it is written: the engine walks the roots from version 1, no key or key ID serves twice, the role list is the current root key's and covers every epoch, and each authorisation covers its own channel alone. `roles.json` is only for this tool. Its signature has a purpose the engine never accepts.

Every root change signs a new role list and a new authorisation for each live key, so there is never a second step to forget.

## 1Password

- Items are created from JSON on standard input and read back with `--cache=false`. `op` prints concealed values in JSON even without `--reveal`, so everything it answers is treated as secret and never shown.
- The master keys' vault must be of type `PERSONAL`, and the job's must not. `op vault get` prints the type, but its documentation doesn't mention it; the values are those of [1Password's Connect API](https://www.1password.dev/connect/api-reference/get-vaults). Anything else stops the tool before it makes a key.

## Tests

`cargo test -p hub-keys` runs everything with throwaway keys. On Linux and macOS the real program also runs against `tests/fake-op.py`, a stand-in for `op` that logs its arguments: no key or password may appear in them, on the screen or in any file. The engine then accepts and refuses builds as a hub would, through a swap of every key, a leak, and a PC that ran the first root.

To rehearse by hand, put a link named `op` to `tests/fake-op.py` first on `PATH` and set `FAKE_OP_DIR` to an empty folder.
