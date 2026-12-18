# ADR 0004: Install layout on disk

- **Status:** proposed, 2026-12-18. It becomes accepted when the council review on PR #33 passes. **Revised the same day:** per-machine, replacing the first per-user version (see "History").
- **Decided by:** the owner (per-machine install to Program Files with admin; a Library folder under Program Files that the hub can write to; the folder name "Library", not "Games"; the uninstall choice). Layout details are set by the chief of staff.
- **Second opinion:**
  - The first version had Codex GPT-6.2 Sol and GPT-6.3 Astra (on PR #1).
  - This revision had two GPT-6.3 Astra rounds, then the council (Astra, OpenCode Claude Opus 5.5, Antigravity Gemini 4 Neon) on PR #33.

## The launcher

### Setup

- **Installer:** Tauri's NSIS bundler, with `installMode: perMachine` and `compression: zlib`. NSIS's LZMA is CPL-1.0, which isn't on the list.
- **Admin:** setup runs elevated. With Windows 11's default UAC settings, an administrator sees a consent prompt, and a standard user is asked for an administrator's credentials. While we're unsigned, the prompt says "Unknown publisher". The owner accepted this at setup and on every self-update.
- **Template:** a custom template provides:
  - the one-page Riot-style setup;
  - the default folder `%ProgramFiles%\BuildMed Hub`;
  - "Advanced options" with the folder picker and the shortcuts.
- **Custom install folder:** the elevated uninstaller and updater run files from it, so setup refuses any folder unless:
  - **the folder and every parent folder up to the drive root** can't be written by standard users;
  - none of those folders is a reparse point;
  - none of them lies inside a Library.
- **Machine-wide folders:** setup creates them and sets their permissions (see "Machine-wide folders").
- **Uninstall entry:** written under `HKLM\...\Uninstall`, so the hub shows in Settings → Apps for every user.
- **Keeping the template safe:**
  - it is pinned to and diffed against Tauri's upstream template;
  - the bundle identifier and product name are kept;
  - downgrades are refused by both the installer and the updater.

### The hub runs unelevated

- **Manifest:** requests `asInvoker`.
- **Relaunch after setup or update:** the installer uses `nsis_tauri_utils::RunAsUser`, a fire-and-forget launch with the desktop shell's token. The template checks its return value. If the launch failed, the last page says "Start BuildMed Hub from the Start menu".
- **The hub checks its own token at startup**, with `TokenElevationType`:
  - **`TokenElevationTypeFull`** means a user with a split token who is running elevated. The hub shows "Restart BuildMed Hub from the Start menu" and does nothing else: no downloads, no writes to the Library, no product launches.
  - **`TokenElevationTypeDefault`** means UAC is off, or this is the built-in Administrator account. The token is always elevated there, and restarting wouldn't help. The hub shows a one-time warning ("Windows is set to run apps as administrator") and carries on.
  - **`TokenElevationTypeLimited`** is the normal case.

### Self-update

The player is prompted: "Restart now / Later". After "Restart now":
1. The engine stops its work and releases its product locks. Then it calls the updater's `install()`.
2. The plugin verifies the installer, runs the `on_before_exit` hook and starts the installer through `ShellExecuteW` with `/P /UPDATE /R /ARGS …`. `/R` makes the installer relaunch the hub.
3. **If the launch succeeds,** the plugin calls `std::process::exit(0)` at once. Nothing in the hub runs after that, so no tray icon is left behind (the hub has none).
4. **If the launch fails,** `install()` returns an error, and the hub stays visible and usable.

The hub sets `on_before_exit` to a no-op, because the default one tears down windows before the installer has even started. The pinned updater gives the same error for a declined UAC prompt and for other access-denied cases. So the hub shows one message for both: "The update didn't start: the administrator prompt was declined or blocked."

The installer then:
- finds the existing folder from the HKLM uninstall entry;
- in update mode, **doesn't run the old uninstaller**: it writes the new files over the old ones, and explicitly removes files that a release drops;
- relaunches the hub unelevated.

**If another Windows user's session is running the hub,** Restart Manager can't close apps in other sessions. Before changing any file, the installer detects this. It defers, says which session must close the hub, **relaunches the old hub** for the current user (the old hub had already exited) and leaves the old install intact.

Tests cover:
- **a standard user's session, declining the UAC prompt:** the hub stays usable and shows "declined or blocked";
- **a custom install folder:** updating a hub that isn't in the default folder;
- **a failure** after the installer has started;
- **a release that removes a file;**
- **a second Windows user** starting the hub after another user updated it;
- **another Windows user running the hub** during an update or uninstall;
- **another account's admin credentials:** a standard user installs with them, and the hub must relaunch as the standard user.

### Hosting

Installer and updater files are published together in an immutable GitHub Release on this repo.

## Machine-wide folders

Setup runs elevated and builds these folders **from the top down**. For each component of each path, starting at `%ProgramFiles%` and `%ProgramData%`, it checks two things:
- the component isn't a reparse point;
- it's owned by Administrators or SYSTEM.

If either check fails (for example, a standard user created `%ProgramData%\BuildMed\` before setup ran), **setup stops** and names the folder. It then sets permissions with Windows' own `icacls`, so no extra dependency ships:
- `/L` acts on the link itself;
- `/T` and `/reset` are never used on `state\` or the Library.

After setting them, setup reads the resulting ACLs back. **If any ACL step or read-back fails, setup fails.**

| Folder | Owner | Access | Holds |
|---|---|---|---|
| `%ProgramFiles%\BuildMed\`, `%ProgramData%\BuildMed\`, `%ProgramData%\BuildMed\Hub\` | Administrators | Inheritance cut. Administrators and SYSTEM: Full. Users: read and traverse only. Unexpected explicit grants on an existing folder: setup fails | Nothing users write to, so nothing below can be renamed away or replaced |
| `%ProgramFiles%\BuildMed\Library\` | Administrators | Inheritance cut. Administrators and SYSTEM: Full. **On the root itself,** Users (`*S-1-5-32-545`) get read, traverse and create folders only (no delete, no change permissions). **On descendants:** Users get inherit-only Modify `(OI)(CI)(IO)M`, and `OWNER RIGHTS` (`*S-1-3-4`) gets inherit-only Modify, which takes away a creator's implicit right to change permissions | The default product library |
| `%ProgramData%\BuildMed\Hub\state\` | Administrators | Same as the Library. Setup also creates `state\index\` and `state\locks\`, so the hub writes only inside those subfolders | Untrusted operational data: the Hub index (`state\index\index.json`, replaced atomically inside `index\`) and per-product locks |
| `%ProgramData%\BuildMed\Hub\trust\` | Administrators | Inheritance cut. Users: **read only**. Administrators and SYSTEM: Full | The machine trust anchor (next section) |

There are no CREATOR OWNER grants. Tests, run as two different standard accounts:
- create, replace and delete files;
- try to delete or rename each root and parent (that must fail);
- have one user create a folder and try to lock the other user out (that must fail);
- pre-create `%ProgramData%\BuildMed\` as a standard user before setup (setup must stop);
- check the resulting ACLs.

### Who advances trust state

- **The machine trust anchor** (`trust\`) is written only by elevated code: the hub's installer, at setup and at every self-update.
  - It holds the highest trusted root version, the authorised epochs, and the highest accepted position for each product, channel and platform.
  - Every hub release embeds the newest values known when it was built. The installer raises the anchor to them and never lowers it.
- **Per-user checkpoints** live in the user's own `%LOCALAPPDATA%\org.buildmed.hub\trust\`. Other standard users can't write there. The unelevated hub raises them every time it accepts a release record.
- **The engine uses the higher of the anchor and the user's checkpoint.**
- **Ordering:**
  - **Root version:** tracked on its own; it only goes up.
  - **Release position:** the pair (epoch, sequence), compared epoch first. A newly authorised epoch starts its own sequence, so a sequence reset in a new epoch is accepted.
  - **Accepting metadata:** a record **at** the current position is accepted. That covers a fresh install or a repair of the current release. A lower position is refused, and a newer release must have a higher position.
- **Accepting new metadata is gated by the floor; launching is not.** An installed build launches offline if its own signed evidence checks out (next section), even when a later hub update has raised the floor above it, or its root or record has expired.
- **Retired epochs vs revoked ones:**
  - Builds signed under an epoch retired by **normal rotation** still launch.
  - Root metadata may mark an epoch **revoked** because its key leaked. Builds signed under it don't launch, and the hub offers to update or repair them instead.
- **Residual risk, documented:**
  - Between hub releases, a release record newer than the anchor is protected only by the checkpoint of the user who saw it. Another user's metadata on the shared machine could be rolled back.
  - A local user could also swap an older, genuinely signed build into the writable Library.
  - Neither can introduce unsigned code: the checks below still apply.

### What protects products in a writable Library

**Trade-off, accepted by the owner:** anything running as a standard user can change files in the Library, which is weaker protection than a normal Program Files folder. Steam's library makes the same trade. The engine treats everything in the Library and in `state\` as untrusted input.

**Reparse points:** for **every** operation on the Library or `state\` (install, update, repair, launch, move, remove), the engine refuses any path that has a reparse point (junction, symlink, mount point) in **any** component, from the library root down. ADR 0002's check is widened to match.

**Signed evidence that works offline:** each installed build keeps everything needed to verify it with no network, in `builds\<buildId>\.hub\`. It's all signed, so the writable folder doesn't matter, and every Windows user can launch offline without a per-user cache. That folder holds:
- the signed release record;
- the build descriptor;
- **the signed root chain and the release-key authorisation** that the record depends on.

**Before every launch:**
1. **Authenticate the descriptor.** The receipt's descriptor digest is never trusted on its own. The engine:
   - checks the root chain from the root embedded in the hub;
   - checks the release key's authorisation and the record's signature;
   - refuses revoked epochs;
   - then checks that the descriptor's digest matches the record.

   Expiry and the sequence floor are ignored for launching.
2. **Refuse extra files.** The engine lists `builds\<buildId>\` and **refuses to launch if any file outside `.hub\` isn't in the descriptor.** Player data lives outside `builds\`, so a build tree has no legitimate extra files.
3. **Hash what can carry code.** The descriptor marks each file `loadable` (`.exe`, `.dll`, plug-ins and anything else the product loads as code) or not (ADR 0002). It also declares the product's container mode. Before every launch, the engine fully hashes, with BLAKE3 in parallel:
   - every `loadable` file;
   - every `.pak`, `.sig` and `.utoc`. Unreal's pak chunk hashes are CRC32, which isn't cryptographic, and a missing `.sig` only logs a warning by default.
   - every `.ucas`, **unless** the descriptor declares `iostore-runtime-verified`. That mode means the product ships signed IoStore containers, with signatures stored in the `.utoc` and per-block SHA-1, and the product fails closed on any signature error. Under that mode, the engine checks each `.ucas`'s size and relies on the runtime check for the payload.

   Other content files are checked by size, and fully hashed on repair, after every update and in a weekly background verify.
4. **On any mismatch,** the engine refuses to launch and offers Repair.

**MedSim's launch contract** (a request for the issue on medsim-unreal):
- signed IoStore containers;
- fatal handlers bound to `PakChunkSignatureCheckFailed` and `PakPrincipalSignatureTableCheckFailure`;
- safe DLL search (`SetDefaultDllDirectories`).

Until MedSim shows that it fails closed, its descriptor uses full hashing.

**DLL search:**
- The engine starts the product with its working directory set to the build root and a cleaned `PATH` (no Library folders in it).
- It doesn't load any DLL from the Library itself.

**Residual risk, documented:**
- The files stay writable while the product runs. So a process running as another user could swap a file between the check and its use.
- Fully closing that would need admin-owned, read-only builds, which means a privileged service. That's deferred until code signing (see "Trust").
- `iostore-runtime-verified` containers are still checked by the product when it loads them.
- This mainly matters on PCs shared by several Windows users.

**Per-user data stays per user.** These paths follow the app identifier `org.buildmed.hub`, which is Tauri's default:
- **Tester keys:** in the OS credential store.
- **Settings:** in `%APPDATA%\org.buildmed.hub\`.
- **Logs, caches and trust checkpoints:** in `%LOCALAPPDATA%\org.buildmed.hub\`.

## Products

### Library and product folders

A library is a folder that holds products. The default is `%ProgramFiles%\BuildMed\Library`. The player can add another library on any writable local NTFS drive (for example `D:\BuildMed Library`), and needs no admin for one the user can already write to. The UI calls it the **Library** everywhere. BuildMed products are simulators, not games, so "Games" isn't used.

```
<Library>\<ProductId>\
  receipt.json            product ID, canonical path, volume ID, active build, descriptor digest (untrusted)
  builds\<buildId>\       immutable, verified build trees
    .hub\                 signed evidence: release record, descriptor, root chain, key authorisation
  staging\                downloads for this product, on the same volume
```

- **Activating a build:** the engine verifies a complete build, then durably switches the active build in `receipt.json`. It holds a per-product lock (in `state\locks\`) while it does. Windows can't rename one folder over another, so builds are never swapped in place.
- **Old builds:** the previous build stays until the new one is committed and the old process has exited.
- **Disk space:** unchanged files are hard-linked from the old build (same NTFS volume), so free space only has to cover the files that changed, plus staging.
  - **No build file is ever modified in place,** because hard-linked files share their contents and security descriptor. Repair and update write a fresh file and replace the link.
  - **Copy fallback:** if a hard link fails (another file system, or the link limit), the engine copies instead, and the disk-space check covers that case.
- **Player data:** saves, config and logs live outside `builds\`, per user. MedSim's paths are settled before it ships.

### The Hub index

A machine-wide, versioned index in `state\index\index.json` lists every library and product. It is separate from the Windows Apps entry. If it's lost, the hub rebuilds it by finding `receipt.json` files in known libraries.

### Drives

- **Supported:** writable local NTFS drives in the Windows beta.
- **Missing drive:** the product shows as unavailable. The hub checks the volume ID when the drive returns.
- **Moving a product:** copy, verify, switch, then clean up.

### Uninstall

- **The choice:** the hub's uninstaller offers "Also remove installed BuildMed products", unchecked by default.
- **Product cleanup runs unelevated, waits, and proves it.** `RunAsUser` can't wait for a process or read its exit code: it closes the process handle at once. So the uninstaller uses a **first-party launch-and-wait sequence** built from NSIS's own `System::Call` (zlib), adding no new dependency:
  1. take the desktop shell's token and duplicate it;
  2. start `buildmed-hub.exe --remove-products` with `CreateProcessWithTokenW`, by absolute path from the protected install folder, with an explicit protected working directory, and **no `ShellExecuteW` fallback**;
  3. wait for it with `WaitForSingleObject`, and read `GetExitCodeProcess`;
  4. never do any of this in update mode.
- **What the cleanup command does:**
  - **It checks its own token first.** Under `TokenElevationTypeFull`, it deletes nothing and exits with a distinct code. The uninstaller then tells the player to remove products from inside the hub before uninstalling.
  - It treats the index, the receipts and the library paths as **untrusted**, and applies the reparse-point rule to every path component.
  - It deletes only product folders whose receipt matches signed evidence, and keeps player data. Anything inaccessible or ambiguous is left alone and listed.
  - **If every managed product was removed,** it also removes the index and lock files inside `state\index\` and `state\locks\`, which leaves `state\` empty.
  - **It removes the desktop user's own app data** (`%APPDATA%` and `%LOCALAPPDATA%\org.buildmed.hub\`) if the player ticked that. The template's built-in "Delete app data" option is turned off, because it would act on the elevating account's profile.
- **The elevated part never deletes recursively in a folder users can write to.** It removes only objects the installer owns:
  - the install folder;
  - the HKLM uninstall entry and shortcuts;
  - `%ProgramData%\BuildMed\Hub\trust\`, which users can't write;
  - **when products are removed too,** the `state\` subfolders, `state\`, the Library root and the parents (`%ProgramFiles%\BuildMed\`, `%ProgramData%\BuildMed\Hub\`, `%ProgramData%\BuildMed\`). Each goes with a non-recursive removal that fails if anything is left. Anything left stays and is listed.
- **Keeping products:** if the player keeps them, `state\` and the Library stay, so a reinstalled hub finds them again.

## Trust

- **Unsigned for now:** Smart App Control on Windows 11 can block the unsigned installer, updates or products, with no per-app override. Tester validation includes a clean Windows 11 PC with Smart App Control on.
- **Admin prompts:** every self-update shows the "Unknown publisher" UAC prompt until we're signed.
- **Later:** code signing is an open question for the owner (`docs/open-questions.md`). Once we sign, a privileged update service (like Steam's or Battle.net's) could remove the per-update prompt and make builds read-only. That needs its own ADR.

## History

- **2026-12-18, first version:**
  - per-user (`currentUser`) to `%LOCALAPPDATA%\Programs\BuildMed Hub`, with products in `%LOCALAPPDATA%\BuildMed\Games`;
  - no admin anywhere.
- **2026-12-18, the owner's change:** the owner asked whether admin install is the standard.
  - They were told that the big launchers install per-machine but rely on code signing and a privileged service to avoid repeated prompts.
  - They chose per-machine with admin now.
  - For products, they chose Program Files with a writable folder created by setup, and renamed "Games" to "Library".

## Rejected

- **Per-user install:** the first version, replaced by the owner's choice.
- **Products in Program Files with a UAC prompt for every install, update, repair and uninstall:** too many prompts.
- **A privileged update service now:** a system-level component that needs signing to be trusted. Revisit with code signing.
- **MSI:** Tauri's updater supports MSI too, but its WiX template has no one-page Riot-style setup. NSIS gives us that with a pinned custom template.
- **MSIX:** needs an admin step or a certificate import on each tester's PC, and it replaces our updater.
- **In-place patching of a running install:** Windows locks open files, including IoStore.
