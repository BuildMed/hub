# Signing keys: making, using and replacing them

This is the owner's procedure for BuildMed Hub's signing keys. The reasons, the accepted risks and what each loss costs are in [ADR 0006](adr/0006-key-custody.md). It holds no secrets. The owner runs every step marked **owner** on their own Windows PC. Private keys and passwords are never shown, typed or sent to anyone.

> The keys in [`keys/`](../keys) today are the first ones, made on 2026-12-19 with an earlier version of the tool. They are replaced by the ceremony below. The commands on this page work on the new folder only.

## The keys

| Key | What it signs | 1Password vault |
|---|---|---|
| **root** | Which release keys hubs accept | Your own Private vault |
| **stable** | Release builds | Your own Private vault |
| **updater** | The hub's own updates | Your own Private vault |
| **development** | Development builds, published by a daily job | The job's vault |

Each is an item called `BuildMed Hub <role> key <key ID>`. Keep the titles as they are: the tool finds a key by its title. The same sitting also makes two keys for other services, `BuildMed launch pass key <name>` and `BuildMed backup key`.

## The ceremony (once)

**Before the day (captain):**

1. Read the commit on `main` that will be used, and run the **Key tool** workflow on it.
2. Download its `hub-keys` artifact. Check both files, then pass the folder to the owner's PC:

   ```sh
   for f in hub-keys.exe ceremony.ps1; do
     gh attestation verify "$f" --bundle attestation.jsonl --repo BuildMed/hub \
       --signer-workflow BuildMed/hub/.github/workflows/key-tool.yml \
       --source-ref refs/heads/main --source-digest <commit> --deny-self-hosted-runners && echo "$f is good"
   done
   ```

**On the owner's PC:**

3. Install the three tools once: `winget install --exact --id GitHub.cli`, the same with `AgileBits.1Password.CLI`, and the same with `FiloSottile.age` (for opening backups later). In the 1Password app, turn on **Settings, Developer, Integrate with 1Password CLI**.
4. **Owner:** unlock 1Password, then run this in the folder from step 2:

   ```powershell
   powershell -ExecutionPolicy Bypass -File ceremony.ps1 -Commit <commit> -DevelopmentVault "<the job's vault>"
   ```

   It checks that GitHub built the program from that commit, lists what it will do, and waits for you to type `yes`. Approve 1Password's prompt when it appears. It first saves, reads and deletes a test item in both vaults, then makes the keys, and ends with `PASSED`.
5. **Owner:** the folder `BuildMed public keys` on the desktop holds only public files. Send it to the chief of staff.

If it stops part-way, no hub uses what it had saved. Archive those items in 1Password and run it again.

**Afterwards (chief of staff):** a pull request replaces everything in `keys/` with the `keys` folder, puts `tauri-updater.pub`'s line in `tauri.conf.json` (`plugins.updater.pubkey`), and updates `crates/hub-engine/tests/real_keys.rs` and `keys/README.md`. New roots go to an empty bucket, because a bucket never replaces `roots/1.json`.

## Every other command

`hub-keys.exe` stays on the owner's PC, checked the same way. `--public` is always the newest `keys` folder from `main`, and `--out` a new folder, which becomes the next `keys/`. Each command shows what it will do before it asks for `yes`, and writes a complete, checked folder. Add `--development-vault "<the job's vault>"` when the Development key is involved.

**Never sign two different roots with the same version.** Start from the newest folder, and use the result of an earlier command if one was already signed.

| To | Run |
|---|---|
| **Test every key** (yearly, and after any change in 1Password) | `hub-keys test --public keys --development-vault "<vault>"` |
| **Renew Development's permission** (every 90 days; the daily job warns from 21 days before) | `hub-keys authorise --public keys --role development --out new-keys` |
| **Renew the root** (every two years, at least three months early) | `hub-keys renew --public keys --version <next> --valid-days 730 --out new-keys` |
| **Make a second copy** | `hub-keys second-copy --public keys --out E:\BuildMed-key-copy` |
| **Bring keys back from it** | `hub-keys restore --public keys --copy E:\BuildMed-key-copy\private-keys` |

- **If Development's permission lapses,** hubs take no new Development builds, and installed ones keep starting. Renew it and upload the current build again.
- **If the root expires,** nothing new can be published, and installed builds keep starting. `renew` still works then.
- **The second copy** holds the root, stable and updater keys under a passphrase you choose. Keep the passphrase apart from both the copy and 1Password.

## Recovery runbooks

After any of these: open the pull request that replaces `keys/`, then upload the current build of **every** product and channel again with `--evidence keys`. The builds don't change. The upload is what brings installed hubs the new root, the next time they check for anything.

### A leaked Development key

Release stays as it is throughout.

1. **Stop the daily job.**
2. **Replace the job's storage token** in Cloudflare and delete the old one. Whoever had the key may have it too, and it can replace or delete files.
3. **Look at what is in the bucket:** compare `roots/` with `keys/roots/`, and each Development record with the job's log. Hubs refuse a root the root key didn't sign, but a wrong file there blocks downloads.
4. **Owner:** revoke the key and make a new one:

   ```powershell
   hub-keys replace --role development --why leaked --version <next> --public keys --out new-keys --development-vault "<vault>"
   ```

5. Test: `hub-keys test --public new-keys --development-vault "<vault>"`.
6. Open the pull request and upload the current Release builds with the new folder. Hubs now learn the revocation, and **Development builds signed by the old key stop starting**.
7. Publish a good Development build with the new epoch, from sequence 1, at once. Then start the job again.
8. Tell the testers what happened and what to do with a build installed that day.

### A leaked stable key

Run `hub-keys replace --role stable --why leaked --version <next> --public keys --out new-keys`. Release builds signed by the old key stop starting once a hub learns it, so publish the current Release again, signed with the new key, at once.

### A lost release key, or a planned change

The same commands with `--why planned`. Builds the old key signed keep starting.

### A leaked root key

Run `hub-keys replace --role root --why leaked --version <next> --public keys --out new-keys` and ship a hub update with the new `embedded.json` **at once**. The old key can still sign a rival root for hubs that haven't learnt the new one. A hub that accepted a rival reports a conflict until the hub update arrives, and may need its trust state repaired (ADR 0005, "Residual risk"; #54). If the release keys may have leaked too, add `--role stable --role development`.

### A lost root key

Bring it back with `hub-keys restore`. Without a second copy, no installed hub can be moved to a new root: a new ceremony is needed, and every PC installs the hub again.

### The updater key: leaked, or a planned change

1. `hub-keys replace --role updater --why planned --public keys --out new-keys` (it signs no root, so it takes no `--version`).
2. **Bridge release:** build the hub with the new line in `plugins.updater.pubkey` and sign it with the **old** key. Installed hubs trust it because the old key signed it, and trust the new key once they run it.
3. Test updating to the bridge from the **oldest supported hub**, not just the last one.
4. Sign every later release with the new key. Keep the updater's manifest pointing hubs older than the bridge at the bridge.

If the key **leaked**, stop publishing with it, and tell players to install the bridge from GitHub Releases rather than wait for the update. If it is **lost** with no copy, no update can reach installed hubs, and players install the hub again.

### Every key at once (before going public)

```powershell
hub-keys replace --role root --role stable --role development --role updater --why planned --version <next> --public keys --out new-keys --development-vault "<vault>"
```

Then the pull request, the uploads and the bridge release, as above.

## Using the keys

- **Development builds:** the daily job reads its key from its own vault.
- **Release builds:** a separate step on the owner's PC signs a prepared release. It is being built; until then nothing is signed as Release.
- **Hub updates:** Tauri's signer takes the item's `key file` and `password` as they are, and signs with `--app-version` so `requireSignedVersion` can check it (#25).
