# ADR 0004: Install layout on disk

- **Status:** accepted, 2026-12-18. **Revised the same day:** per-machine, replacing the first per-user version (see "History").
- **Decided by:** the owner (per-machine install to Program Files with admin; a Library folder under Program Files that the hub can write to; the folder name "Library", not "Games"; the uninstall choice). Layout details are set by the chief of staff.
- **Second opinion:** the first version had Codex GPT-6.2 Sol and GPT-6.3 Astra (on PR #1). This revision is reviewed by Codex GPT-6.3 Astra on its PR.

## The launcher

### Setup

- **Installer:** Tauri's NSIS bundler, with `installMode: perMachine` and `compression: zlib`. NSIS's LZMA is CPL-1.0, which isn't on the list.
- **Admin:** setup runs elevated. With Windows 11's default UAC settings, an administrator sees a consent prompt, and a standard user is asked for an administrator's credentials. While we're unsigned, the prompt says "Unknown publisher". The owner accepted this at setup and on every self-update.
- **Template:** a custom template provides:
  - the one-page Riot-style setup;
  - the default folder `%ProgramFiles%\BuildMed Hub`. A custom folder must be one that standard users can't write to, and it must lie outside every Library. Setup checks this and refuses otherwise, because the elevated uninstaller and updater run files from it;
  - "Advanced options" with the folder picker and the shortcuts.
- **Machine-wide folders:** setup creates them and grants write access (next section).
- **Uninstall entry:** written under `HKLM\...\Uninstall`, so the hub shows in Settings → Apps for every user.
- **Keeping the template safe:**
  - it is pinned to and diffed against Tauri's upstream template;
  - the bundle identifier and product name are kept;
  - downgrades are refused by both the installer and the updater.
- **The hub runs unelevated.**
  - Its manifest requests `asInvoker`.
  - The installer relaunches it as the desktop user (`nsis_tauri_utils::RunAsUser`) and checks the result. `RunAsUser` can fall back to an elevated `ShellExecuteW`, so a successful result doesn't prove the hub is unelevated. **The hub checks its own token at startup** (`TokenElevation`). If it's elevated, it shows "Restart BuildMed Hub from the Start menu" and does nothing else: no downloads, no writes to the Library, no product launches. If the relaunch fails, the installer's last page says the same.

### Self-update

The player is prompted: "Restart now / Later". The plugin then:
1. verifies the installer;
2. runs it with `/P /UPDATE /R /ARGS …` (`/R` makes the installer relaunch the hub);
3. exits.

The hub overrides the updater's `on_before_exit` hook, because the default one tears down windows and tray icons before the installer has even started. The hub hides its windows only after the installer process has launched. If launching fails, the old hub stays visible and usable. The pinned updater gives the same error for a declined UAC prompt and for other access-denied cases, so the message covers both: "The update didn't start: the administrator prompt was declined or blocked."

The installer asks for admin (UAC), finds the existing folder from the HKLM uninstall entry and writes the new files over the old ones. In update mode **it doesn't run the old uninstaller**. It then relaunches the hub unelevated. The custom template keeps this behaviour, and the installer explicitly removes files that a release drops. Tests cover:
- an update started from a standard user's session, including declining the UAC prompt (the hub keeps running the old version and says the update was cancelled);
- an update to a hub installed in a custom folder;
- a failure after the installer has started;
- a release that removes a file;
- a second Windows user starting the hub after another user updated it;
- **another Windows user running the hub during an update or uninstall.** Restart Manager can't close apps in other sessions. Before changing any file, the installer detects this, defers, says which user session must close the hub, and leaves the old install intact;
- a standard user installing with another account's administrator credentials (the hub must relaunch as the standard user, not the administrator).

### Hosting

Installer and updater files are published together in an immutable GitHub Release on this repo.

## Machine-wide folders

Setup runs elevated, so it creates these folders. It checks any folder that already exists before using it. Then it sets the ACLs with Windows' own `icacls`, so no extra dependency ships, and **fails setup if any ACL step fails**.

| Folder | Owner | Access | Holds |
|---|---|---|---|
| `%ProgramFiles%\BuildMed\` and `%ProgramData%\BuildMed\Hub\` (parents) | Administrators | Inheritance cut. Administrators and SYSTEM: Full; Users: read and traverse only | Nothing users write to directly, so the roots below can't be renamed away or replaced |
| `%ProgramFiles%\BuildMed\Library\` | Administrators | Inheritance cut. Administrators and SYSTEM: Full. Users (`*S-1-5-32-545`) on the root itself: read, traverse and create folders only (no delete, no change permissions). On descendants: inherit-only Modify `(OI)(CI)(IO)M` | The default product library |
| `%ProgramData%\BuildMed\Hub\state\` | Administrators | Same as the Library | The Hub index and per-product locks: operational data that is **not trusted** |
| `%ProgramData%\BuildMed\Hub\trust\` | Administrators | Users: **read only**; Administrators and SYSTEM: Full | The machine trust anchor: highest trusted root version, authorised epoch and highest accepted sequence per product, channel and platform |

No CREATOR OWNER grants. Tests create, replace and delete files as two different standard accounts, try to delete or rename the roots as a standard user (that must fail), and check the resulting ACLs.

### Who advances trust state

- **The machine trust anchor** (`trust\`) is written only by elevated code: the hub's installer, at setup and at every self-update. Every hub release embeds the newest root, epoch and product sequences known when it was built, and the installer raises the anchor to them. It never lowers it.
- **Per-user checkpoints** live in the user's own `%LOCALAPPDATA%\org.buildmed.hub\trust\`. Other standard users can't write there. The unelevated hub raises them every time it accepts a release record.
- **Ordering:** a position is the pair (epoch, sequence), compared epoch first. A newly authorised epoch starts its own sequence, so a sequence reset in a new epoch is accepted. Retired epochs are refused. The engine uses the higher of the anchor and the user's checkpoint.
- **The floor only gates accepting new metadata, not launching.** An installed build launches offline if its own signed evidence checks out (next section), even when a later hub update has raised the floor above it. Updating to that build would need new metadata above the floor; launching it doesn't.
- **Residual risk, documented:**
  - Between hub releases, a release record newer than the anchor is protected only by the checkpoint of the user who saw it, so another user's metadata could be rolled back on the shared machine.
  - A local user could also swap an older, genuinely signed build into the writable Library.
  - Neither can introduce unsigned code: the checks below still apply.

### What protects products in a writable Library

**Trade-off, accepted by the owner:** anything running as a standard user can change files in the Library, which is weaker protection than a normal Program Files folder. Steam's library makes the same trade. The engine treats everything in the Library and in `state\` as untrusted input. What makes up for it:

- **Authenticated descriptor:**
  - The receipt's descriptor digest is never trusted on its own.
  - **Each installed build keeps its own signed evidence:** the signed release record and the descriptor are stored next to it (`builds\<buildId>\.hub\`). They're signed, so it doesn't matter that the folder is writable. Every Windows user can launch offline without a per-user cache.
  - Before launch, the engine checks that record's signature against a trusted root and a non-retired epoch, then checks that the descriptor's digest matches it. Launching doesn't check the sequence floor (see "Who advances trust state").
- **Before every launch:**
  - The engine verifies **every loadable file** in the active build against the descriptor: `.exe`, `.dll`, plug-ins and any other file type the descriptor marks as loadable.
  - It also lists the build tree and **refuses to launch if any loadable file isn't in the descriptor**.
  - **Content files can hold code too:** Unreal's cooked containers (`.pak`, `.ucas`, `.utoc`) can contain Blueprint bytecode, so checking their size isn't enough. The descriptor marks each product's containers as either:
    - **`runtime-verified`:** the product enforces Unreal's own pak/IoStore signing at runtime (signed containers that are checked on load, with the product refusing unsigned or modified ones). The engine then checks only the container signature files and sizes before launch.
    - **otherwise:** the engine **fully hashes every container before every launch** (BLAKE3, in parallel). Launch takes longer, especially on hard drives.
  - **MedSim's launch contract** asks for `runtime-verified` containers. That's a request for the issue on medsim-unreal.
  - On any mismatch, the engine refuses to launch and offers Repair.
- **DLL search:**
  - The engine starts the product with its working directory set to the build root and a cleaned `PATH` (no Library folders in it).
  - It doesn't load any DLL from the Library itself.
  - Products are asked (in MedSim's launch contract) to use `SetDefaultDllDirectories` / safe DLL search.
- **Residual risk, documented:**
  - The files stay writable while the product runs, so a process running as another user could swap a file between the check and its use.
  - Fully closing that would need admin-owned, read-only builds, which means a privileged service. That's deferred until code signing (see "Trust"). For `runtime-verified` containers, the product's own load-time check also covers content that is swapped later.
  - This mainly matters on PCs shared by several Windows users.

Per-user data stays per user. These paths follow the app identifier `org.buildmed.hub`, which is Tauri's default:
- **Tester keys:** in the OS credential store.
- **Settings:** in `%APPDATA%\org.buildmed.hub\`.
- **Logs, caches and trust checkpoints:** in `%LOCALAPPDATA%\org.buildmed.hub\`.

## Products

### Library and product folders

A library is a folder that holds products. The default is `%ProgramFiles%\BuildMed\Library`. The player can add another library on any writable local NTFS drive (for example `D:\BuildMed Library`), and doesn't need admin for one the user can already write to. The UI calls it the **Library** everywhere. BuildMed products are simulators, not games, so "Games" isn't used.

```
<Library>\<ProductId>\
  receipt.json            product ID, canonical path, volume ID, active build, descriptor digest
  builds\<buildId>\...    immutable, verified build trees
  staging\                downloads for this product, on the same volume
```

- **Activating a build:** the launcher verifies a complete build, then durably switches the active build in `receipt.json` while holding a per-product lock (in `%ProgramData%\BuildMed\Hub\state\locks\`). Windows can't rename one folder over another, so builds are never swapped in place.
- **Old builds:** the previous build stays until the new one is committed and the old process has exited.
- **Disk space:** unchanged files are hard-linked from the old build (same NTFS volume), so free space only has to cover the files that changed, plus staging. Hard-linked files share their contents and security descriptor, so **no build file is ever modified in place**. Repair and update write a fresh file and replace the link. If a hard link fails (another file system, or the link limit), the engine falls back to copying, and the disk-space check covers that case.
- **Player data:** saves, config and logs live outside `builds\`, per user. MedSim's paths are settled before it ships.

### The Hub index

A machine-wide, versioned index in `%ProgramData%\BuildMed\Hub\state\` lists every library and product. It is separate from the Windows Apps entry. If it's lost, the launcher rebuilds it by finding `receipt.json` files in known libraries.

### Drives

- **Supported:** writable local NTFS drives in the Windows beta.
- **Missing drive:** the product shows as unavailable, and the launcher checks the volume ID when the drive returns.
- **Moving a product:** copy, verify, switch, then clean up.

### Uninstall

- **The choice:** the hub's uninstaller offers "Also remove installed BuildMed products", unchecked by default.
- **Product cleanup runs unelevated, and only if it can prove it.** The elevated uninstaller starts `buildmed-hub.exe --remove-products` as the desktop user (`RunAsUser`), by absolute path, from the protected install folder, with a protected working directory. It never runs this command in update mode.
  - **The command checks its own token first.** If it's elevated (for example after `RunAsUser` fell back to `ShellExecuteW`), it deletes nothing, exits with a distinct code, and the uninstaller tells the player to remove products from inside the hub before uninstalling.
  - **The uninstaller waits for the command to finish** and reads its exit code before it removes anything itself.
  - The command treats the index, the receipts and the library paths as **untrusted**.
  - It checks every library root and every path component **without following reparse points** (junctions, symlinks), whether the reparse point is inside or above a product folder.
  - It deletes only product folders whose receipt matches signed metadata, and keeps player data. Anything inaccessible or ambiguous is left alone and listed.
- **The elevated part never deletes recursively in a writable folder.** It removes only objects the installer owns:
  - the install folder;
  - the HKLM uninstall entry and shortcuts;
  - `%ProgramData%\BuildMed\Hub\trust\`, which users can't write;
  - when products are removed too: the empty `state\` and Library roots, with a non-recursive directory removal that fails if anything is left. Anything left in them stays and is listed.
- **Keeping products:** if the player keeps them, `state\` and the Library stay, so a reinstalled hub finds them again.

## Trust

- **Unsigned for now:** Smart App Control on Windows 11 can block the unsigned installer, updates or products, with no per-app override. Tester validation includes a clean Windows 11 PC with Smart App Control on.
- **Admin prompts:** every self-update shows the yellow "Unknown publisher" UAC prompt until we're signed.
- **Later:** code signing is an open question for the owner (`docs/open-questions.md`). Once we sign, a privileged update service (like Steam's or Battle.net's) could remove the per-update prompt. That needs its own ADR.

## History

- **2026-12-18, first version:**
  - per-user (`currentUser`) to `%LOCALAPPDATA%\Programs\BuildMed Hub`, with products in `%LOCALAPPDATA%\BuildMed\Games`;
  - no admin anywhere.
- **2026-12-18, the owner's change:** the owner asked whether admin install is the standard.
  - They were told that the big launchers install per-machine, but rely on code signing and a privileged service to avoid repeated prompts.
  - They chose per-machine with admin now.
  - For products, they chose Program Files with a writable folder created by setup, and renamed "Games" to "Library".

## Rejected

- **Per-user install:** the first version, replaced by the owner's choice.
- **Products in Program Files with a UAC prompt for every install, update, repair and uninstall:** too many prompts.
- **A privileged update service now:** a system-level component that needs signing to be trusted. Revisit with code signing.
- **MSI:** Windows Installer can install per-machine too, but Tauri's MSI only builds on Windows. NSIS gives the one-page setup and Tauri's updater flow.
- **MSIX:** needs an admin step or a certificate import on each tester's PC, and it replaces our updater.
- **In-place patching of a running install:** Windows locks open files, including IoStore.
