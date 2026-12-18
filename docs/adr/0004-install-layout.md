# ADR 0004: Install layout on disk

- **Status:** accepted, 2026-12-18, by the owner's call after three council rounds (two of three seats passed). The findings still open are tracked in issue #40, and each must be settled before the work it affects ships. **Revised the same day:** per-machine, replacing the first per-user version (see "History").
- **Decided by:** the owner (per-machine install to Program Files with admin; a Library folder under Program Files that the hub can write to; the folder name "Library", not "Games"; the uninstall choice). Layout details are set by the chief of staff.
- **Second opinion:**
  - The first version had Codex GPT-6.2 Sol and GPT-6.3 Astra (on PR #1).
  - This revision had two GPT-6.3 Astra rounds, then the council (Astra, OpenCode Claude Opus 5.5, Antigravity Gemini) on PR #33.

## Common rules

These apply to every section below.

### Elevation check (`IsElevated`)

The engine reads `TokenElevation.TokenIsElevated` and `TokenElevationType` together. If either query fails, it treats the token as elevated (fail closed).

| `TokenIsElevated` | `TokenElevationType` | Meaning | The hub | The cleanup commands |
|---|---|---|---|---|
| 0 | `Limited` or `Default` | Normal: a split-token admin running unelevated, or a standard user | runs | run |
| 1 | `Full` | A split-token admin who elevated | shows "Restart BuildMed Hub from the Start menu" and does nothing else: no downloads, no Library writes, no product launches | refuse |
| 1 | `Default` | UAC is off, or this is the built-in Administrator account: always elevated, so restarting wouldn't help | shows a one-time warning ("Windows is set to run apps as administrator") and carries on | refuse |

### Safe path handling

**Reparse points:** for every filesystem operation (install, update, repair, launch, move, remove, setup and uninstall), the engine and the installer refuse any reparse point (junction, symlink, mount point) in any component of the path. That covers the whole path from the **volume root** to the target, including a custom Library's own parents.

**Handle-based traversal:** checks are made on open handles, never re-resolved by name, so another user can't swap a folder for a junction between check and use:
1. Each component is opened with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS` (or `NtCreateFile` with `OBJ_DONT_REPARSE`) and checked through that handle.
2. Children are opened relative to the parent handle.
3. Recursive deletion uses Rust's `std::fs::remove_dir_all` (1.58.1 or later, which is handle-based after CVE-2022-21658) or the same technique.

**Owners:**
- **OS-managed roots** may keep the owner Windows gives them: drive roots, `%ProgramFiles%` and `%ProgramData%` may be owned by TrustedInstaller, SYSTEM or Administrators.
- **Everything BuildMed creates** must be owned by Administrators or SYSTEM.

**Writing protected files:** they're always written as a new temporary file (`CREATE_NEW`) in the same folder, then renamed into place with `MoveFileEx(MOVEFILE_REPLACE_EXISTING)`. An existing protected file is never opened for writing.

## The launcher

### Setup

- **Installer:** Tauri's NSIS bundler, with `installMode: perMachine` and `compression: zlib`. NSIS's LZMA is CPL-1.0, which isn't on the list.
- **Admin:** setup runs elevated. With Windows 11's default UAC settings, an administrator sees a consent prompt, and a standard user is asked for an administrator's credentials. While we're unsigned, the prompt says "Unknown publisher". The owner accepted this at setup and on every self-update.
- **Template:** a custom template provides:
  - the one-page Riot-style setup;
  - the default folder `%ProgramFiles%\BuildMed Hub`;
  - "Advanced options" with the folder picker and the shortcuts.
- **Custom install folder:** the elevated uninstaller and updater run files from it, so setup checks effective access for a standard-user token (Users, Authenticated Users, Everyone, INTERACTIVE) with `AuthzAccessCheck`. It doesn't just look for the Users SID. Setup refuses the folder unless:
  - **the drive root is skipped**, because Windows lets users create folders there;
  - **every existing folder below the drive root** isn't a reparse point and has an allowed owner (see "Owners");
  - **each parent** gives standard users no `FILE_DELETE_CHILD`, `WRITE_DAC` or `WRITE_OWNER`, and no `DELETE`, `WRITE_DAC` or `WRITE_OWNER` on the next folder down, so they can't rename or replace anything below it;
  - **the install folder itself** gives standard users no write or create rights;
  - **the folder isn't inside a Library.**

  Setup creates any missing folders with inheritance cut, and gives write access to Administrators and SYSTEM only.
- **Machine-wide folders:** setup creates them and sets their permissions (see "Machine-wide folders").
- **Uninstall entry:** written under `HKLM\...\Uninstall`, so the hub shows in Settings → Apps for every user.
- **Keeping the template safe:**
  - it is pinned to and diffed against Tauri's upstream template;
  - the bundle identifier and product name are kept;
  - downgrades are refused by both the installer and the updater.

### The hub runs unelevated

- **Manifest:** requests `asInvoker`.
- **Relaunch after setup or update:** the installer uses `nsis_tauri_utils::RunAsUser`, a fire-and-forget launch with the desktop shell's token, and checks its return value. If the relaunch fails, the installer shows "Start BuildMed Hub from the Start menu":
  - **at interactive setup:** on the finish page;
  - **in passive update mode:** in a message box, because that mode skips the finish page.
- **At startup:** the hub applies the elevation check (see "Elevation check").

### Self-update

The player is prompted: "Restart now / Later". After "Restart now":
1. The engine stops its work and releases its product locks, then calls the updater's `install()`.
2. The plugin verifies the installer, runs the `on_before_exit` hook, and starts the installer through `ShellExecuteW` with `/P /UPDATE /R /ARGS …`. `/R` makes the installer relaunch the hub.
3. **If the launch succeeds,** the plugin calls `std::process::exit(0)` at once. Nothing in the hub runs after that, so no tray icon is left behind (the hub has none).
4. **If the launch fails,** `install()` returns an error, and the hub stays visible and usable.

The hub sets `on_before_exit` to a no-op, because the default one tears down windows before the installer has even started.

**One message for two failures:** the pinned updater gives the same error for a declined UAC prompt and for other access-denied cases. So the hub shows "The update didn't start: the administrator prompt was declined or blocked."

The installer then:
- finds the existing folder from the HKLM uninstall entry;
- in update mode, **doesn't run the old uninstaller**: it writes the new files over the old ones, and explicitly removes files that a release drops;
- relaunches the hub unelevated.

**If another Windows user's session is running the hub,** Restart Manager can't close apps in other sessions. Before changing any file, the installer detects this and:
- defers the update, and says which session must close the hub;
- **relaunches the old hub** for the current user, since it has already exited;
- leaves the old install intact.

Tests cover:
- **a standard user's session, declining the UAC prompt:** the hub stays usable and shows "declined or blocked";
- **a custom install folder:** updating a hub that isn't in the default folder;
- **a failure** after the installer has started;
- **a release that removes a file;**
- **a second Windows user** starting the hub after another user updated it;
- **another Windows user running the hub** during an update or uninstall;
- **another account's admin credentials:** a standard user installs with them, and the hub must relaunch as the standard user;
- **UAC off or the built-in Administrator:** the hub shows the warning and works, and the cleanup commands refuse.

### Hosting

Installer and updater files are published together in an immutable GitHub Release on this repo.

## Machine-wide folders

Setup runs elevated and builds these folders from the top down, applying "Safe path handling" to each path component. Every BuildMed folder that already exists (`%ProgramData%\BuildMed\`, `Hub\`, `state\`, `state\index\`, `state\locks\`, `trust\`, `%ProgramFiles%\BuildMed\`, `Library\`) must:
- not be a reparse point;
- be owned by Administrators or SYSTEM;
- carry no unexpected explicit grants.

Otherwise **setup stops** and names the folder. A typical cause is a standard user who created `%ProgramData%\BuildMed\` before setup ran. The same check runs on reinstall and on every update.

Setup then sets permissions with Windows' own `icacls`, so no extra dependency ships:
- `/L` acts on the link itself;
- `/T` and `/reset` are never used on `state\` or the Library.

**After setting permissions, setup checks again:**
- it reads the resulting ACLs back;
- it lists the children of every protected folder (the parents and `trust\`). Each child must be owned by Administrators or SYSTEM, must not be a reparse point, and must have a hard-link count of 1. That catches anything planted in the moment between creating a folder and protecting it.

**If any ACL step or check fails, setup fails.**

| Folder | Owner | Access | Holds |
|---|---|---|---|
| `%ProgramFiles%\BuildMed\`, `%ProgramData%\BuildMed\`, `%ProgramData%\BuildMed\Hub\` | Administrators | Inheritance cut. Administrators and SYSTEM: Full. Users: read and traverse only | Nothing users write to, so nothing below can be renamed away or replaced |
| `%ProgramFiles%\BuildMed\Library\` | Administrators | Inheritance cut. Administrators and SYSTEM: Full. **On the root itself,** Users (`*S-1-5-32-545`) can read, traverse and create folders only (no delete, no change permissions). **On descendants:** Users get inherit-only Modify `(OI)(CI)(IO)M`, and `OWNER RIGHTS` (`*S-1-3-4`) gets inherit-only Modify, which takes away a creator's implicit right to change permissions | The default product library |
| `%ProgramData%\BuildMed\Hub\state\` | Administrators | Same as the Library. Setup also creates `state\index\` and `state\locks\`, so the hub writes only inside those subfolders | Untrusted operational data: the Hub index (`state\index\index.json`, replaced atomically inside `index\`) and per-product locks |
| `%ProgramData%\BuildMed\Hub\trust\` | Administrators | Inheritance cut. Users: **read only**. Administrators and SYSTEM: Full | The machine trust anchor (next section) |

There are no CREATOR OWNER grants.

**What OWNER RIGHTS can't prevent:** a user who can create a folder in the Library or in `state\` can still give it their own protected permissions *when they create it*. Inherited permissions don't apply then, so other users may be locked out of that folder. The ADR doesn't promise this can't happen. Instead:
- **the hub detects it** and reports the product as "inaccessible: needs an administrator to reset permissions", rather than failing silently;
- **"Reset permissions"** (under Repair) runs `buildmed-hub.exe --reset-permissions <ProductId>` elevated, by absolute path from the protected install folder, after a UAC prompt. Using handle-based traversal, it makes Administrators the owner of that one product folder only, then re-applies the inherited permissions;
- **the uninstaller** lists any folders it couldn't remove for this reason.

Tests, run as two standard accounts:
- create, replace and delete files;
- try to delete or rename each root and parent (must fail);
- have one user lock a product folder at creation: the other user's hub reports it, and "Reset permissions" fixes it;
- pre-create `%ProgramData%\BuildMed\` as a standard user before setup: setup must stop;
- plant a file or a hard link in `trust\` while setup is running: setup must stop;
- check the resulting ACLs.

### Who advances trust state

**What the hub knows about roots:**
- **Embedded:** every hub release embeds the **full root history**: the hash of every root version so far, plus the newest root itself.
- **Machine anchor** (`trust\`): written only by elevated code, meaning the hub's installer at setup and at every self-update. It holds:
  - the **newest signed root**, as its bytes;
  - the authorised epochs, and the **revoked epochs** listed by that root;
  - the highest accepted position for each product, channel and platform.

  The installer raises it from the values embedded in the release and never lowers it, writing with the rule in "Writing protected files".
- **Per-user checkpoints** (`%LOCALAPPDATA%\org.buildmed.hub\trust\`) hold the same fields. Other standard users can't write there, and the unelevated hub raises them every time it accepts newer metadata.

**Rules:**
- **Newest wins:** the engine uses the newest root and the highest positions among three sources: the embedded values, the anchor and the user's checkpoint.
- **Revocations add up:** the revoked-epoch set is the **union** across all three sources.
- **Missing bytes:** if the anchor names a root version whose signed bytes aren't present, the engine refuses to accept metadata or launch until the hub is repaired or updated.
- **Root version:** it only goes up.
- **Release position:** the pair (epoch, sequence), compared epoch first. A newly authorised epoch starts its own sequence, so a sequence reset in a new epoch is accepted.
- **Accepting metadata:** a record **at** the current position is accepted (a fresh install, or a repair of the current release). A lower position is refused, and a newer release must have a higher position.
- **Accepting new metadata is gated by the floor; launching is not.** An installed build launches offline if its evidence checks out (next section), even when:
  - a later hub update has raised the floor above it;
  - its root or record has expired;
  - its epoch was **retired by normal rotation**.
- **Revoked epochs:** an epoch revoked because its key leaked doesn't launch, wherever the revocation is known locally. The hub offers to update or repair instead.

**Residual risk, documented:**
- Between hub releases, a release record newer than the anchor is protected only by the checkpoint of the user who saw it, so another user's metadata could be rolled back on a shared machine.
- A revocation that only one user's hub has seen doesn't protect other users until the next hub update raises the anchor.
- A local user could swap an older, genuinely signed build into the writable Library.
- None of these can introduce unsigned code.

### What protects products in a writable Library

**Trade-off, accepted by the owner:** anything running as a standard user can change files in the Library, which is weaker protection than a normal Program Files folder. Steam's library makes the same trade. The engine treats everything in the Library and in `state\` as untrusted input, and applies "Safe path handling" to all of it.

**Signed evidence that works offline:** each installed build keeps everything needed to verify it with no network, in the reserved folder `builds\<buildId>\.hub\` (ADR 0002). Only these files may be there:
- `release.json` and `release.sig` (the signed release record);
- `descriptor.json` (the build descriptor);
- `roots\<version>.json` and `.sig` (the root chain);
- `key-auth.json` and `.sig` (the release key's authorisation).

Anything else under `.hub\` blocks the launch. Every Windows user can launch offline without a per-user cache.

**Before every launch:**
1. **Authenticate the descriptor.** The receipt's descriptor digest is never trusted on its own. The engine:
   - matches the build's root chain against the embedded root history by hash. It accepts a chain that ends at any known root version, older or newer, without walking backwards from the embedded root;
   - checks the release key's authorisation and the record's signature;
   - refuses the build if its epoch is in the revoked set;
   - checks that the descriptor's digest matches the record.

   Expiry and the position floor are ignored for launching.
2. **Refuse extra files.** The engine lists `builds\<buildId>\` and refuses to launch if any file isn't in the descriptor, or isn't one of the allowed `.hub\` evidence files. Player data lives outside `builds\`, so a build tree has no legitimate extra files.
3. **Hash everything, with a short, explicit exception list.** Before every launch, the engine fully hashes (BLAKE3, in parallel) **every file in the descriptor except those marked `size-only`**. The descriptor may mark a file `size-only` only if it is:
   - a `.ucas`, when the descriptor declares `iostore-runtime-verified`;
   - or declared large media (`.bk2`, `.mp4`, `.wem` and the like).

   So code, `.pak`, `.sig`, `.utoc`, `.ini`, `.uplugin`, `.uproject` and manifests are always hashed. Unreal's pak chunk hashes are CRC32, which isn't cryptographic, and a missing `.sig` only logs a warning by default.

   `iostore-runtime-verified` means the product ships signed IoStore containers (signatures in the `.utoc`, per-block SHA-1) and fails closed on any signature error. `size-only` files are fully hashed on repair, after every update and in a weekly background verify.
4. **On any mismatch,** the engine refuses to launch and offers Repair.

**MedSim's launch contract** (a request for the issue on medsim-unreal):
- signed IoStore containers;
- fatal handlers bound to `PakChunkSignatureCheckFailed` and `PakPrincipalSignatureTableCheckFailure`;
- safe DLL search (`SetDefaultDllDirectories`).

Until MedSim shows that it fails closed, its descriptor doesn't declare `iostore-runtime-verified`.

**DLL search:**
- The engine starts the product with its working directory set to the build root and a cleaned `PATH` (no Library folders in it).
- It doesn't load any DLL from the Library itself.

**Residual risk, documented:**
- The files stay writable while the product runs, so a process running as another user could swap a file between the check and its use.
- Fully closing that would need admin-owned, read-only builds, which means a privileged service. That's deferred until code signing (see "Trust").
- The product still checks `iostore-runtime-verified` containers itself when it loads them.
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
    .hub\                 reserved: signed evidence only (see above)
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

The hub's uninstaller offers two choices, both unchecked by default:
- "Also remove installed BuildMed products";
- "Delete my BuildMed Hub settings and logs".

**Cleanup runs unelevated, waits, and proves it.** If either box is ticked, the elevated uninstaller runs the cleanup command as the desktop user. `RunAsUser` can't wait for a process or read its exit code, so the uninstaller uses a **first-party launch-and-wait sequence** built from NSIS's own `System::Call` (zlib), which adds no new dependency:
1. Enable `SeImpersonatePrivilege` (`AdjustTokenPrivileges`).
2. Get the desktop shell (`GetShellWindow`), and duplicate its token (`DuplicateTokenEx`). **If there's no shell window** (no Explorer running), skip cleanup, remove nothing, and list the products and data that were left.
3. Build the user's environment with `CreateEnvironmentBlock` for that token.
4. Start `buildmed-hub.exe` with `CreateProcessWithTokenW`. Pass `--remove-products`, `--delete-app-data` or both, and use the absolute path from the protected install folder, an explicit protected working directory and that environment. There is **no `ShellExecuteW` fallback**.
5. Wait with `WaitForSingleObject`, and read `GetExitCodeProcess`.
6. Never run this in update mode.

**What the cleanup command does:**
- **It applies the elevation check first.** If it's elevated, it does nothing and exits with a distinct code. The uninstaller then tells the player to remove products from inside the hub before uninstalling.
- **It treats the index, the receipts and the library paths as untrusted,** and uses "Safe path handling" throughout.
- **`--remove-products`:**
  - deletes only product folders whose receipt matches signed evidence, and keeps player data;
  - leaves anything inaccessible or ambiguous alone, and lists it;
  - if every managed product was removed, also removes the files inside `state\index\` and `state\locks\`, leaving both folders empty.
- **`--delete-app-data`:**
  - removes the desktop user's `%APPDATA%\org.buildmed.hub\` and `%LOCALAPPDATA%\org.buildmed.hub\`, found with `SHGetKnownFolderPath` for its own token, not from environment variables;
  - **other Windows users' app data stays behind,** and the uninstaller says so.
- **The template's built-in app-data deletion is turned off,** because it acts on the elevating account's profile. The elevated uninstaller keeps only its HKLM registry cleanup.

**The elevated part never deletes recursively in a folder users can write to.** It removes only objects the installer owns:
- the install folder;
- the HKLM uninstall entry and shortcuts;
- `%ProgramData%\BuildMed\Hub\trust\`, which users can't write;
- **when products are removed too:** `state\index\` and `state\locks\`, then `state\`, the Library root and the parents (`%ProgramFiles%\BuildMed\`, `%ProgramData%\BuildMed\Hub\`, `%ProgramData%\BuildMed\`). Each goes with a non-recursive removal that fails if anything is left, and anything left stays and is listed.

**Keeping products:** if the player keeps them, `state\` and the Library stay, so a reinstalled hub finds them again.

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
