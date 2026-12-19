# hub-keys

The key ceremony (#17): makes BuildMed Hub's three Ed25519 signing keys offline and tests a restore. It is a developer tool and never ships. The owner's step-by-step procedure, with the storage, backup and recovery runbooks, is [`docs/keys.md`](../../docs/keys.md).

```sh
cargo run -p hub-keys --release --locked -- generate --out <new folder>
cargo run -p hub-keys --release --locked -- verify-restore --private <folder> --public keys
```

## `generate`

- Makes the **Tauri updater key**, the **product root key** and the **product release key**, all Ed25519 (chosen explicitly; minisign's default is SLH-DSA), protected by one password of at least 12 characters, asked for twice on the terminal.
- Each secret key is encrypted in memory (minisign: scrypt, XSalsa20) before it is written, so no plain secret key reaches the disk. `<new folder>/private-keys` is created for its owner only (Unix `0700`, files `0600`; on Windows `icacls` replaces the inherited ACL with the current user alone; a FAT or exFAT stick keeps no permissions, and the tool says so).
- The Tauri key is written as `tauri signer generate` writes it (tauri-cli 2.13, `helpers/updater_signature.rs`): the minisign secret key box, base64-encoded. Its public line is `plugins.updater.pubkey`.
- The root key signs **root version 1**, naming the release key as epoch 1 (`authorised`), and the release key's **key authorisation** (default products `hub-test-app` and `medsim`, channel `stable`, valid 730 days; `--product`, `--channel`, `--valid-days`). Both are checked with the engine's own parsers and verifier. `embedded.json` holds the trust values the hub embeds, in the shape `hub_publish::dev` writes.
- Refuses an existing folder (it never writes over keys) and a folder inside a Git working tree. A failed run deletes its half-made folder.
- Ends by running the restore test on the files it wrote.

## `verify-restore`

Asks for the password, then:
- decrypts all three keys from `--private` (the root and release keys through `hub_publish::key::SigningKey`, as `hub-publish` reads them; the Tauri key as tauri-cli reads it);
- checks each against the public keys in `--public`;
- signs a test message with each and verifies it (trusted comment `buildmed-hub/restore-test`, which the engine never accepts as a document);
- verifies root version 1 and the key authorisation with the root key, and checks `embedded.json` holds that root.

It warns when root version 1 has expired or has less than 90 days left.

## Crates

No crate new to the workspace: `minisign` (MIT), `ct-codecs` (MIT), `rpassword` (Apache-2.0), `zeroize` (Apache-2.0 OR MIT), `serde_json` (MIT OR Apache-2.0), `blake3` (CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception), the engine and `hub-publish`; `minisign-verify` (MIT) for tests only. The workspace now builds `scrypt` and `salsa20` optimised in the dev profile, so tests that open password-protected keys take about a second instead of half a minute.

## Tests

`cargo test -p hub-keys` runs a ceremony with throwaway keys and a run-time password in a temporary folder: the files are encrypted and owner-only, the restore test passes on a copy and fails on a wrong password, swapped keys or a changed root, the Tauri key signs and verifies as tauri-cli and tauri-plugin-updater do, and the engine accepts a release `hub-publish` signs with the new release key against the ceremony's `embedded.json`.
