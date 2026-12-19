# BuildMed Hub Windows installer

Tauri's NSIS bundler builds `BuildMed Hub_<version>_x64-setup.exe` from a custom template (ADR 0004). The owner moved the hub to a **per-machine** install on 2026-12-18 (`docs/decisions.md`): setup asks for administrator rights once (UAC), installs to `%ProgramFiles%\BuildMed Hub`, and registers the uninstall entry under HKLM for every user. The hub runs unelevated day to day: the finish page starts it with `nsis_tauri_utils::RunAsUser`. At startup it applies ADR 0004's elevation check (`src/elevation.rs`):
- a token elevated through UAC, or a failed check, gets "Restart BuildMed Hub from the Start menu, a desktop shortcut or <the exe>…" (the ADR names only the Start menu, and that shortcut is optional in setup);
- with UAC off or the built-in Administrator account, it warns once and runs, because every app there runs as administrator.

## Files

| File | What it is |
|---|---|
| `upstream/installer.nsi` | Tauri's template, byte for byte, from tag `tauri-bundler-v2.11.1`. Never edit it. Its notice and licence texts (MIT, which we use, and Apache-2.0) are in `upstream/NOTICE.md`, `upstream/LICENSE-MIT` and `upstream/LICENSE-APACHE-2.0`. |
| `installer.nsi` | Our template: upstream plus the changes below, each marked `BuildMed:`. |
| `installer.diff` | The whole diff between the two, kept current by `check_template.py`. |
| `setup-pages.nsh` | First-party: the one-page setup, "Advanced options" and the finish page colours. |
| `install-dir.nsh` | First-party: the checks on the install folder, shared by "Advanced options" and `/D=`. |
| `tests/` | `run_tests.py` builds `install-dir.nsi` and runs the folder checks without elevation. |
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
   - **for now, be a folder of its own directly inside Program Files or Program Files (x86).** The hub is installed for everyone, and its files run elevated (the uninstaller) and as other users. A folder that standard users can write to would let one of them plant code. That covers most folders on other drives, and some folders other apps create inside Program Files, such as Steam's. The ACL check that will allow other folders is #34;
   - have no file and no reparse point in any existing part of its path (checked by name; the handle-based checks are #34/#40);
   - be empty or new, or already hold BuildMed Hub (its exe, and `uninstall.exe` if present, as regular files), so setup never overwrites, and uninstall never deletes, another app's files;
   - stay the previous install's folder while that install exists. Moving the hub means uninstalling it first, or setup would leave a second copy behind one uninstall entry. "Advanced options" greys out the folder then.

   Folder names are checked as typed, before `.` and `..` are resolved, and a `/D=` folder is checked as it appears on the process's real command line (`GetCommandLineW`). NSIS cuts `/D=` out of `$CMDLINE` before `.onInit`, quietly strips characters it can't use and trailing spaces from it, and falls back to the default folder for a relative path, so setup uses the raw value, checked, instead. `tests/run_tests.py` starts the test exe with real `/D=` arguments to prove this. Setup also stops if it can't create the folder or write `uninstall.exe`, before it registers anything.
4. **Shortcuts** follow those boxes. The finish page no longer has a desktop-shortcut box. Passive and silent installs keep upstream's behaviour.
5. **No pause after copying files:** the progress page moves on to the finish page by itself. `MUI_FINISHPAGE_NOAUTOCLOSE` is dropped.
6. **Brand colours** on the header strip and the finish page (`MUI_BGCOLOR`, `MUI_TEXTCOLOR`), with the header image on the right. The setup page hides Back unless the reinstall page came first.
7. **No "Delete the application data" box when uninstalling**, and `/DELETEAPPDATA` is ignored: Tauri's `pages\uninstall-confirm.nsh` isn't included. The uninstaller runs elevated, possibly as another administrator (credentials typed at the UAC prompt), so `%APPDATA%` and HKCU would be the wrong profile. Per-user cleanup, including upstream's HKCU `Run` value, belongs to #23/#37. The machine-wide install-location key (`HKLM\Software\BuildMed\BuildMed Hub`) is removed on every real uninstall.

makensis reports one warning, `choowHowToInstall`, which comes from upstream's own template.

Everything else is upstream's, including the uninstall entry under the product name, the reinstall page, update mode (`/UPDATE`), the WebView2 bootstrapper and downgrade refusal (`allowDowngrades: false` in `tauri.conf.json`).

## Building

From the repo root on Windows: `cargo tauri build` (tauri-cli 2.13.1, which bundles tauri-bundler 2.11.1, plus Trunk 0.22). Compression is zlib, because NSIS's LZMA is CPL-1.0 (ADR 0004).

## Upgrading Tauri

1. Bump `PINNED_TAG` in `check_template.py`, and copy the new upstream `installer.nsi` into `upstream/`.
2. Re-apply the `BuildMed:` changes to `installer.nsi`.
3. Run `python check_template.py --update`, review `installer.diff`, then test install, update and uninstall on Windows.
