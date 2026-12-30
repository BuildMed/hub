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

Root version 1 and the key authorisation are valid for **two years** (the tool prints the date). The authorisation lets the release key publish `hub-test-app` and `medsim` on the `stable` channel. Development builds have their own key (see "The Development key"). To change these, pass `--product`, `--channel` (each can be repeated) or `--valid-days`.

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

Then tell the chief of staff the test passed, with the three key IDs it printed (they're public). Repeat the test about once a year and whenever the stick or password manager changes. The test also warns when the current root has less than 90 days left.

## Using the keys

- **Product releases:** `hub-publish --key E:\BuildMed-keys\private-keys\product-release.key ...` (see `tools/hub-publish/README.md`). It asks for the password.
- **Launcher updates:** Tauri's signer reads `tauri-updater.key` as it is, with the same password, and signs each release with `--app-version` so `requireSignedVersion` can check it (ADR 0003). The exact steps come with the release workflow (#25).

## Before renewing or replacing a key

Build the tool as in step 1, check the clock and disconnect from the network. Run these PowerShell examples from the repo folder. Each example starts **independently** at root 1, epoch 1. Substitute the current version, epoch and drive letter. Use the **latest trusted** public folder for `--public` and the folder holding the matching `product-root.key` for `--private`.

- Use a fresh output folder outside Git for every command. Keep one signed history on the USB stick. Check the latest version against what has already been published. An offline tool can't detect a whole folder rolled back to an earlier valid snapshot. **Never sign two different roots with the same version.** If a later step fails, reuse the signed root folder.
- Use the ceremony password for replacement pairs, except the Development key, which has its own. Pass `--private E:\BuildMed-keys\private-keys` so the tool checks it against the current root key before generating a pair. Save the new encrypted file separately in 1Password before signing. Test both the USB and restored copies with `verify-restore --kind` using the appropriate private folder each time. Never reuse a key, including an old Tauri key. The product history only lets the tool check the **current** Tauri key.
- `next-root` writes only public files, including the complete `roots` folder and updated `embedded.json`. It omits the old authorisation. `authorise` takes that folder and writes a complete **public** folder for `hub-publish upload --evidence`. Run it once per live epoch with that epoch's entire intended product and channel lists. Every product in the list can use every listed channel.
- For the `keys/` pull request, use the entire `authorise` output for the active release key in the main private folder, including its `product-release.pub`, `key-auth.json` and `key-auth.sig`. Other live epochs' output folders are for `--evidence` only. Keep **every** earlier root and signature byte for byte. Update the public-file checks in `crates/hub-engine/tests/real_keys.rs` for the new version and scope when replacing the original ceremony files. Ship a hub update containing the new `embedded.json`. Use the matching evidence for each product and channel when publishing (see [hub-publish](../tools/hub-publish/README.md)). Keep private folders off the network.

### Making a replacement key current

After signing the new documents, move the old encrypted file, if available, into a dated subfolder of `E:\BuildMed-keys\private-keys` and keep its backup in a dated 1Password archive entry. Keep the original filename on the new file. Copy it into the main `private-keys` folder on the USB stick and update the matching attachment in the active 1Password entry. Leave the other two files in place. Never use the archived key for new releases.

Run the full `verify-restore` command in the relevant runbook twice. First use the main private folder on the stick, then use all three active files restored from 1Password into a separate private folder as in step 4. Both runs must say `PASSED`. This keeps the yearly restore test and the next ceremony on the current keys.

## Renewing before expiry

Start at least three months before expiry. A root can be renewed earlier. The new expiry must extend the current one. Without `--valid-days`, a rotation keeps the root's expiry and an authorisation expires with the root. An expired root blocks new authorisations and new releases. Installed builds keep launching.

**If you missed the deadline**, use the same first command below to recover. The tool warns before prompting and requires `--valid-days`. Check the clock, sign the next root once, then run the second command to re-authorise the release key.

```powershell
.\target\release\hub-keys.exe next-root --public keys --private E:\BuildMed-keys\private-keys --version 2 --valid-days 730 --out E:\renewed-root
.\target\release\hub-keys.exe authorise --public E:\renewed-root --private E:\BuildMed-keys\private-keys --epoch 1 --product hub-test-app --product medsim --channel stable --out E:\renewed-public
```

To renew only an authorisation or change its scope, sign against the current root. For example, this also allows a beta channel for both products for 90 days. Choose a duration that fits inside the remaining root lifetime.

```powershell
.\target\release\hub-keys.exe authorise --public keys --private E:\BuildMed-keys\private-keys --epoch 1 --product hub-test-app --product medsim --channel stable --channel beta --valid-days 90 --out E:\new-scope
```

### The Development key

Development builds are published by an unattended job, so they have **a release key of their own** (owner's best-practice rule and the captain, 2026-12-30). It is epoch 2, may sign only the `development` channel, has its own password, and its authorisation lasts 180 days. If it leaks, the attacker can't sign a Release build, and revoking it doesn't touch Release. The root key is used once to set this up, then at each renewal, and never by the job.

`authorise` refuses to put `development` in one authorisation with another channel. A wide authorisation can't be taken back: hubs accept it until it expires, even after a narrower one is signed.

Build the tool, check the clock and disconnect from the network. Give the Development key a new password from the password manager, not the ceremony password.

```sh
cargo build -p hub-keys --release --locked
hub-keys generate-key --kind release --out <development-key>
hub-keys next-root --public keys --private <private-keys> --version 2 --new-release <development-key> --out <root-2>
hub-keys authorise --public <root-2> --private <private-keys> --epoch 1 \
  --product hub-test-app --product medsim --channel stable --out <stable-public>
hub-keys authorise --public <root-2> --private <private-keys> --epoch 2 \
  --product hub-test-app --product medsim --channel development --valid-days 180 --out <development-public>
```

`next-root` asks for the ceremony password, then the Development key's own. Check both keys:

```sh
hub-keys verify-restore --private <private-keys> --public <stable-public>
hub-keys verify-restore --kind release --private <development-key>/private-keys --public <development-public>
```

Then open a pull request: `<stable-public>` replaces the files in `keys/`, and `<development-public>` becomes `keys/development/`. Update `crates/hub-engine/tests/real_keys.rs` and `keys/README.md` with it. Publish Release with `--epoch 1 --evidence keys` and Development with `--epoch 2 --evidence keys/development`. Installed hubs learn root 2 from the first download that carries it; no hub update is needed.

**Renewing it:** run the second `authorise` command again with `--public keys` and a new output folder before the 180 days end. If it lapses, hubs accept no new Development builds, and installed ones keep starting.

**Numbering:** epochs are shared by all channels and only go up. Release can stay on epoch 1 for as long as it likes, whatever Development does; its next key is the next free number (3 or higher), starting again at sequence 1. A number is never reused.

## Recovery runbooks

### A lost or leaked release key

Make and back up a replacement, then test the copies.

```powershell
.\target\release\hub-keys.exe generate-key --kind release --private E:\BuildMed-keys\private-keys --out E:\release-2
.\target\release\hub-keys.exe verify-restore --kind release --private E:\release-2\private-keys --public E:\release-2\public-keys
```

Choose **one** of these next-root commands. Each adds the next available epoch, skipping any number already revoked in the embedded values. Keep all earlier epochs. Use the epoch number the tool prints in the following commands.

**Lost, with no leak, or a planned change.** Retirement leaves existing builds launchable.

```powershell
.\target\release\hub-keys.exe next-root --public keys --private E:\BuildMed-keys\private-keys --version 2 --retire 1 --new-release E:\release-2 --out E:\root-2
```

**Leaked or possibly leaked.** Revoke immediately. Once a hub learns this root, old builds stop launching and players must update or repair. Revocation can also advance a previously retired epoch.

```powershell
.\target\release\hub-keys.exe next-root --public keys --private E:\BuildMed-keys\private-keys --version 2 --revoke 1 --new-release E:\release-2 --out E:\root-2
```

In either case, sign the authorisation for the new epoch.

```powershell
.\target\release\hub-keys.exe authorise --public E:\root-2 --private E:\BuildMed-keys\private-keys --epoch 2 --product hub-test-app --product medsim --channel stable --out E:\epoch-2-public
```

[Make the replacement current](#making-a-replacement-key-current) by copying `E:\release-2\private-keys\product-release.key` to the main USB folder and updating 1Password. Check all three keys against the new public folder.

```powershell
.\target\release\hub-keys.exe verify-restore --private E:\BuildMed-keys\private-keys --public E:\epoch-2-public
```

Publish with `E:\BuildMed-keys\private-keys\product-release.key`, epoch 2, starting at sequence 1, and `--evidence E:\epoch-2-public`. After a leak, **republish the current build of every affected product and channel immediately**.

### A leaked Development key

Release stays as it is. Make a new Development key as above, then revoke the old epoch and add the new one in the same root:

```sh
hub-keys next-root --public keys --private <private-keys> --version 3 --revoke 2 --new-release <development-key-2> --out <root-3>
```

Authorise epoch 1 for `stable` and epoch 3 for `development` from `<root-3>`. Upload the current Release of each product again with the new evidence folder: the release doesn't change, and the upload adds the new root. A hub learns the revocation the next time it checks for any product. From then on Development builds signed by the old key no longer start, so publish a good Development build with epoch 3 at once.

### Root rotation (planned, or a leaked root key)

Make and back up the new root pair. The next version needs the old root's signature first and the new root's second. Use the **old** private folder for `next-root` and the **new** one for every subsequent authorisation.

```powershell
.\target\release\hub-keys.exe generate-key --kind root --private E:\BuildMed-keys\private-keys --out E:\replacement-root
.\target\release\hub-keys.exe verify-restore --kind root --private E:\replacement-root\private-keys --public E:\replacement-root\public-keys
.\target\release\hub-keys.exe next-root --public keys --private E:\BuildMed-keys\private-keys --version 2 --new-root E:\replacement-root --out E:\rotated
.\target\release\hub-keys.exe authorise --public E:\rotated --private E:\replacement-root\private-keys --epoch 1 --product hub-test-app --product medsim --channel stable --out E:\rotated-public
```

Re-sign every live authorisation. [Make the replacement current](#making-a-replacement-key-current) by copying `E:\replacement-root\private-keys\product-root.key` to the main USB folder and updating 1Password. Check all three keys against the new public folder.

```powershell
.\target\release\hub-keys.exe verify-restore --private E:\BuildMed-keys\private-keys --public E:\rotated-public
```

Publish the complete chain with each authorisation. Ship the hub update with the new embedded values.

If the old root key **leaked**, do this at once. A hub that already accepted a root the attacker signed reports a conflict until the hub update arrives, and its checkpoint may need a repair (ADR 0005, "Residual risk"; #54).

If the old root key is **lost**, it can't sign the next version, so no hub can verify a new root from the one it trusts. Recovering needs a hub update that embeds a new root history, and a reset of each machine's trust state (#53, #54). That path isn't built: plan it with the chief of staff. This is why the root key has two copies.

### Tauri updater key rotation, with a bridge release

1. Make a new Tauri key offline. Back it up and test the copies.

   ```powershell
   .\target\release\hub-keys.exe generate-key --kind tauri --private E:\BuildMed-keys\private-keys --out E:\updater-2
   .\target\release\hub-keys.exe verify-restore --kind tauri --private E:\updater-2\private-keys --public E:\updater-2\public-keys
   ```

2. Copy `E:\updater-2\public-keys\tauri-updater.pub` into `keys/tauri-updater.pub`. Copy that file's single line into `plugins.updater.pubkey` in `apps/hub/src-tauri/tauri.conf.json` in the same pull request. Build the **bridge release** with the new public key and sign it with the **old** private key. Old launchers trust it because the old key signed it; after installing it, they trust the new key.
3. Test updating to the bridge from the **oldest launcher version still supported**, not just the last one.
4. [Make the replacement current](#making-a-replacement-key-current) with `E:\updater-2\private-keys\tauri-updater.key`. Run the full restore test against the updated public files. Sign every later release with the new key.

   ```powershell
   .\target\release\hub-keys.exe verify-restore --private E:\BuildMed-keys\private-keys --public keys
   ```

5. Keep the updater's static manifest pointing any launcher older than the bridge at the bridge release, until such launchers have crossed it. A launcher that skipped releases still finds the bridge first (ADR 0003, "Recovery").

If the Tauri key is **lost**, no update can reach existing launchers. If it **leaked**, stop publishing updates signed with it at once. Either way, players reinstall the launcher from GitHub Releases, where the new installer carries the new key. Announce it in the issue tracker.
