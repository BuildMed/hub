# BuildMed Hub Windows installer

Tauri's NSIS bundler builds `BuildMed Hub_<version>_x64-setup.exe` from a custom template (ADR 0004). The owner moved the hub to a **per-machine** install on 2026-12-18 (`docs/decisions.md`): setup asks for administrator rights once (UAC), installs to `%ProgramFiles%\BuildMed Hub`, and registers the uninstall entry under HKLM for every user. The hub runs unelevated day to day (#37):
- its exe asks for `asInvoker` (`../../windows-app-manifest.xml`, embedded by `build.rs`; `src/manifest.rs` tests the embedded copy);
- setup and self-updates start it with the desktop shell's token, through a first-party launch, and check that it started (see 9. below);
- at startup it applies ADR 0004's elevation check (`src/elevation.rs`), reading `TokenIsElevated` and `TokenElevationType` together:
  - a token elevated through UAC, a failed check, or a pair the ADR's table doesn't name (`0` with `Full`, `1` with `Limited`, an unknown type) gets "BuildMed Hub is running as administrator, so it won't start…" with where to start it instead: the Start menu, a desktop shortcut or the exe (the ADR names only the Start menu, and that shortcut is optional in setup). The hub quits before anything else starts, so it can't download, write to the Library or launch a product;
  - with UAC off or the built-in Administrator account, it warns once and runs, because every app there runs as administrator.

## Files

| File | What it is |
|---|---|
| `upstream/installer.nsi` | Tauri's template, byte for byte, from tag `tauri-bundler-v2.11.1`. Never edit it. Its notice and licence texts (MIT, which we use, and Apache-2.0) are in `upstream/NOTICE.md`, `upstream/LICENSE-MIT` and `upstream/LICENSE-APACHE-2.0`. |
| `installer.nsi` | Our template: upstream plus the changes below, each marked `BuildMed:`. |
| `installer.diff` | The whole diff between the two, kept current by `check_template.py`. |
| `setup-pages.nsh` | First-party: the one-page setup, "Advanced options" and the finish page colours. |
| `install-dir.nsh` | First-party: the checks on the install folder, shared by "Advanced options" and `/D=`. |
| `run-as-user.nsh` | First-party: starts the hub with the desktop shell's token and checks the result, with no other way in (see 9. below). |
| `tester-eula.nsh` | First-party: the tester licence page and its accepted-version marker (see 10. below). |
| `tester-eula.txt` | The licence text the page shows, generated from `docs/legal/tester-eula.md` by `scripts/eula.py`. Never edit it by hand. |
| `machine-folders.nsh` | First-party: the machine-wide folders (the Library, `state\`, `trust\`) and their ACLs, built by handle (ADR 0004, "Machine-wide folders"). |
| `anchor-build.nsh`, `anchor.nsh` | Build and stage the installer-only Rust helper (`apps/hub-anchor`), check the trust files and replace the anchor by handle (#53). |
| `tests/` | `run_tests.py` builds `install-dir.nsi`, `machine-folders.nsi`, `anchor.nsi`, `run-as-user.nsi`, `run-as-user-finish.nsi` and `tester-eula.nsi` and runs them without elevation; `--elevated` runs the folder and run-as-user tests on setup's own path. |
| `check_template.py` | Checks that `upstream/` matches the pinned tag and that `installer.diff` is current. |
| `render_images.py` | Renders the icon source and the bitmaps below from the BuildMed logo's geometry. |
| `header.bmp`, `sidebar.bmp`, `setup-banner.bmp` | First-party bitmaps, with no text in them (the installer draws its text with the system font). |

## Changes from upstream

1. **One-page setup** replaces the welcome page and the directory page. It shows the banner, the install folder, an **Install** button (the wizard's Next button, relabelled) and an **Advanced options** link.
2. **Advanced options** is a second page, shown only when the link is clicked. It has the folder picker and two shortcut boxes, desktop and Start menu, both ticked by default. Setup always installs into a folder named `BuildMed Hub`, adding one to the folder picked or typed.
3. **Install folder checks** (`install-dir.nsh`) run on the folder from "Advanced options", and in `.onInit` on the final folder in every mode: the default, a previous install's folder, `/D=`, and update mode. If `.onInit`'s check fails, setup stops before writing anything, and `Section Install` stops if the folder can't be created. The folder must:
   - be a full path on a local fixed drive (no network, UNC, `\\?\` or removable drives), with `.` and `..` resolved first;
   - use no characters or names that Windows forbids (`< > " | ? * :`, `CON`, `COM1`, a name ending in a dot or a space, and so on);
   - not be a drive root or inside `%WINDIR%`;
   - **for now, be a folder of its own directly inside Program Files or Program Files (x86).** The hub is installed for everyone, and its files run elevated (the uninstaller) and as other users. A folder that standard users can write to would let one of them plant code. That covers most folders on other drives, and some folders other apps create inside Program Files, such as Steam's. #34 kept this limit; lifting it needs ADR 0004's parent ACL checks ("Custom install folder");
   - not be `%ProgramFiles%\BuildMed\`, which holds the Library, or inside or above it;
   - have no file and no reparse point in any existing part of its path (checked here by name, and again by handle in `Section Install`, see 8.);
   - be empty or new, or already hold BuildMed Hub (its exe, and `uninstall.exe` if present, as regular files), so setup never overwrites, and uninstall never deletes, another app's files;
   - stay the previous install's folder while that install exists. Moving the hub means uninstalling it first, or setup would leave a second copy behind one uninstall entry. "Advanced options" greys out the folder then.

   Folder names are checked as typed, before `.` and `..` are resolved, and a `/D=` folder is checked as it appears on the process's real command line (`GetCommandLineW`). NSIS cuts `/D=` out of `$CMDLINE` before `.onInit`, quietly strips characters it can't use and trailing spaces from it, and falls back to the default folder for a relative path, so setup uses the raw value, checked, instead. `tests/run_tests.py` starts the test exe with real `/D=` arguments to prove this. Setup also stops if it can't create the folder or write `uninstall.exe`, before it registers anything.
4. **Shortcuts** follow those boxes. The finish page no longer has a desktop-shortcut box. Passive and silent installs keep upstream's behaviour.
5. **No pause after copying files:** the progress page moves on to the finish page by itself. `MUI_FINISHPAGE_NOAUTOCLOSE` is dropped.
6. **Brand colours** on the header strip and the finish page (`MUI_BGCOLOR`, `MUI_TEXTCOLOR`), with the header image on the right. The setup page hides Back unless the reinstall page came first.
7. **No "Delete the application data" box when uninstalling**, and `/DELETEAPPDATA` is ignored: Tauri's `pages\uninstall-confirm.nsh` isn't included. The uninstaller runs elevated, possibly as another administrator (credentials typed at the UAC prompt), so `%APPDATA%` and HKCU would be the wrong profile. Per-user cleanup, including upstream's HKCU `Run` value, belongs to #23. The machine-wide install-location key (`HKLM\Software\BuildMed\BuildMed Hub`) is removed on every real uninstall.
8. **Machine-wide folders** (`machine-folders.nsh`, #34). In every mode (install, reinstall, update), after the running-app check and before replacing the hub, `Section Install`:
   - opens or creates the install folder **by handle**, one component at a time from the volume root (refusing a reparse point anywhere), checks an existing folder's owner and DACL before rewriting it through its handle to the final descriptor (owner Administrators, inheritance cut, Administrators/SYSTEM Full, Users `(OI)(CI)RX`), verifies its volume and file ID don't match `%ProgramFiles%\BuildMed\` (catching NTFS short-name aliases), and re-lists it by handle to confirm a new folder is empty and an existing non-empty folder is a valid BuildMed Hub install whose whole tree passes the owner, link, reparse and DACL checks;
   - builds `%ProgramFiles%\BuildMed\Library\` and `%ProgramData%\BuildMed\Hub\` with `state\index\`, `state\locks\` and `trust\`, with the owner and protected DACL of ADR 0004's table. Users are named by SID (`BU`, `S-1-5-32-545`) so it works in every Windows language, and there is no CREATOR OWNER entry.

   Each component is opened with `NtCreateFile` relative to its parent's handle (`OBJ_DONT_REPARSE`, `FILE_OPEN_REPARSE_POINT`), and a missing folder is created by that same call with its final security descriptor. An existing folder must not be a reparse point, must be owned by Administrators or SYSTEM, and must give untrusted principals (anyone but SYSTEM, Administrators and TrustedInstaller) no more than the table gives Users: every allow ACE type counts, generic rights are mapped, inherit-only and deny ACEs don't. Otherwise setup stops and names the folder, leaving it unchanged. A folder that passes but differs from the table (including one whose existing SDDL exceeds `NSIS_MAX_STRLEN`) is rewritten through its own handle with `NtSetSecurityObject`, so nothing propagates to existing children (no `icacls`). Setup's folder handles ask only for rights that don't count for sharing, so a user holding a folder open can't stop setup; listing a protected folder retries briefly on sharing violation, then stops and says another program has it open. Then setup reads the ACLs back, and checks that the protected folders hold only what it made: no reparse points, no hard links, nothing owned by a user, and only the anchor and its temporary sibling in `trust\`. When no hub runs in any session, it deletes by handle what doesn't belong in `state\index\` and `state\locks\` (reparse points, subfolders, files with their own ACL), and lists what it can't delete. Any failure stops setup (and in update mode, after `$INSTDIR` has been verified, `BuildMedMachineFolders` relaunches the intact old hub unelevated before aborting).

   The install folder must also not be `%ProgramFiles%\BuildMed\`, inside it or above it. The uninstaller removes `trust\` recursively by handle from `Hub\` down (with no reparse following) on a real uninstall and never in update mode; `state\` and the Library stay with the products until #23 adds "Also remove installed BuildMed products".

9. **The hub starts as the desktop user, and setup checks that it did** (`run-as-user.nsh`, #37). Upstream calls `nsis_tauri_utils::RunAsUser` and ignores its result, and that plugin (0.6.1) retries elevated through `ShellExecuteW` when `CreateProcessWithTokenW` fails with `ERROR_ELEVATION_REQUIRED`, and treats a failed query of setup's token as unelevated. Setup now uses its own launch, through NSIS's `System` plugin, as ADR 0004 gives it for the uninstall cleanup: it enables `SeImpersonatePrivilege`, duplicates the token of the desktop shell's process (`GetShellWindow`), builds that user's environment and calls `CreateProcessWithTokenW`, in the install folder. A failed query of setup's own token counts as elevated. Any failed step, including no shell and a hub that requires administrator (for example "Run this program as an administrator" ticked on the exe), is a failure, and there's no other way in. If the hub didn't start:
   - **interactive setup:** Finish stays on the finish page, which now says "Setup couldn't start BuildMed Hub with your normal rights, and won't start it as administrator. Start BuildMed Hub from the Start menu, a desktop shortcut or "<the exe>"." "Run BuildMed Hub" is unticked and hidden, so the next Finish closes setup;
   - **passive setup** (the updater's `/P /UPDATE /R`): the same text in a message box, because passive mode skips the finish page. Silent setup shows nothing.

10. **The tester licence** (`tester-eula.nsh`, #73). Before the reinstall page and the setup page, setup shows the owner-approved BuildMed Tester Licence (`docs/legal/tester-eula.md`) with an **I accept** button and Cancel. It shows in interactive and passive (`/P`, the updater's) setups alike. After `Section Install` registers the install, it stores the version accepted as `AcceptedLicence` in `HKLM\Software\BuildMed\BuildMed Hub`, the install-location key, and skips the page while that matches `BUILDMED_EULA_VERSION`. So an update shows the licence again only when its version changes, and a real uninstall (which deletes the key) means the next install shows it again. A silent setup (`/S`) can't show it: without the current version stored, it stops in `.onInit` with exit code 2, before writing anything. Changing the text means a new version, the owner's approval, and a new line in `scripts/eula.py`'s `APPROVED`; `scripts/eula.py --check` fails otherwise.

makensis reports one warning, `choowHowToInstall`, which comes from upstream's own template.

11. **Machine trust** (#53). NSIS upgrades and reinstalls skip the upstream uninstall-first choice to preserve the existing anchor. A real uninstall stays available in Windows Apps. Setup refuses version downgrades in every mode. `anchor-build.nsh` builds `hub-anchor` with Cargo at bundle time for the installer architecture. Setup stages it inside a new protected folder under the verified install directory. The helper reads the old anchor and writes the merged bytes through inherited handles. The installer checks permissions and links, serialises writers with exclusive creation of `anchor.tmp`, flushes it and replaces `anchor.json` by handle (ADR 0004). A malformed anchor stops setup before the hub changes. A newer root stays untouched. ADR 0005 describes the merge.

Everything else is upstream's, including the uninstall entry under the product name, update mode (`/UPDATE`), the WebView2 bootstrapper and downgrade refusal (`allowDowngrades: false` in `tauri.conf.json`).

## Testing

`python tests/run_tests.py` runs every check without elevation. Unelevated, a folder can't be given to Administrators, so the machine-folder tests stand the current user in for them. `python tests/run_tests.py --elevated`, from an elevated prompt, runs setup's own path: owner Administrators, the backup and restore privileges, folders owned by another account, and a folder that shuts Administrators out. Both work only on folders in `%TEMP%`.

`python tests/run_tests.py --anchor-only` builds the release helper, then runs the Rust `silent_setup_anchor` test against `anchor.nsi`. It checks installation, replacement with a reader open, a newer anchor, invalid input, crash recovery and unexpected files. Add `--elevated` in an administrator shell to check the actual file with `WindowsTrustStore`, as CI does. Unelevated, the reader must refuse the substituted owner and the test checks the bytes separately.

The run-as-user tests start the test exe itself as the "hub". It reports its own token and arguments, which must match the token setup should give it: setup's own when it's unelevated, the desktop shell's when it's elevated (setup's real path), so unelevated on a normal PC. With no shell, the start must be reported as failed. A missing exe, and a copy built to require administrator, must be reported as not started, and nothing may start the latter anyway. The stack and registers must be left as they were. CI's Windows job runs them elevated (`--elevated --run-as-user-only`); its runner has UAC off, so there the shell, and so the hub, is elevated, ADR 0004's `1`/`Default` row, and the requires-administrator case is skipped. The licence-page test (`tester-eula.nsi`, under a test key in HKCU) checks, through the same window messages, that the page shows the text and **I accept** with no version or an older one, that accepting records `tester-1`, that the current version skips the page, that Cancel records nothing, and that a silent run without the current version, or with it in another case (the comparison is case-sensitive), exits with code 2. CI's Windows job runs it with `--eula-only`. The finish-page test drives a one-page MUI2 setup whose hub is missing, through window messages only (no mouse, keys or captures): Finish must keep the page open with the message and "Run" hidden, and a second Finish must close it.

The hub's side: `cargo test -p buildmed-hub` covers every row of the elevation table through a seam (`elevation_from`) and reads the embedded manifest. `BUILDMED_EXPECT_ELEVATION=standard` (or `elevated`, from an elevated prompt) with `-- --ignored this_process` checks the real token query.

Still to run by hand, with a **standard account** (#37): install the hub with an administrator's credentials typed at the UAC prompt, and check that the hub it starts runs as the standard user (Task Manager's "User name" column, or `whoami` from it), unelevated, after both setup and a self-update; and that a hub started with "Run as administrator" refuses.

Still to run by hand, with **two standard accounts** on one PC (#34): each installs, updates, repairs and uninstalls a product in the default Library with no UAC prompt; neither can write to `trust\` or the install folder, delete or rename the Library, `state\` or a parent, or create anything in `state\` but files in `index\` and `locks\`; one user's product folder can be changed by the other; and a real install, update and uninstall of the hub leaves the table's ACLs (`icacls` to read them).

## Building

From `apps/hub` on Windows: `cargo tauri build` (tauri-cli 2.13.1, which bundles tauri-bundler 2.11.1, plus Trunk 0.22). Compression is zlib, because NSIS's LZMA is CPL-1.0 (ADR 0004).

## Upgrading Tauri

1. Bump `PINNED_TAG` in `check_template.py`, and copy the new upstream `installer.nsi` into `upstream/`.
2. Re-apply the `BuildMed:` changes to `installer.nsi`.
3. Run `python check_template.py --update`, review `installer.diff`, then test install, update and uninstall on Windows.
