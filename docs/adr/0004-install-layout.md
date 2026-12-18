# ADR 0004: Install layout on disk

- **Status:** accepted, 2026-12-18. **Revised the same day:** per-machine, replacing the first per-user version (see "History").
- **Decided by:** the owner (per-machine install to Program Files with admin; a Library folder under Program Files that the hub can write to; the folder name "Library", not "Games"; the uninstall choice). Layout details are set by the chief of staff.
- **Second opinion:** the first version had Codex GPT-6.2 Sol and GPT-6.3 Astra (on PR #1). This revision is reviewed by Codex GPT-6.3 Astra on its PR.

## The launcher

### Setup

- **Installer:** Tauri's NSIS bundler, with `installMode: perMachine` and `compression: zlib`. NSIS's LZMA is CPL-1.0, which isn't on the list.
- **Admin:** setup runs elevated. One UAC prompt appears when it starts. While we're unsigned, Windows shows it as "Unknown publisher". The owner accepted this, and accepted the same prompt on every self-update.
- **Template:** a custom template provides:
  - the one-page Riot-style setup;
  - the default folder `%ProgramFiles%\BuildMed Hub`;
  - "Advanced options" with the folder picker and the shortcuts.
- **Machine-wide folders:** setup creates them and grants write access (next section).
- **Uninstall entry:** written under `HKLM\...\Uninstall`, so the hub shows in Settings → Apps for every user.
- **Keeping the template safe:**
  - it is pinned to and diffed against Tauri's upstream template;
  - the bundle identifier and product name are kept;
  - downgrades are refused by both the installer and the updater.
- **The hub runs unelevated.** The installer relaunches it as the normal user (`nsis_tauri_utils::RunAsUser`). The hub never asks for admin day to day.

### Self-update

The player is prompted: "Restart now / Later". The plugin then:
1. verifies the installer;
2. runs it with `/P /UPDATE /R /ARGS …` (`/R` makes the installer relaunch the hub);
3. exits.

The installer asks for admin (UAC), finds the existing folder from the HKLM uninstall entry and writes the new files over the old ones. In update mode **it doesn't run the old uninstaller**. It then relaunches the hub unelevated. The custom template keeps this behaviour, and the installer explicitly removes files that a release drops. Tests cover:
- an update started from a standard user's session, including declining the UAC prompt (the hub keeps running the old version and says the update was cancelled);
- an update to a hub installed in a custom folder;
- a failure after the installer has started;
- a release that removes a file;
- a second Windows user starting the hub after another user updated it.

### Hosting

Installer and updater files are published together in an immutable GitHub Release on this repo.

## Machine-wide folders

Setup runs elevated, so it creates these folders. It grants the built-in **Users** group *Modify* on each (inherited by children). The hub, running unelevated, can then install, update, repair and remove products with no more prompts.

| Folder | Holds |
|---|---|
| `%ProgramFiles%\BuildMed\Library\` | The default product library |
| `%ProgramData%\BuildMed\Hub\` | The Hub index, per-product locks, and the client trust state from ADR 0003 (highest trusted root version, authorised epoch, highest accepted sequence) |

**Trade-off, accepted by the owner:** anything running as a standard user can change files in these folders. That protection is weaker than a normal Program Files folder. Steam's library makes the same trade. What makes up for it:
- **Before every launch:** the engine hashes the product's entry executable and the modules next to it, then checks them against the signed descriptor. If they don't match, it refuses to launch and offers Repair.
- **On every repair and after every update:** a full verify of all files.
- **Trust state:** stored in `%ProgramData%`, so another user can't reset it. Also, the engine refuses a trust state older than the root version embedded in the hub.

Writable shared folders are a known way for one user to plant files that another runs. The hub never runs or loads code from these folders, except a product the engine has verified against signed metadata just before launch.

Per-user data stays per user:
- **Tester keys:** in the OS credential store.
- **Settings:** in `%APPDATA%\BuildMed\Hub\`.
- **Logs and caches:** in `%LOCALAPPDATA%\BuildMed\Hub\`.

## Products

### Library and product folders

A library is a folder that holds products. The default is `%ProgramFiles%\BuildMed\Library`. The player can add another library on any writable local NTFS drive (for example `D:\BuildMed Library`), and doesn't need admin for one the user can already write to. The UI calls it the **Library** everywhere. BuildMed products are simulators, not games, so "Games" isn't used.

```
<Library>\<ProductId>\
  receipt.json            product ID, canonical path, volume ID, active build, descriptor digest
  builds\<buildId>\...    immutable, verified build trees
  staging\                downloads for this product, on the same volume
```

- **Activating a build:** the launcher verifies a complete build, then durably switches the active build in `receipt.json` while holding a per-product lock (in `%ProgramData%\BuildMed\Hub\locks\`). Windows can't rename one folder over another, so builds are never swapped in place.
- **Old builds:** the previous build stays until the new one is committed and the old process has exited.
- **Disk space:** unchanged files are hard-linked from the old build (same NTFS volume), so free space only has to cover the files that changed, plus staging. Hard-linked files share their contents and security descriptor, so **no build file is ever modified in place**. Repair and update write a fresh file and replace the link. If a hard link fails (another file system, or the link limit), the engine falls back to copying, and the disk-space check covers that case.
- **Player data:** saves, config and logs live outside `builds\`, per user. MedSim's paths are settled before it ships.

### The Hub index

A machine-wide, versioned index in `%ProgramData%\BuildMed\Hub\` lists every library and product. It is separate from the Windows Apps entry. If it's lost, the launcher rebuilds it by finding `receipt.json` files in known libraries.

### Drives

- **Supported:** writable local NTFS drives in the Windows beta.
- **Missing drive:** the product shows as unavailable, and the launcher checks the volume ID when the drive returns.
- **Moving a product:** copy, verify, switch, then clean up.

### Uninstall

- **The choice:** the hub's uninstaller (elevated) offers "Also remove installed BuildMed products", unchecked by default.
- **How removal works:** NSIS calls a headless engine command before removing the hub, and never in update mode. That command deletes only verified, managed product folders and keeps player data.
- **Keeping products:** if the player keeps them, `%ProgramData%\BuildMed\Hub\` and the Library stay, so a reinstalled hub finds them again.
- **Removing products too:** the uninstaller also removes `%ProgramData%\BuildMed\Hub\` and the Library folder (if it's empty).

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
