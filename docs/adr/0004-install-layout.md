# ADR 0004: Install layout on disk

- **Status:** accepted, 2026-12-18
- **Decided by:** the owner (per-user one-click setup, default folders, uninstall choice). Layout details set by the chief of staff from the second opinion.
- **Second opinion:** Codex GPT-6.2 Sol, high: agree with changes

## The launcher

### Setup

- **Installer:** Tauri's NSIS bundler, with `installMode: currentUser` and `compression: zlib`. NSIS's LZMA is CPL-1.0, which isn't on the list.
- **Template:** a custom template provides:
  - the one-page Riot-style setup;
  - the default folder `%LOCALAPPDATA%\Programs\BuildMed Hub` (Tauri's default is `%LOCALAPPDATA%\BuildMed Hub`);
  - "Advanced options" with the folder picker and the shortcuts.
- **Keeping the template safe:**
  - it is pinned to and diffed against Tauri's upstream template;
  - the bundle identifier, product name and the existing HKCU uninstall entry are kept;
  - downgrades are refused by both the installer and the updater.

### Self-update

The player is prompted: "Restart now / Later". The plugin then:
1. verifies the installer;
2. runs it with `/P /UPDATE /R /ARGS …` (`/R` makes the installer relaunch the hub);
3. exits.

The installer finds the existing folder from the uninstall entry. In update mode it **doesn't run the old uninstaller**: it writes the new files over the old ones, then relaunches. The custom template keeps that behaviour, and the installer removes files that a release drops explicitly. Tests cover:
- an update from a custom folder, as a standard user;
- a failure after the installer has started;
- a release that removes a file.

### Hosting

Installer and updater files are published together in an immutable GitHub Release on this repo.

## Products

### Library and product folders

A product library is a folder the player picks. The default is `%LOCALAPPDATA%\BuildMed\Games`. Each product gets its own subfolder:

```
<Library>\<ProductId>\
  receipt.json            product ID, canonical path, volume ID, active build, descriptor digest
  builds\<buildId>\...    immutable, verified build trees
  staging\                downloads for this product, on the same volume
```

- **Activating a build:** the launcher verifies a complete build, then durably switches the active build in `receipt.json` while holding a per-product lock. Windows can't rename one folder over another, so builds are never swapped in place.
- **Old builds:** the previous build stays until the new one is committed and the old process has exited.
- **Disk space:** unchanged files are hard-linked from the old build (same NTFS volume), so free space only has to cover the files that changed, plus staging. Hard-linked files share their contents and security descriptor, so **no build file is ever modified in place**. Repair and update write a fresh file and replace the link. If a hard link fails (another file system, or the link limit), the engine falls back to copying, and the disk-space check covers that case.
- **Player data:** saves, config and logs live outside `builds\`. MedSim's paths are settled before it ships.

### The Hub index

A per-user, versioned index in `%LOCALAPPDATA%\BuildMed\Hub\` lists every library and product. It is separate from the Windows Apps entry. If it's lost, the launcher rebuilds it by finding `receipt.json` files in known libraries.

### Drives

- **Supported:** writable local NTFS drives in the Windows beta.
- **Missing drive:** the product shows as unavailable, and the launcher checks the volume ID when the drive returns.
- **Moving a product:** copy, verify, switch, then clean up.

### Uninstall

- **The choice:** the hub's uninstaller offers "Also remove installed BuildMed products", unchecked by default.
- **How removal works:** NSIS calls a headless engine command before removing the hub, and never in update mode. That command deletes only verified, managed product folders and keeps player data.
- **Keeping products:** if the player keeps them, the index stays, so a reinstalled hub finds them again.

## Trust

- **Unsigned for now:** Smart App Control on Windows 11 can block the unsigned installer, updates or products, with no per-app override. Tester validation includes a clean Windows 11 PC with Smart App Control on.
- **Later:** code signing is an open question for the owner (`docs/open-questions.md`).

## Rejected

- **perMachine / Program Files:** asks for admin on every self-update.
- **MSI:** Windows Installer can install per user, but Tauri's WiX template is fixed to per-machine, so every update would ask for admin.
- **MSIX:** needs an admin step or a certificate import on each tester's PC, and it replaces our updater.
- **In-place patching of a running install:** Windows locks open files, including IoStore.
