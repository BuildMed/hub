# Signing keys: making, using and replacing them

This is the owner's procedure for BuildMed Hub's signing keys. The reasons, the accepted risks and what each loss costs are in [ADR 0006](adr/0006-key-custody.md). It holds no secrets. The owner runs every step marked **owner** on their own Windows PC. Private keys and passwords are never shown, typed or sent to anyone.

> The keys in [`keys/`](../keys) today are the first ones, made on 2026-12-19 with an earlier version of the tool. They are replaced by the ceremony below. The commands on this page work on the new folder only.

## The keys

| Key | What it signs | 1Password vault |
|---|---|---|
| **root** | Which release keys hubs accept | Your own Private vault |
| **stable** | Release builds | Your own Private vault |
| **updater** | The hub's own updates | Your own Private vault |
| **development** | Development builds, in the Development publish step, run after the owner's yes | A vault of its own |

Each is an item called `BuildMed Hub <role> key <key ID>`. Keep the titles as they are: the tool finds a key by its title. The same sitting also makes two keys for other services, `BuildMed launch pass key <name>` and `BuildMed backup key`.

## The ceremony (once)

**Before the day (captain):**

1. Read the commit on `main` that will be used, and run the **Key tool** workflow on it.
   Its last job runs the script's check on a Windows machine that isn't signed in to GitHub, as the owner's PC won't be, and prints the script's SHA-256.
2. Download its `hub-keys` artifact. Check both files, then pass the folder to the owner's PC. Send the owner the command in step 4, with the commit, the vault and `sha256sum ceremony.ps1` filled in:

   ```sh
   for f in hub-keys.exe ceremony.ps1; do
     gh attestation verify "$f" --bundle attestation.jsonl --repo BuildMed/hub \
       --signer-workflow BuildMed/hub/.github/workflows/key-tool.yml \
       --source-ref refs/heads/main --source-digest <commit> --deny-self-hosted-runners && echo "$f is good"
   done
   ```

**On the owner's PC:**

3. Install the three tools once: `winget install --exact --id GitHub.cli`, the same with `AgileBits.1Password.CLI`, and the same with `FiloSottile.age` (for opening backups later). In the 1Password app, turn on **Settings, Developer, Integrate with 1Password CLI**.
4. **Owner:** unlock 1Password, open PowerShell in the folder from step 2, and paste the one command you were sent:

   ```powershell
   if ((Get-FileHash ceremony.ps1).Hash -eq '<SHA-256>') { powershell -ExecutionPolicy Bypass -File ceremony.ps1 -Commit <commit> -DevelopmentVault '<vault>' } else { 'WRONG FILE. Stop, and tell the captain.' }
   ```

   It runs the script only if it is the file the captain checked. The script checks that GitHub built the program from that commit, and the program lists what it will do and waits for you to type `yes`. Check that the 1Password account in the list is yours. Approve 1Password's prompt when it appears. It first saves, reads and deletes a test item in both vaults, then makes the keys, and ends with `PASSED`.

   If your 1Password app has more than one account, it stops and lists them. Run the command again with `-Account <your email>` after the vault's name.
5. **Owner:** the folder `BuildMed public keys` on the desktop holds only public files. Send it to the chief of staff.

If it stops part-way, no hub uses what it had saved. Archive those items in 1Password and run it again. It refuses to start while an earlier launch pass key or backup key of the same name is still there.

**Afterwards (chief of staff):** a pull request replaces everything in `keys/` with the `keys` folder, puts `tauri-updater.pub`'s line in `tauri.conf.json` (`plugins.updater.pubkey`), and updates `crates/hub-engine/tests/real_keys.rs` and `keys/README.md`. New roots go to an empty bucket, because a bucket never replaces `roots/1.json`.

## Every other command

**Before (captain):** make a folder with `hub-keys.exe`, `ceremony.ps1` and `attestation.jsonl` from the Key tool run, and the newest public folder from `main`: `git archive <main commit> keys | tar -x -C <folder>`. Pass it to the owner's PC, and send the owner the lines to run, filled in.

**Owner:** unlock 1Password, open PowerShell in that folder, and paste the check first. It must end with "was built by GitHub":

```powershell
if ((Get-FileHash ceremony.ps1).Hash -eq '<SHA-256>') { powershell -ExecutionPolicy Bypass -File ceremony.ps1 -Commit <tool commit> -CheckOnly } else { 'WRONG FILE. Stop, and tell the captain.' }
```

Then one of these. Each checks the public folder's signatures, says what it will do and waits for `yes`; `test` changes nothing, so it doesn't ask. Send the new folder it makes to the captain: its contents become the next `keys/`.

| To | Run |
|---|---|
| **Test every key** (yearly, and after any change in 1Password) | `.\hub-keys.exe test --public keys --development-vault '<vault>'` |
| **Renew Development's permission** (at least every 90 days) | `.\hub-keys.exe authorise --public keys --role development --out new-keys` |
| **Renew the root** (every two years, at least three months early) | `.\hub-keys.exe renew --public keys --version <next> --valid-days 730 --out new-keys` |
| **Make a second copy** | `.\hub-keys.exe second-copy --public keys --out E:\BuildMed-key-copy` |
| **Bring keys back from it** | `.\hub-keys.exe restore --public keys --copy E:\BuildMed-key-copy\private-keys` |
| **Make another launch pass key** | `.\hub-keys.exe service-keys --launch-key <new name> --out new-service-key` |
| **Make another backup key** | `.\hub-keys.exe service-keys --backup-key --out new-service-key` |

- **Never sign two different roots with the same version.** Both would be valid, and hubs that saw one refuse the other. Start from the newest folder, and use an earlier command's result if there is one.
- **If Development's permission lapses,** hubs take no new Development builds, and installed ones keep starting. Renew it, then sign and upload the current build again with `hub-release development --again`: its record has usually expired by then too. `hub-keys test` shows the date. The Development publish step warns from 21 days before, and refuses once it has lapsed.
- **If the root expires,** nothing new can be published, and installed builds keep starting. `renew` still works then.
- **The second copy** holds the root, stable and updater keys under a passphrase you choose. Keep the passphrase apart from both the copy and 1Password. `restore` saves only the keys that 1Password no longer has.
- **Before making another backup key,** rename the old item in 1Password, such as `BuildMed backup key until 2027-03-01`. It still opens the older backups.

## Recovery runbooks

The commands below start from the same folder and check as above. `<next>` is the current root version plus one.

### After any change to the keys

1. **Captain:** open the pull request that replaces `keys/`, and the updater line in `tauri.conf.json` if that key changed.
2. **For each release key that was replaced,** sign the channel's current build again with the new key, and upload it. For Development: `hub-release development --again <current build ID> --product <id>` with `--public keys` ([its README](../tools/hub-release/README.md)). The old release can't be uploaded with the new folder, because its key may not sign any more. After a leak, do the leaked key's channel first.

   Whatever publishes that channel does this, because it is what may read the key: the Development publish step, run after the owner's yes, for Development, and the signing step on the owner's PC for Release. **The Release one doesn't exist yet.** Until it does, no Release is signed with these keys, so there is none to sign again.
3. **For each release key that stayed,** upload the channel's current release again with `--evidence keys`. Nothing is signed.
4. **If the root, stable or updater key was replaced,** make a new second copy at once, test it with `.\hub-keys.exe test --public keys --copy <folder>\private-keys`, and destroy the old one. The old copy can't bring back a key it never had.
5. **Archive the replaced keys' items** in 1Password. Leave the updater's until its bridge release is out.

An upload is what brings installed hubs the new root, the next time they check that product. Any one channel is enough for a hub that follows it.

### A leaked Development key

Release stays as it is throughout.

1. **Publish nothing** until step 5.
2. **Replace the publish step's storage token** in Cloudflare and delete the old one. Whoever had the key may have it too, and it can replace or delete files.
3. **Look at what is in the bucket:** compare `roots/` with `keys/roots/`, and each Development record with `history/` in the publish step's output folder. Hubs refuse a root the root key didn't sign, but a wrong file there blocks downloads.
4. **Owner:** revoke the key and make a new one:

   ```powershell
   .\hub-keys.exe replace --role development --why leaked --version <next> --public keys --out new-keys --development-vault '<vault>'
   .\hub-keys.exe test --public new-keys --development-vault '<vault>'
   ```

5. Follow [After any change to the keys](#after-any-change-to-the-keys). Hubs that check now learn the revocation, and **Development builds signed by the old key stop starting**. The new Development build is there for them at the same moment.
6. Tell the testers what happened and what to do with a build installed that day.

### A leaked stable key

```powershell
.\hub-keys.exe replace --role stable --why leaked --version <next> --public keys --out new-keys
```

Then [After any change to the keys](#after-any-change-to-the-keys), at once: Release builds signed by the old key stop starting as soon as a hub learns it, and the one signed again replaces them.

### A lost release key, or a planned change

The same commands with `--why planned`. Builds the old key signed keep starting.

### A leaked root key

```powershell
.\hub-keys.exe replace --role root --why leaked --version <next> --public keys --out new-keys
```

Ship a hub update with the new `embedded.json` **at once**. The old key can still sign a rival root for hubs that haven't learnt the new one. A hub that accepted a rival reports a conflict until the hub update arrives, and may need its trust state repaired (ADR 0005, "Residual risk"; #54). If the release keys may have leaked too, add `--role stable --role development --development-vault '<vault>'`. Then [After any change to the keys](#after-any-change-to-the-keys).

### A lost root key

Bring it back with `restore`. Without a second copy, no installed hub can be moved to a new root: a new ceremony is needed, and every PC installs the hub again.

### The updater key: leaked, or a planned change

1. The owner runs the command below. The root key signs for this key too, in a new root version, so that an earlier updater key can't be put back.

   ```powershell
   .\hub-keys.exe replace --role updater --why planned --version <next> --public keys --out new-keys
   ```

2. **Bridge release:** build the hub with the new line in `plugins.updater.pubkey` and sign it with the **old** key. Installed hubs trust it because the old key signed it, and trust the new key once they run it.
3. Test updating to the bridge from the **oldest supported hub**, not just the last one.
4. Sign every later release with the new key. Keep the updater's manifest pointing hubs older than the bridge at the bridge.
5. Make a new second copy, then archive the old item.

If the key **leaked**, stop publishing with it, and tell players to install the bridge from GitHub Releases rather than wait for the update. If it is **lost** with no copy, no update can reach installed hubs, and players install the hub again.

### Every key at once (before going public)

```powershell
.\hub-keys.exe replace --role root --role stable --role development --role updater --why planned --version <next> --public keys --out new-keys --development-vault '<vault>'
```

Then [After any change to the keys](#after-any-change-to-the-keys) and the bridge release. Both channels need a build signed again, so have both ready before the owner starts.

## Using the keys

- **Development builds:** the Development publish step, `hub-release development`, run after the owner's yes to that build. It reads its key from its own vault into memory.
- **Release builds:** a separate step on the owner's PC signs a prepared release. It is being built. Until then nothing is signed as Release, so only a Development build can bring hubs a new root.
- **Hub updates:** Tauri's signer takes the item's `key file` and `password` as they are, and signs with `--app-version` so `requireSignedVersion` can check it (#25).
