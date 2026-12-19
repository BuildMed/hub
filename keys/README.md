# Public keys

This folder holds BuildMed Hub's **public** keys and the trust documents the key ceremony signs (#17). Only public files belong here; private keys never enter this repo.

The owner makes them with `hub-keys generate` (see [`docs/keys.md`](../docs/keys.md)), and the files from its `public-keys` folder are committed here in a pull request:

| File | What it is |
|---|---|
| `tauri-updater.pub` | The Tauri updater public key: the one line for `tauri.conf.json`'s `plugins.updater.pubkey` (#24) |
| `product-root.pub` | The product root public key (minisign `.pub`) |
| `product-release.pub` | The first product release public key, epoch 1 |
| `roots/1.json`, `roots/1.sig` | Root version 1, signed by the root key (ADR 0005) |
| `key-auth.json`, `key-auth.sig` | The release key's authorisation, signed by the root key |
| `embedded.json` | The trust values the hub embeds (ADR 0005, "Trust state files") |

The ceremony ran on 2026-12-19 (`docs/decisions.md`, "Who holds the keys"); these are its files, unchanged. Key IDs: root `A9C398DB31258AE3`, release (epoch 1) `1B0A4632210D60F5`, Tauri updater `B93A72B2D0E77992`. Root version 1 and the key authorisation expire on 2028-12-18.

Where they are used (#19):
- `embedded.json` is compiled into the hub (`apps/hub/src-tauri/src/config.rs`, `EMBEDDED`).
- `tauri-updater.pub` is `plugins.updater.pubkey` in `apps/hub/src-tauri/tauri.conf.json`, ready for the updater (#24).
- `roots/` and `key-auth.*` are `hub-publish`'s `--evidence` folder: pass `--evidence keys`.
- `crates/hub-engine/tests/real_keys.rs` checks that they all agree and verify. Every other test signs with throwaway keys made at run time.

The restore test checks the backups against these files: `hub-keys verify-restore --private <folder> --public keys`. The `untrusted comment` lines (`roots/1.sig` says "release key" for the root key) aren't signed and are never read.
