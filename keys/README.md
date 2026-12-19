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

Until the ceremony has run, this folder holds only this file. The restore test checks the backups against these files: `hub-keys verify-restore --private <folder> --public keys`.
