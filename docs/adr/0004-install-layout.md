# ADR 0004: Install layout on disk

- **Status:** accepted, 2026-12-18, by the owner's call after three council rounds (two of three seats passed). The findings still open then were settled in this text by #40 (2026-12-18). **Revised the same day:** per-machine, replacing the first per-user version (see "History").
- **Decided by:** the owner (per-machine install to Program Files with admin; a Library folder under Program Files that the hub can write to; the folder name "Library", not "Games"; the uninstall choice). Layout details are set by the chief of staff.
- **Second opinion:**
  - The first version had Codex GPT-6.2 Sol and GPT-6.3 Astra (on PR #1).
  - This revision had two GPT-6.3 Astra rounds, then the council (Astra, OpenCode Claude Opus 5.5, Antigravity Gemini) on PR #33.

## Common rules

These apply to every section below.

### Elevation check (`IsElevated`)

The engine reads `TokenElevation.TokenIsElevated` and `TokenElevationType` together. If the token can't be opened, either query fails, or the two answers match none of the first three rows (for example `0` with `Full`, `1` with `Limited`, or an unknown type), the result is the last row, "query failed": the hub and the cleanup commands treat it as elevated (fail closed), and `--reset-permissions` refuses.

| `TokenIsElevated` | `TokenElevationType` | Meaning | The hub | The cleanup commands | `--reset-permissions` |
|---|---|---|---|---|---|
| 0 | `Limited` or `Default` | Normal: a split-token admin running unelevated, or a standard user | runs | run | refuses |
| 1 | `Full` | A split-token admin who elevated | shows "Restart BuildMed Hub from the Start menu" and does nothing else: no downloads, no Library writes, no product launches | refuse | runs |
| 1 | `Default` | UAC is off, or this is the built-in Administrator account: always elevated, so restarting wouldn't help | shows a one-time warning ("Windows is set to run apps as administrator") and carries on | refuse | runs |
| query failed | | Unknown | as `Full` | refuse | refuses |

**`--reset-permissions` is the only exception** to the refusal to run elevated ("Reset permissions"). It needs elevation, so it is the one command that runs on the elevated rows and refuses on the others, including a failed query. It is headless: it creates no window, starts no webview, opens no network connection and launches nothing, and it exits when its one job is done. No other argument or mode of `buildmed-hub.exe` is exempt.

**Headless commands are handled first.** `main()` recognises `--reset-permissions` and the cleanup commands (`--remove-products`, `--delete-app-data`) before it builds Tauri or starts any plugin, so the single-instance plugin can't forward them to a running hub and report a false success. Their exit code is the command's own result. They read no settings from the running account's `%APPDATA%`.

### Safe path handling

**Where these rules apply:** to paths under the hub's install folder, `%ProgramData%\BuildMed\`, the default Library (`%ProgramFiles%\BuildMed\`) and every custom Library, covering every filesystem operation on them (install, update, repair, launch, move, remove, setup, uninstall and Reset permissions). They don't apply to the per-user folders found with `SHGetKnownFolderPath` (`%APPDATA%`, `%LOCALAPPDATA%`), which an administrator may legitimately redirect to another drive or a network share. Below such a folder, inside `org.buildmed.hub\`, the rules apply again, with traversal starting at a handle to the resolved known folder rather than at the volume root.

**Reparse points:** the engine and the installer refuse any reparse point (junction, symlink, mount point) in any component of a path the rules apply to. That covers the whole path from the **volume root** to the target, including a custom Library's own parents.

**Handle-based traversal:** checks are made on open handles, never re-resolved by name, so another user can't swap a folder for a junction between check and use:
1. The volume root is opened by name. Every component below it is opened **relative to its parent's handle** with `NtCreateFile`, passing the parent handle as `ObjectAttributes.RootDirectory`, a single-component name, `OBJ_DONT_REPARSE` and `FILE_OPEN_REPARSE_POINT`. The component is then checked through that handle (attributes, owner, and the link count where a rule needs it).
2. A component that turns out to be a reparse point is refused, never followed.
3. Recursive deletion uses Rust's `std::fs::remove_dir_all` (1.58.1 or later, which is handle-based after CVE-2022-21658) or the same technique.

**Owners:** the "owned by Administrators or SYSTEM" rule applies to exactly two kinds of object: the machine-wide folders setup creates ("Machine-wide folders": `%ProgramFiles%\BuildMed\`, `Library\` itself, `%ProgramData%\BuildMed\`, `Hub\`, `state\`, `state\index\`, `state\locks\`, `trust\`), and the hub's install folder with everything in it, including any parents setup creates for a custom install folder. OS-managed roots may keep the owner Windows gives them: drive roots, `%ProgramFiles%` and `%ProgramData%` may be owned by TrustedInstaller, SYSTEM or Administrators. Some objects are created unelevated, so they are owned by whichever user made them, and the rule doesn't apply to them: product folders and everything inside them, custom Libraries and their parents, the files in `state\index\` and `state\locks\`, and per-user checkpoints. Their safety comes from the signed evidence checked before launch, not from their owner.

**Writing protected files:** setup creates a new temporary file in the same folder and replaces the destination atomically. It never opens an existing protected file for writing. For the machine anchor (#53, 2026-12-20), setup uses `FILE_CREATE` relative to the open `trust\` handle. It flushes the new file, renames it by handle with `FileRenameInformationEx` (replace and POSIX flags, the same folder handle as destination), then flushes the committed handle. Readers sharing delete keep the old copy. A failed final flush stops setup and leaves the committed name in place.

## The launcher

### Setup

- **Installer:** Tauri's NSIS bundler, with `installMode: perMachine` and `compression: zlib`. NSIS's LZMA is CPL-1.0, which isn't on the list.
- **Admin:** setup runs elevated. With Windows 11's default UAC settings, an administrator sees a consent prompt, and a standard user is asked for an administrator's credentials. While we're unsigned, the prompt says "Unknown publisher". The owner accepted this at setup and on every self-update.
- **Template:** a custom template provides:
  - the one-page Riot-style setup;
  - the default folder `%ProgramFiles%\BuildMed Hub`;
  - "Advanced options" with the folder picker and the shortcuts.
- **Custom install folder:** see "Custom install folder" below.
- **Machine-wide folders:** setup creates them and sets their permissions (see "Machine-wide folders").
- **Uninstall entry:** written under `HKLM\...\Uninstall`, so the hub shows in Settings → Apps for every user.
- **Keeping the template safe:**
  - it is pinned to and diffed against Tauri's upstream template;
  - the bundle identifier and product name are kept;
  - downgrades are refused by both the installer and the updater.

### Custom install folder

The elevated uninstaller and updater run files from the install folder, so nobody but an administrator may be able to change it or anything on the path to it.

**Current scope (PR #125, 2026-12-20).** Setup accepts a dedicated folder directly inside `%ProgramFiles%` or `%ProgramFiles(x86)%` on a local fixed drive. The folder may be missing, empty or an existing BuildMed Hub install. Setup walks from the volume root by handle and refuses reparse points. It relies on Windows to protect the drive root and Program Files. The broader custom-parent checks below remain separate work.

Before copying files, setup compares the install folder's volume serial number and file ID with those of `%ProgramFiles%\BuildMed` if it exists. It checks again when it opens or creates that parent, before creating `Library\`. Matching identities are refused even if the names differ. An NTFS short name can otherwise make the install folder and the Library parent the same directory.

**After #34: a static DACL check over all untrusted principals.** Setup doesn't simulate one standard-user token: it reads the owner and the DACL of each folder and judges every ACE, so an explicit grant to any other account or group counts.
- **Trusted principals:** SYSTEM (`S-1-5-18`), Administrators (`S-1-5-32-544`) and TrustedInstaller (`S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464`). **Every other SID is untrusted**, including Users, Authenticated Users, Everyone, INTERACTIVE, CREATOR OWNER, OWNER RIGHTS, app-package SIDs, named users and domain groups.
- **Which ACEs count:** every allow ACE of any type (plain, object, callback or conditional) for an untrusted SID that applies to the folder itself, meaning it isn't inherit-only. Generic rights are mapped with the file generic mapping before the mask is compared. Deny ACEs are ignored, since ignoring them can only make the check stricter. A null DACL grants everyone everything, so it fails.
- **Fail closed:** if an owner or a DACL can't be read, or a folder can't be opened by handle, setup refuses the folder.

Setup refuses the folder unless all of these hold:
- **it is on a local fixed NTFS volume,** opened through its volume path (`GetVolumePathNameW`, then `\\?\Volume{GUID}\`). UNC paths, mapped network drives and `subst` drives are refused (`QueryDosDeviceW` on the drive letter must give a `\Device\HarddiskVolume…` target; a `subst` drive gives a `\??\` path): their owners and SIDs may belong to another machine, and drive letters differ between elevated and unelevated tokens;
- **it isn't the drive root;**
- **the drive root** is owned by TrustedInstaller, SYSTEM or Administrators, and gives untrusted principals no `FILE_DELETE_CHILD`, `WRITE_DAC` or `WRITE_OWNER`. Creating folders there is allowed, as Windows allows it by default;
- **every existing folder below the drive root, down to and including the install folder,** isn't a reparse point, is owned by a trusted principal, and gives untrusted principals no `DELETE`, `FILE_DELETE_CHILD`, `WRITE_DAC` or `WRITE_OWNER`, so none of them can be renamed, replaced or re-permissioned;
- **the folder isn't inside a Library,** and no Library is inside it. Custom Libraries are known only from the user-writable Hub index, so this is defence in depth: the owner and DACL checks are what make the folder safe;
- **it is missing, empty, or an existing BuildMed Hub install,** as now.

**The install folder itself** must hold the final security descriptor below before setup writes any file, because the files it writes inherit from it:
- **missing:** setup creates it with that descriptor;
- **existing (empty, or an existing install):** setup first **refuses** it unless it is owned by Administrators or SYSTEM (deliberately stricter than the parents, which may also be owned by TrustedInstaller) and every ACE that applies to the folder itself (not inherit-only) gives untrusted principals at most read and execute (`FILE_GENERIC_READ | FILE_GENERIC_EXECUTE`). Rewriting the DACL can't make a folder safe that untrusted users could already write to or re-permission: a handle opened earlier keeps the rights it was granted, and a file planted after an emptiness check survives the rewrite. Only a folder that passes is given the final descriptor, through its handle with `NtSetSecurityObject`. That replaces its inherit-only ACEs, such as the `CREATOR OWNER` one every Program Files folder inherits;
- **then, by handle,** setup lists the folder again. An "empty" folder that now has children is refused. In an existing install, every file and subfolder, recursively, must be owned by Administrators or SYSTEM, must not be a reparse point, and must have a hard-link count of 1. No ACE for an untrusted principal on it may grant more than read and execute; on subfolders this includes inherit-only ACEs, because new files inherit them. Otherwise setup refuses and names the item.

**The final security descriptor (PR #125, 2026-12-20).** Setup enforces the same protected install-folder DACL on every install, reinstall and update, before copying files. Its shorthand is `D:P(SY FA)(BA FA)(BU 0x1200a9)`. The full SDDL includes the owner and inheritance flags.

```text
O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)
```

SYSTEM and Administrators have full control. Users can read and execute. New files and subfolders inherit those grants. Setup creates a missing folder with this descriptor. For an existing folder that passes the safety checks, it rewrites a differing descriptor through the handle and verifies the result. A matching descriptor needs no write. This also applies to any parents setup creates once custom locations are supported.

A protected DACL cuts off inheritance from Program Files. This drops inherited entries for ALL APPLICATION PACKAGES and TrustedInstaller from the install folder, along with any vendor-specific grants. The hub is a desktop application that runs as the signed-in user and is serviced by elevated setup. Neither a grant to every app package nor an extra Windows servicing grant is required by that design. A fixed set of permissions keeps new files from acquiring unrelated permissions on upgrade. Existing children retain their own permissions and are checked separately.

**Manual upgrade check (pending).** On a Windows test machine, upgrade an earlier install that inherited the Program Files ACL. Check the owner and protected DACL above, then launch the updated hub as a standard user. Confirm that WebView2 renders the library and responds to input. Repeat from another standard account. The silent fixture checks the descriptor change only.

### The hub runs unelevated

- **Manifest:** requests `asInvoker`.
- **Relaunch after setup or update:** the installer starts the hub fire-and-forget with the desktop shell's token, through the first-party `System::Call` sequence the uninstall cleanup uses (steps 1 to 4 under "Uninstall": `SeImpersonatePrivilege`, `GetShellWindow`, `DuplicateTokenEx`, `CreateEnvironmentBlock`, `CreateProcessWithTokenW`, no `ShellExecuteW` fallback), and checks the result. It doesn't use `nsis_tauri_utils::RunAsUser`, which in 0.6.1 retries elevated through `ShellExecuteW` on `ERROR_ELEVATION_REQUIRED` and treats a failed query of setup's own token as unelevated (amended 2026-12-19 by the council on PR #58). If the relaunch fails, the installer shows "Start BuildMed Hub from the Start menu":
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

**If machine-folder setup aborts during an update (PR #125, 2026-12-20),** setup tries to relaunch the old hub unelevated with the forwarded arguments. Its install tree has already passed verification and setup has yet to replace any executable. If install-folder verification itself fails, setup stops without launching anything from that folder. A fresh install also skips relaunch on failure.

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
- grant untrusted principals ("Custom install folder") no more, in any ACE that applies to the folder itself, than the table below gives Users. Inherited and explicit ACEs both count.

Otherwise **setup stops** and names the folder. A typical cause is a standard user who created `%ProgramData%\BuildMed\` before setup ran. The same check runs on reinstall and on every update.

**Creating folders:** setup creates each missing folder with `CreateDirectoryW` and a `SECURITY_ATTRIBUTES` that already holds its final security descriptor (owner and protected DACL from the table below, built from SDDL with `ConvertStringSecurityDescriptorToSecurityDescriptorW` through NSIS's `System::Call`). So a new folder never exists with inherited permissions, and nothing can be planted in it before it is protected.

**Existing folders:** only folders that passed the check above get here. Setup compares each one's owner and DACL with the table. A folder that already matches is left alone. One that doesn't is rewritten **through its own handle** with `NtSetSecurityObject` (through NSIS's `System::Call`, so no extra dependency ships), which changes that folder only. Setup never uses `icacls`, `SetNamedSecurityInfo` or `SetSecurityInfo` on these folders: they propagate inheritable ACEs to existing children by name, so a hard link a user planted in the Library would have the Library's ACEs written onto the file it points to (the CVE-2019-0841 pattern). Existing children keep the ACEs they had; "Reset permissions" fixes a product folder.

**Listing and recursion limits (PR #125, 2026-12-20).** When opening a directory for listing returns `STATUS_SHARING_VIOLATION`, setup and uninstall retry up to five times with a 250 ms pause before each retry. This gives short-lived holders such as indexers time to release the folder and bounds the wait during a silent update. Other errors return immediately. Setup refuses a protected tree it cannot list.

Setup checks the existing install tree recursively, including each descendant's owner, link count, reparse status and DACL. Inherit-only grants on subfolders count because new files inherit them. Inside `trust\` setup accepts only `anchor.json` and its temporary sibling `anchor.tmp`, both regular single-link files with the inherited permissions. On a real uninstall the uninstaller removes `trust\` recursively by handle without following links. The recursive walks count the starting folder as depth zero and allow 32 levels of subfolders to bound stack use. Setup refuses deeper trees. Uninstall leaves over-limit folders in place and reports incomplete removal.

**After setting permissions, setup checks again:**
- it reads the resulting ACLs back;
- it lists the children of every **protected folder**: the three parents, `state\` and `trust\`. Each child must be owned by Administrators or SYSTEM, must not be a reparse point, and must have a hard-link count of 1. The parents' children are only the folders in this table; `state\`'s are only `index\` and `locks\`, so a child of `state\` with any other name fails the check;
- the contents of `state\index\` and `state\locks\` are users' untrusted data and don't fail setup. When no hub runs in any session (setup checks this at every install, reinstall and update), setup enables the privileges as in "Reset permissions" step 2 and deletes, by handle as in step 5, every reparse point, every subfolder, and every file whose DACL isn't the inherited one or can't be read. Anything it can't delete is listed, and setup carries on. The hub rebuilds the index and recreates its locks. This is how a locked-out index or lock file is repaired.

**If any ACL step or check fails, setup fails.**

| Folder | Owner | Access | Holds |
|---|---|---|---|
| `%ProgramFiles%\BuildMed\`, `%ProgramData%\BuildMed\`, `%ProgramData%\BuildMed\Hub\` | Administrators | Protected: inheritance cut. Administrators and SYSTEM: Full. Users: read and traverse only | Nothing users write to, so nothing below can be renamed away or replaced |
| `%ProgramFiles%\BuildMed\Library\` | Administrators | Inheritance cut. Administrators and SYSTEM: Full. **On the root itself,** Users (`*S-1-5-32-545`) can read, traverse and create folders only (no delete, no change permissions). **On descendants:** Users get inherit-only Modify `(OI)(CI)(IO)M`, and `OWNER RIGHTS` (`*S-1-3-4`) gets inherit-only Modify, which takes away a creator's implicit right to change permissions | The default product library |
| `%ProgramData%\BuildMed\Hub\state\` | Administrators | Protected, like the parents: inheritance cut. Administrators and SYSTEM: Full. Users: read and traverse only, so they can't create, rename or delete anything in it | Only `index\` and `locks\` |
| `state\index\`, `state\locks\` | Administrators | Protected: inheritance cut. Administrators and SYSTEM: Full. **On the folder itself,** Users can read, traverse and create files only: no `DELETE`, `FILE_DELETE_CHILD`, `WRITE_DAC` or `WRITE_OWNER`, and no subfolders. **On files:** Users and `OWNER RIGHTS` get inherit-only Modify `(OI)(IO)M` | Untrusted operational data: the Hub index (`index\index.json`, replaced atomically inside `index\`) and per-product lock files |
| `%ProgramData%\BuildMed\Hub\trust\` | Administrators | Protected: inheritance cut. Users: **read only**. Administrators and SYSTEM: Full | The machine trust anchor (next section) |

There are no CREATOR OWNER grants.

**What OWNER RIGHTS can't prevent:** a user who can create a folder in the Library, or a file in `state\index\` or `state\locks\`, can still give it their own protected permissions *when they create it*. Inherited permissions don't apply then, so other users may be locked out of it. The ADR doesn't promise this can't happen. Instead:
- **the hub detects it** and reports the product as "inaccessible: needs an administrator to reset permissions", rather than failing silently;
- **"Reset permissions"** puts a product folder right (next section); running setup again puts `state\index\` and `state\locks\` right (above);
- **the uninstaller** lists any folders it couldn't remove for this reason.

### Reset permissions

"Reset permissions" (under Repair) runs `buildmed-hub.exe --reset-permissions <ProductId>` elevated. That is the command's only form: exactly two arguments after the program name, the second a product ID that passes ADR 0002's checks and doesn't start with `-`; anything else is refused. It runs after a UAC prompt. The hub starts it with `ShellExecuteExW` and the `runas` verb, by the absolute path of `buildmed-hub.exe` in the install folder named by the HKLM uninstall entry, and waits for its exit code. The hub holds the product's lock while it runs; the elevated command itself never opens anything in `state\`.

**What it may touch:** only the direct child of the **default** Library named by `<ProductId>`: `<ProgramFiles>\BuildMed\Library\<ProductId>\`, where `<ProgramFiles>` comes from `SHGetKnownFolderPath(FOLDERID_ProgramFiles)` in the elevated process. It never reads a path from its arguments, the environment, the Hub index or a receipt. `<ProductId>` must pass ADR 0002's path checks as a single component. **Custom Libraries are refused**: a standard user created them, so an elevated process has no trusted record of where they are. For a product there, the hub shows the folder and says an administrator must fix its permissions by hand. A trusted registration for custom Libraries is a separate ticket (#46).

**How it repairs:**
1. It applies the elevation check ("Elevation check") and runs only on the two elevated rows.
2. It enables `SeBackupPrivilege`, `SeRestorePrivilege` and `SeTakeOwnershipPrivilege`, and refuses if any of them isn't granted (`AdjustTokenPrivileges` reports `ERROR_NOT_ALL_ASSIGNED`). It opens the path by handle under "Safe path handling", with `FILE_OPEN_FOR_BACKUP_INTENT` from the product folder itself down, since that folder may deny Administrators. `%ProgramFiles%\BuildMed\` and `Library\` must be owned by Administrators and carry the table's ACLs; otherwise it refuses and tells the player to repair the hub by running its setup again.
3. It walks the product folder depth-first, opening every child relative to its parent's handle with `NtCreateFile` as in "Safe path handling", adding `FILE_OPEN_FOR_BACKUP_INTENT` so the privileges apply. It never follows a reparse point.
4. **Directories, including the product folder itself:** it sets the owner to Administrators and replaces the DACL through the open handle with `NtSetSecurityObject`, which, unlike `SetSecurityInfo` and `SetNamedSecurityInfo`, doesn't walk children by name. The new DACL is exactly what a folder created in the Library inherits: Administrators and SYSTEM Full, Users and `OWNER RIGHTS` Modify, all `(OI)(CI)` and marked inherited, with `SE_DACL_AUTO_INHERITED` set.
5. **Files and reparse points: it never changes their security.** A file can be a hard link to a protected file elsewhere on the volume, and writing its DACL would change that file's too (the CVE-2019-0841 pattern). A file whose DACL isn't exactly the inherited one (any explicit ACE, or a protected DACL), and every reparse point, is **deleted** instead: opened relative to its parent with `DELETE`, `FILE_OPEN_FOR_BACKUP_INTENT` and `FILE_OPEN_REPARSE_POINT`, then removed with `FileDispositionInfoEx` (`FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE`). Deleting removes only that name, and never touches a hard link's other names or a reparse point's target. A file that can't be deleted (open elsewhere) is left and listed.
6. It reads no file contents and starts nothing.

The hub, unelevated again, then runs **Repair** on the product. When only build files were deleted, Repair puts them back from the build's signed descriptor. When a folder was locked at creation, every file in it inherited the lock, so `receipt.json` and the `.hub\` evidence are usually gone too. The product then shows as "needs reinstall", and Repair is a reinstall of the channel's current release under the normal accepting rules, which needs the network. Player data lives outside the product folder and isn't touched.

Reset permissions doesn't repair `state\`: running setup again does ("After setting permissions").

Tests, run as two standard accounts:
- create, replace and delete files;
- try to delete or rename each root and parent (must fail);
- have one user lock a product folder at creation: the other user's hub reports it, and "Reset permissions" fixes it;
- plant a hard link to a protected file in a product folder, then run "Reset permissions": the link is deleted, and the protected file and its DACL are unchanged;
- run `--reset-permissions` unelevated, with a product ID that isn't a single valid component (`..`, `a\b`, `CON`), and on a product folder that is a junction: each must refuse;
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

  The installer raises it from the values embedded in the release and never lowers it, writing with the rule in "Writing protected files". NSIS reinstalls and upgrades proceed in place. Running the previous uninstaller first would erase the anchor before setup could compare it. A real uninstall through Windows Apps still removes it.

  **Setup protocol (#53, 2026-12-20).** Setup acquires `anchor.tmp` exclusively before reading `anchor.json`. A previous temporary must pass the same checks and open exclusively for deletion before setup can discard it by handle. This prevents two setups from merging against the same old copy. The new file explicitly names Administrators as owner and inherits SYSTEM and Administrators full control and Users read only. Setup verifies those grants on the open file. A separate installer helper receives the input and output handles as standard streams and uses the engine's bounded parsers. It takes no paths and starts no hub. Setup runs it in a fresh protected subfolder of the verified install folder, removes it after use and publishes the temporary only on an explicit successful merge. Setup writes, runs and deletes the helper executable by path inside that handle-created folder because the verified install folder is owned by Administrators, the staging DACL grants Users nothing and setup holds the staging handle (`$3`) without share-delete. Setup disables backup, restore and take-ownership privileges for the helper and limits inherited handles to the trust files.

  Setup raises the anchor before replacing the hub. If copying fails, the old hub keeps the raised anchor. It can verify a one-version step directly and fails closed on larger jumps until it can verify the intermediate roots.
- **Per-user checkpoints** (`%LOCALAPPDATA%\org.buildmed.hub\trust\`) hold the same fields, plus the bytes of **every root version above the newest embedded one**, so the chain to the newest can be walked. Other standard users can't write there, and the unelevated hub raises them every time it accepts newer metadata.

**Rules:**
- **Roots are verified forward from a known root, never backwards.** A root at or below the newest embedded version is accepted only if its hash matches the embedded history. A root above it is accepted only by walking forward one version at a time from the newest embedded root, each new version signed by both the previous root's key and its own (ADR 0003). The intermediate versions may come from any local source (the user's checkpoint or a build's `.hub\roots\`), since each step is checked by signature. The anchor is raised only from embedded values, so its root always matches the history by hash.
- **The newest local root** is the highest root version that verifies this way among the embedded root, the anchor and the user's checkpoint; at launch, also the build's own `.hub\roots\` (next section). Positions are the highest among the embedded values, the anchor and the checkpoint.
- **Epoch status is cumulative and signed:** every root lists every release-key epoch ever authorised, with its key ID and its status: authorised, retired or revoked. A status only moves forward (authorised, then retired, then revoked; or straight to revoked), and no epoch is ever dropped. The engine refuses a new root that drops an epoch or moves one backwards, so the newest root's revoked list holds every revocation so far.
- **A newer root found at launch is kept.** When a build's `.hub\roots\` holds a root newer than the newest root held by the embedded values, the anchor and the checkpoint, and it verifies forward, the engine raises the user's checkpoint with it (its bytes, the intermediate versions and its epoch statuses) **before** judging the build, whatever the verdict. So a revocation learnt from a shared build isn't forgotten if that build is later removed.
- **Revocations add up:** the engine also keeps the revoked-epoch set as the **union** across the embedded values, the anchor and the checkpoint, and an epoch in it is revoked whatever a root says.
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
- `roots\<version>.json` and `.sig` (the root chain: **every version from 1 up to the root that signed the key authorisation**, so a user whose hub is older can still walk forward to it);
- `key-auth.json` and `.sig` (the release key's authorisation).

Anything else under `.hub\` blocks the launch. Every Windows user can launch offline without a per-user cache.

**Before every launch:**
1. **Authenticate the descriptor.** The receipt's descriptor digest is never trusted on its own. The engine:
   - verifies the build's root chain (`.hub\roots\`) forward from a known root ("Who advances trust state"). These roots are **only chain links**: they prove which root signed the key authorisation, not whether the key may still be used;
   - checks that `key-auth.json` is signed by a root in that verified chain, and that the record is signed by the key it authorises, with the same key ID and epoch;
   - checks the record's epoch and key ID against the **newest local root**, counting any newer root from the build's chain that verifies forward. The newest local root must list that epoch and key ID as authorised or retired. The build is refused if the epoch is revoked there, is in the revoked-epoch union, or isn't listed at all;
   - checks that the descriptor's digest matches the record.

   Expiry and the position floor are ignored for launching.
2. **Refuse extra files.** The engine lists `builds\<buildId>\` recursively, and refuses to launch if any file belongs to neither the descriptor nor the allowed `.hub\` evidence set above. Player data lives outside `builds\`, so a build tree has no legitimate extra files.
3. **Hash everything, with a short, closed exception list.** Before every launch, the engine fully hashes (BLAKE3, in parallel) **every file in the descriptor except those marked `size-only`**. The descriptor may mark a file `size-only` only if its extension is one of (ADR 0002):
   - `.ucas`, when the descriptor declares `iostore-runtime-verified`;
   - `.bk2`, `.mp4` or `.wem` (video and audio media).

   The engine rejects a descriptor that marks any other file `size-only`. Adding an extension needs a change to ADR 0002.

   So code, `.pak`, `.sig`, `.utoc`, `.ini`, `.uplugin`, `.uproject` and manifests are always hashed. Unreal's pak chunk hashes are CRC32, which isn't cryptographic, and a missing `.sig` only logs a warning by default.

   `iostore-runtime-verified` means the product ships signed IoStore containers (signatures in the `.utoc`, per-block SHA-1) and fails closed on any signature error. `size-only` files are fully hashed on repair, after every update and in a weekly background verify.
4. **List the tree again after hashing.** The engine checks the build tree, including the names and entry types in `.hub\` and `.hub\roots\`, against the descriptor and the evidence set it just verified. It doesn't read the evidence bytes again. This catches files added or removed during hashing.
5. **On any mismatch,** the engine refuses to launch and offers Repair. A missing Library or disconnected drive (`LibraryMissing`) calls for checking the drive. A sharing conflict when opening a build file or folder (`InUse`) calls for trying again. Neither calls for Repair.

**MedSim's launch contract** (a request for the issue on medsim-unreal):
- signed IoStore containers;
- fatal handlers bound to `PakChunkSignatureCheckFailed` and `PakPrincipalSignatureTableCheckFailure`;
- safe DLL search (`SetDefaultDllDirectories`).

Until MedSim shows that it fails closed, its descriptor doesn't declare `iostore-runtime-verified`.

**DLL search:**
- The engine starts the product in the working directory the descriptor names inside the build (ADR 0002), or in the build root when it names none. It gets a cleaned `PATH` with no Library folders in it.
- On Windows the engine releases the checked file handles once the process has started (`CreateProcessW`, job assignment and `ResumeThread`). It keeps the build root and every subfolder implied by the descriptor pinned against rename or deletion until it confirms that the entire job, including child processes, has exited. If the caller drops `Launched` early, a background thread waits for that confirmation. (Amended 2026-12-20, #71 and #81.)
- It doesn't load any DLL from the Library itself.

**Residual risk, documented:**
- Folder pins don't prevent a new file from appearing after the second listing or a checked file from being replaced after its pin is released. Another user could change what the loader finds later.
- If the background waiter can't start or can't confirm exit, the hub deliberately leaks the Windows folder pins along with the build's running count until the hub exits. This can delay cleanup but prevents removal of a build that may still be in use.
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
4. Start `buildmed-hub.exe` with `CreateProcessWithTokenW`. Pass `--remove-products`, `--delete-app-data` or both, and use the absolute path from the protected install folder, an explicit protected working directory and that environment. There is **no `ShellExecuteW` fallback**. **If any step from 1 to 4 fails** (for example, the Secondary Logon service that `CreateProcessWithTokenW` needs is disabled), the uninstaller does what it does with no shell window: it skips cleanup, removes nothing, and lists what was left. It names the desktop user's app-data folders as in the elevated-refusal case below when step 2 gave it the shell token. Without one it can't resolve them, so it names them generically (`%APPDATA%\org.buildmed.hub\` and `%LOCALAPPDATA%\org.buildmed.hub\` in each user's profile).
5. Wait with `WaitForSingleObject`, and read `GetExitCodeProcess`.
6. Never run this in update mode.

**What the cleanup command does:**
- **It applies the elevation check first.** If it's elevated, it does nothing and exits with a distinct code. The uninstaller then tells the player to remove products from inside the hub before uninstalling, and, if "Delete my BuildMed Hub settings and logs" was ticked, lists the app-data folders left behind: the desktop user's `%APPDATA%\org.buildmed.hub\` and `%LOCALAPPDATA%\org.buildmed.hub\`, resolved with `SHGetKnownFolderPath` for the shell token from step 2.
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
- **2026-12-18, #40 (the council's round 3 findings on PR #33):**
  - `--reset-permissions` covers the default Library only (custom Libraries: #46), is the one elevated exception, re-ACLs directories only and deletes files instead;
  - setup never propagates ACLs by name: existing folders are rewritten through their own handle, and `state\` files are repaired by setup, not by Reset permissions;
  - the install folder's own DACL, including inheritable ACEs, is set before any file is written (PR #39's code: #45);
  - the custom install folder check judges every ACE for all untrusted principals, keeps the drive-root checks and refuses the drive root; until #34 only folders directly inside Program Files are accepted (PR #39);
  - `state\`, `state\index\` and `state\locks\` are protected, and new folders are created with their final security descriptor;
  - the owner rule's scope, the reparse rule's scope and `NtCreateFile` traversal are spelled out;
  - launch authorisation reads the newest local root, roots are verified forward, and epoch statuses are cumulative (ADR 0003);
  - the `size-only` extension list is closed (ADR 0002);
  - uninstall lists what it leaves when it can't start cleanup or cleanup refuses.

## Rejected

- **Per-user install:** the first version, replaced by the owner's choice.
- **Products in Program Files with a UAC prompt for every install, update, repair and uninstall:** too many prompts.
- **A privileged update service now:** a system-level component that needs signing to be trusted. Revisit with code signing.
- **MSI:** Tauri's updater supports MSI too, but its WiX template has no one-page Riot-style setup. NSIS gives us that with a pinned custom template.
- **MSIX:** needs an admin step or a certificate import on each tester's PC, and it replaces our updater.
- **In-place patching of a running install:** Windows locks open files, including IoStore.
