# Signing keys: generation, storage, restore and recovery

This is the owner's procedure for BuildMed Hub's three signing keys (ADR 0003, "Three key pairs"; issue #17). It holds no secrets. The owner runs every step on their own Windows PC, the signing PC. Agents never see the private keys or the password.

## The three keys

| Key | What it signs | Where its public half goes |
|---|---|---|
| **Tauri updater key** | The launcher's own updates (Tauri's updater) | `tauri.conf.json`, `plugins.updater.pubkey` (#24) |
| **Product root key** | Root metadata, which says which release keys are allowed | Embedded in the hub (`embedded.json`, #19 and #53) |
| **Product release key** | Product releases: the Hub Test App now, MedSim later | Named in root version 1 as epoch 1 |

All three are **Ed25519**, chosen explicitly: current minisign makes SLH-DSA keys by default, and neither the hub nor Tauri accepts those. One password protects all three. Each private key is encrypted with it (minisign's scrypt and XSalsa20) before anything is written to disk.

## What you need

- The signing PC, with this repo cloned and Rust installed through `rustup` (Rust 1.92 or newer, the workspace's `rust-version`).
- A USB stick. Label it "BuildMed signing keys".
- Your password manager.
- About ten minutes.

## 1. Generate the keys (once)

1. **While still online**, open PowerShell in the repo folder and build the tool, so the next steps need no network:

   ```powershell
   git pull
   cargo build -p hub-keys --release --locked
   ```

2. **Unplug the network** (or turn Wi-Fi off). The keys are made offline.
3. **Plug in the USB stick.** Note its drive letter, for example `E:`.
4. **Make the password.** In your password manager, create an entry called "BuildMed Hub signing keys" and have it generate a password of at least 20 characters. Save the entry now. The tool refuses passwords shorter than 12 characters.
5. **Run the ceremony**, writing straight to the USB stick (use your stick's letter):

   ```powershell
   cargo run -p hub-keys --release --locked -- generate --out E:\BuildMed-keys
   ```

6. Type (or paste) the password twice. Nothing shows on the screen while you type.
7. The tool makes the keys, then runs the restore test on the files it just wrote. It ends with `Done. The restore test passed on the new files.`, a table of key IDs, and what to do next. If it says the private folder "couldn't be locked to your user", that's normal on a USB stick: FAT and exFAT keep no file permissions. The keys are still protected by the password.

The tool refuses a folder that already exists, so it can never write over keys, and a folder inside a Git clone, so keys can't end up in the repo. If anything fails, it deletes the half-made folder; fix the problem and run it again.

### What it writes

```text
E:\BuildMed-keys\
  private-keys\           PRIVATE: the USB stick and the password manager only
    tauri-updater.key     the Tauri updater key, in Tauri's format (one line of base64)
    product-root.key      the product root key (minisign, encrypted)
    product-release.key   the product release key (minisign, encrypted)
    READ-ME.txt
  public-keys\            PUBLIC: goes into the repo
    tauri-updater.pub     the one line for tauri.conf.json's plugins.updater.pubkey
    product-root.pub      minisign public key files
    product-release.pub
    roots\1.json, 1.sig   root version 1, signed by the root key, naming the release key as epoch 1
    key-auth.json, .sig   the release key's authorisation, signed by the root key
    embedded.json         the trust values the hub embeds (ADR 0005)
    READ-ME.txt
```

Root version 1 and the key authorisation are valid for **two years** (the tool prints the date). The authorisation lets the release key publish `hub-test-app` and `medsim` on the `stable` channel. To change these, pass `--product`, `--channel` (each can be repeated) or `--valid-days`.

## 2. Store the keys

- **USB stick:** keeps `E:\BuildMed-keys` as written. Store the stick somewhere safe, and plug it in only while signing, with the network unplugged (ADR 0003).
- **Password manager:** in the "BuildMed Hub signing keys" entry, next to the password, attach the three `.key` files from `private-keys` (or paste each file's text into its own secure note field). This is the backup if the stick is lost or breaks.
- **Never** put the `.key` files or the password in Git, email, chat, a cloud drive or a screenshot. The repo's pre-commit hook refuses `.key` files, but don't rely on it.
- If you made the keys somewhere other than the stick, copy the whole `BuildMed-keys` folder to the stick, then delete the original.

## 3. Commit the public keys

Everything in `public-keys` is public and safe to share. Either:
- copy the files in `public-keys` (not the folder itself, and never `private-keys`) into the repo's `keys/` folder and open a pull request, or
- send the `public-keys` folder to the chief of staff, who does it.

The tool also prints the public keys at the end, so you can check them against the pull request.

## 4. Restore test (before the first release)

This proves the backups work: every key opens with the password, matches the public keys in the repo, and signs a test message that verifies. Run it **from the USB stick** and **from the password manager**. Both must say `PASSED`.

**From the USB stick** (network unplugged, in the repo folder, after the public keys are in `keys/`):

```powershell
cargo run -p hub-keys --release --locked -- verify-restore --private E:\BuildMed-keys\private-keys --public keys
```

**From the password manager:**

1. Make a new folder outside the repo, for example `C:\Users\<you>\keys-restore-test`.
2. Save the three `.key` files from the password manager entry into it, with exactly those names.
3. Run:

   ```powershell
   cargo run -p hub-keys --release --locked -- verify-restore --private C:\Users\<you>\keys-restore-test --public keys
   ```

4. Delete the folder afterwards, and empty the Recycle Bin.

Then tell the chief of staff the test passed, with the three key IDs it printed (they're public). Repeat the test about once a year and whenever the stick or password manager changes. The test also warns when root version 1 has less than 90 days left.

## Using the keys

- **Product releases:** `hub-publish --key E:\BuildMed-keys\private-keys\product-release.key ...` (see `tools/hub-publish/README.md`). It asks for the password.
- **Launcher updates:** Tauri's signer reads `tauri-updater.key` as it is, with the same password, and signs each release with `--app-version` so `requireSignedVersion` can check it (ADR 0003). The exact steps come with the release workflow (#25).

## Renewing before expiry

Root version 1 and the key authorisation stop accepting **new** releases on the date the tool printed. Installed builds keep launching. Before that date, the root key signs root version 2 (the same epochs, a later expiry) and a new key authorisation, and a hub update embeds the new root. The `hub-keys` command for this is #97. Start renewal at least three months before expiry.

## Recovery runbooks

Each runbook needs the root key, so keep it safe above all. The commands that sign a new root version, add an epoch or re-sign an authorisation are #97. Until it lands, ask the chief of staff to run this procedure with you.

### A lost release key (not leaked)

The key is gone (the stick broke and the backup is unreadable), but nobody else has it.

1. Make a new release key, offline.
2. With the root key, sign the next root version: the old epoch becomes **retired**, and a new epoch (the next number) names the new key as **authorised**. Every earlier epoch stays listed.
3. Sign a key authorisation for the new epoch with the root key.
4. Publish the new root version, the new key authorisation, and the next release with the new epoch, starting at sequence 1.
5. Back up the new key (USB stick and password manager) and run the restore test.

Builds signed under the retired epoch keep launching. Only new releases need the new key.

### A leaked release key

Someone else may have it. Act at once.

1. Make a new release key, offline.
2. With the root key, sign the next root version: the leaked key's epoch becomes **revoked**, and a new epoch names the new key as **authorised**.
3. Sign a key authorisation for the new epoch, and **re-publish the current build of every product and channel** with the new key and epoch, so players have something to update to.
4. Publish the new root version together with those releases.
5. Back up the new key and run the restore test.

Once a hub learns the new root, builds signed under the revoked epoch **stop launching** and players must update or repair. That's the point: a build signed with a leaked key can't be trusted.

### Root rotation (planned, or a leaked root key)

1. Make a new root key, offline. Back it up like the others.
2. Sign the next root version with **both** keys: the old root key first, then the new one (ADR 0005, "Signature files"). It names the new root key in `key` and keeps every epoch with its key and status.
3. Re-sign every live key authorisation with the new root key: new metadata needs an authorisation from the current root.
4. Publish the new root version and authorisations, keeping every earlier root version published, so a hub that missed rotations can step through them in order.
5. Ship a hub update that embeds the new root.
6. Run the restore test on the new root key.

If the old root key **leaked**, do this at once. A hub that already accepted a root the attacker signed reports a conflict until the hub update arrives, and its checkpoint may need a repair (ADR 0005, "Residual risk"; #54).

If the old root key is **lost**, it can't sign step 2, so no hub can verify a new root from the one it trusts. Recovering needs a hub update that embeds a new root history, and a reset of each machine's trust state (#53, #54). That path isn't built: plan it with the chief of staff. This is why the root key has two copies.

### Tauri updater key rotation, with a bridge release

1. Make a new Tauri key, offline. Back it up like the others.
2. Build the **bridge release**: the next launcher version, whose `tauri.conf.json` carries the **new** public key, signed with the **old** key. Old launchers trust it because the old key signed it; after installing it, they trust the new key.
3. Test updating to the bridge from the **oldest launcher version still supported**, not just the last one.
4. Sign every later release with the new key.
5. Keep the updater's static manifest pointing any launcher older than the bridge at the bridge release, until such launchers have crossed it. A launcher that skipped releases still finds the bridge first (ADR 0003, "Recovery").

If the Tauri key is **lost**, no update can reach existing launchers. If it **leaked**, stop publishing updates signed with it at once. Either way, players reinstall the launcher from GitHub Releases, where the new installer carries the new key. Announce it in the issue tracker.
