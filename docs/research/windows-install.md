# How BuildMed Hub should install on Windows 11

Research of 2026-12-18. The question: how a Tauri 2 launcher should install on Windows 11 at $0, unsigned. The owner wants a setup.exe that suggests the standard folder, lets the player change it, and shows in Settings > Apps > Installed apps with a working Uninstall button.

**Method.** Tauri facts come from its source at the latest release tags: [`tauri-bundler-v2.11.1`](https://github.com/tauri-apps/tauri/tree/tauri-bundler-v2.11.1/crates/tauri-bundler/src/bundle/windows), [`tauri-v2.13.1`](https://github.com/tauri-apps/tauri/blob/tauri-v2.13.1/crates/tauri-utils/src/config.rs) (config) and [`updater-v2.14.1`](https://github.com/tauri-apps/plugins-workspace/tree/updater-v2.14.1/plugins/updater). The NSIS template on `dev` was byte-identical to the v2.11.1 tag on 2026-12-18. Microsoft facts come from Microsoft Learn. **Unverified** marks claims I couldn't trace to a primary source. **Reported** marks claims from vendor forums or from the community.

Short names for the most-cited files:
- `installer.nsi` = <https://github.com/tauri-apps/tauri/blob/tauri-bundler-v2.11.1/crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi>
- `nsis/mod.rs` = <https://github.com/tauri-apps/tauri/blob/tauri-bundler-v2.11.1/crates/tauri-bundler/src/bundle/windows/nsis/mod.rs>
- `config.rs` = <https://github.com/tauri-apps/tauri/blob/tauri-v2.13.1/crates/tauri-utils/src/config.rs>
- `updater.rs` = <https://github.com/tauri-apps/plugins-workspace/blob/updater-v2.14.1/plugins/updater/src/updater.rs>
- Tauri guide = <https://v2.tauri.app/distribute/windows-installer/>

---

## 1. Install locations, UAC and app data (Microsoft)

| Folder | Known folder | Default path | Scope | Needs UAC to write? |
|---|---|---|---|---|
| Program Files | `FOLDERID_ProgramFiles` | `C:\Program Files` | all users | Yes |
| Per-user programs | `FOLDERID_UserProgramFiles` | `%LOCALAPPDATA%\Programs` | one user | No |
| Local app data | `FOLDERID_LocalAppData` | `%LOCALAPPDATA%` (`AppData\Local`) | one user, doesn't roam | No |
| Roaming app data | `FOLDERID_RoamingAppData` | `%APPDATA%` (`AppData\Roaming`) | one user, roams | No |
| ProgramData | `FOLDERID_ProgramData` | `C:\ProgramData` | all users, not per user | Writing needs admin unless an installer opens the folder's ACL (**unverified**) |

- `FOLDERID_UserProgramFiles` is a PERUSER folder with default path `%LOCALAPPDATA%\Programs`, added in Windows 7 ([KNOWNFOLDERID](https://learn.microsoft.com/en-us/windows/win32/shell/knownfolderid)).
- Windows Installer uses that folder for per-user installs. Microsoft gives the usual layout as `%LOCALAPPDATA%\Programs\<ISV name>\<AppName>` ([Installation Context](https://learn.microsoft.com/en-us/windows/win32/msi/installation-context), [Single Package Authoring Example](https://learn.microsoft.com/en-us/windows/win32/msi/single-package-authoring-example)).
- `CSIDL_LOCAL_APPDATA` / `FOLDERID_LocalAppData` is "a data repository for local (nonroaming) applications". `CSIDL_APPDATA` / `FOLDERID_RoamingAppData` "serves as a common repository for application-specific data" and roams. Apps should not write to the profile root ([CSIDL](https://learn.microsoft.com/en-us/windows/win32/shell/csidl)).
- **Where our data goes:** caches, logs, the WebView2 profile, staged downloads and anything large go in `%LOCALAPPDATA%`. Only small settings may roam. Tauri's own defaults already follow this ([PathResolver docs](https://docs.rs/tauri/latest/tauri/path/struct.PathResolver.html)):
  - `app_data_dir` and `app_config_dir` → `%APPDATA%\<identifier>`;
  - `app_local_data_dir`, `app_cache_dir` and `app_log_dir` → `%LOCALAPPDATA%\<identifier>`;
  - the webview's data lives in `app_local_data_dir`.
- **UAC:** every app that needs the administrator token must ask the user's consent. A child process inherits its parent's token. An unsigned program that asks to elevate gets the **yellow** prompt ([How UAC works](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/user-account-control/how-it-works)).
- NSIS `RequestExecutionLevel user` runs the installer without elevation. NSIS's own docs say an installer that writes nothing to system folders or HKLM "should specify _user_ execution level" ([NSIS 4.8.1.37](https://nsis.sourceforge.io/Docs/Chapter4.html)).

## 2. The Uninstall registry key and Settings > Installed apps

| Value | Who documents it | Tauri NSIS writes it? (`installer.nsi` L468–487) |
|---|---|---|
| `DisplayName` | [MS: Uninstall Registry Key](https://learn.microsoft.com/en-us/windows/win32/msi/uninstall-registry-key) | Yes: product name |
| `DisplayIcon` | not in that MS table; widely used (**unverified** on Learn) | Yes: `"<dir>\<app>.exe"` |
| `DisplayVersion` | MS | Yes |
| `Publisher` | MS | Yes: `bundle.publisher` |
| `InstallLocation` | MS | Yes (quoted path) |
| `UninstallString` | MS | Yes: `"<dir>\uninstall.exe"` |
| `QuietUninstallString` | not on Learn (**unverified**) | **No** (`uninstall.exe /S` works anyway) |
| `EstimatedSize` | MS ("set by the Windows Installer") | Yes: launcher folder size in KB, hex DWORD. It doesn't count games. |
| `NoModify` / `NoRepair` | [MS: ARPNOMODIFY](https://learn.microsoft.com/en-us/windows/win32/msi/arpnomodify) | Yes: both `1` |
| `URLInfoAbout`, `URLUpdateInfo`, `HelpLink` | MS | Yes, if `bundle.homepage` is set |
| `ModifyPath` | MS | No |

- **Key path.** Tauri writes `SHCTX\Software\Microsoft\Windows\CurrentVersion\Uninstall\<ProductName>`. `SHCTX` is HKCU in `currentUser` mode and HKLM in `perMachine` mode (`installer.nsi` L77–78, [`context.nsh`](https://github.com/tauri-apps/tauri/blob/tauri-bundler-v2.11.1/crates/tauri-bundler/src/bundle/windows/nsis/includes/context.nsh); `SHCTX` semantics: [NSIS 4.9.2.18](https://nsis.sourceforge.io/Docs/Chapter4.html)). The subkey is the **product name**, not a GUID or the bundle identifier. Renaming the product later leaves an orphan entry.
- **Does a per-user (HKCU) entry show in Installed apps with Uninstall?** Yes, as observed and reported. Microsoft's own WinGet tooling lists HKCU entries as `ARP\User\...` with "Installation scope: User" ([winget-pkgs #485224](https://github.com/microsoft/winget-pkgs/issues/485224), [#493299](https://github.com/microsoft/winget-pkgs/pull/493299)). VS Code's user installer and every Tauri `currentUser` app rely on it. **Unverified on Learn:** I found no Microsoft Learn page that says Settings reads HKCU. The MS "Uninstall Registry Key" page lists only the HKLM path. Uninstalling from HKCU runs the uninstaller as the user, with no UAC.
- **Modify.** `NoModify=1` hides Change/Modify; that is documented for the old Add or Remove Programs ([ARPNOMODIFY](https://learn.microsoft.com/en-us/windows/win32/msi/arpnomodify)). Tauri sets `NoModify=1` and `NoRepair=1` and writes no `ModifyPath`, so players see **Uninstall only**. To get "Modify" you would set `NoModify=0` and point `ModifyPath` at a maintenance UI, from an NSIS hook. Whether Windows 11 Settings shows Modify from `ModifyPath` for a non-MSI app is **unverified**. Our launcher repairs and moves games itself, so Modify adds nothing.
- **What uninstall removes** (`installer.nsi` L563–682):
  - only the files Tauri installed, then a **non-recursive** `RMDir "$INSTDIR"` (L607). A games folder inside the launcher folder therefore survives uninstall, and so does the folder;
  - shortcuts, and the HKCU `Run` autostart value;
  - `%APPDATA%\<identifier>` and `%LOCALAPPDATA%\<identifier>`, but only if the player ticks "Delete app data" or passes `/DELETEAPPDATA` (L655–671).
- Steam's uninstaller deletes its whole install folder, so Steam warns players never to install it straight into a shared folder ([Steam: Uninstall Steam](https://help.steampowered.com/en/faqs/view/3C73-90F9-F600-0266)). Our game uninstaller must delete only what its manifest lists, for the same reason.

## 3. Tauri 2's Windows bundlers

### 3.1 NSIS vs MSI at a glance

| | NSIS (`-setup.exe`) | MSI (WiX) |
|---|---|---|
| Build host | Windows; also Linux and macOS via `cargo-xwin`, "as a last resort" ([guide](https://v2.tauri.app/distribute/windows-installer/)) | **Windows only**: "WiX can only run on Windows systems" (guide) |
| Install scope | `currentUser` (default), `perMachine`, `both` | **perMachine only in Tauri's template**; Windows Installer itself supports per-user packages ([installation context](https://learn.microsoft.com/en-us/windows/win32/msi/installation-context)) ([`main.wxs` L28](https://github.com/tauri-apps/tauri/blob/tauri-bundler-v2.11.1/crates/tauri-bundler/src/bundle/windows/msi/main.wxs#L28)) |
| Folder picker | Yes: `MUI_PAGE_DIRECTORY` (`installer.nsi` L247–249) | Yes: `WixUI_InstallDir` (`main.wxs` L125) |
| Languages | one installer holding every listed language; OS language picked; optional selector (guide; `config.rs` `NsisConfig`) | one MSI **per language** (guide) |
| Hooks | `installerHooks` `.nsh`: pre/post install, pre/post uninstall, pre-finish-page (`config.rs`) | WiX fragments |
| Toolset Tauri downloads | NSIS 3.13 + `nsis_tauri_utils` 0.6.1 (`nsis/mod.rs` L120–151) | WiX **3.14.1** ([`msi/mod.rs` L39–41](https://github.com/tauri-apps/tauri/blob/tauri-bundler-v2.11.1/crates/tauri-bundler/src/bundle/windows/msi/mod.rs#L39-L41)) |

### 3.2 NSIS install modes (`config.rs` `NSISInstallerMode` L1077; `installer.nsi` L158–182, L341–356)

| `installMode` | Elevation | Default folder | Registry |
|---|---|---|---|
| `currentUser` (default) | `RequestExecutionLevel user`: **no UAC** | `%LOCALAPPDATA%\<ProductName>` | HKCU |
| `perMachine` | `RequestExecutionLevel admin`: **UAC every run** | `%ProgramFiles%\<ProductName>` (64-bit for x64 and arm64) | HKLM |
| `both` | `MULTIUSER_EXECUTIONLEVEL Highest`: asks for admin even when the player picks "just me". Tauri's docs say it "will require Administrator access even if the user wants to install it for the current user only" (`config.rs`) | player chooses on an extra page | HKLM or HKCU |

- **Surprise:** Tauri's per-user default is `%LOCALAPPDATA%\<ProductName>`, **not** Microsoft's `%LOCALAPPDATA%\Programs\...` (`installer.nsi` L355). No config option changes it. The default is set in `.onInit` (L313–357), before any hook runs, so changing it needs a custom `template` (`NsisConfig.template`). The alternative is to accept Tauri's folder.
- The folder picker is always shown, except in passive mode (`/P`) and silent mode (`/S`). `/D=<path>` overrides the default. A reinstall or update reuses the folder of the previous install, read from `UninstallString` (L336–356, L698–716).
- The wizard runs: Welcome → License (if `bundle.licenseFile`) → install mode (`both` only) → Reinstall/Uninstall page (if already installed) → Directory → Start-menu folder (only if `startMenuFolder` is set) → Progress → Finish. The Finish page has "Run app" and "Create desktop shortcut" boxes (L225–280).

### 3.3 Branding

All from `config.rs` `NsisConfig`, used in `installer.nsi` L184–217:
- `headerImage`: 150×57 BMP;
- `sidebarImage`: 164×314 BMP on Welcome and Finish;
- `installerIcon`, `uninstallerIcon`, `uninstallerHeaderImage`;
- `BrandingText` is set to `bundle.copyright` (L137).

The look is the classic NSIS Modern UI 2 wizard. A fully custom-styled setup would need a custom `.nsi` template or nsDialogs pages.

### 3.4 Shortcuts

- The Start-menu shortcut is always created in `$SMPROGRAMS` (per-user in `currentUser` mode). `startMenuFolder` adds a subfolder (`config.rs`; `installer.nsi` L489–492).
- The desktop shortcut is a Finish-page checkbox. Passive and silent installs create it automatically, unless `/NS` is passed (L270–271, L494–499).
- Updates keep the shortcuts: the uninstall step skips them when `/UPDATE` is passed (L611–637).
- Shortcuts get the bundle identifier as their AppUserModelID ([`shell.nsh`](https://github.com/tauri-apps/tauri/blob/tauri-bundler-v2.11.1/crates/tauri-bundler/src/bundle/windows/nsis/includes/shell.nsh)).

### 3.5 WebView2 (`config.rs` `WebviewInstallMode` L1257; guide)

| `webviewInstallMode` | Installer size added | Needs internet | Note |
|---|---|---|---|
| `downloadBootstrapper` (default, `silent: true`) | 0 MB | yes | |
| `embedBootstrapper` | ~1.8 MB | yes | |
| `offlineInstaller` | ~127 MB | no | |
| `fixedRuntime` | ~180 MB | no | the app ships its own WebView2 and must update it itself |
| `skip` | 0 | | the app fails if the runtime is missing |

- On Windows 10 (April 2018 and later) and Windows 11, "the WebView2 runtime is distributed as part of the operating system" (guide).
- The installer checks the `EdgeUpdate` registry keys and skips the install if the runtime is present. Update runs (`/UPDATE`) never install it ([`webview2.nsh`](https://github.com/tauri-apps/tauri/blob/tauri-bundler-v2.11.1/crates/tauri-bundler/src/bundle/windows/nsis/includes/webview2.nsh)).
- `bundle.windows.minimumWebview2Version` makes the installer update an older runtime through the Edge updater (same file).

### 3.6 Self-update with `tauri-plugin-updater` (`updater.rs` L1009–1123; [`config.rs`](https://github.com/tauri-apps/plugins-workspace/blob/updater-v2.14.1/plugins/updater/src/config.rs))

- The updater downloads the **whole** new `-setup.exe` (or `.msi`) and verifies its signature.
- It starts the installer with `ShellExecuteW("open", …)` and arguments `/P /UPDATE /R /ARGS …`, then calls `std::process::exit(0)` (L1037–1050). Passive mode is the default `windows.installMode`; `basicUi` and `quiet` are the other options.
- In update mode the installer **skips the old uninstaller** for an existing NSIS install ([`reinstall.nsh` L200–211](https://github.com/tauri-apps/tauri/blob/tauri-bundler-v2.11.1/crates/tauri-bundler/src/bundle/windows/nsis/includes/pages/reinstall.nsh#L200-L211)) and writes the new files over the old ones in the **same folder**. Files a release drops are not removed automatically. It and relaunches the app as the normal user with `nsis_tauri_utils::RunAsUser` (`installer.nsi` L516–526).
- **UAC on every update?** It depends on the install mode:
  - `currentUser`: the installer is `RequestExecutionLevel user`, so there is **no prompt**.
  - `perMachine`: the installer is `RequestExecutionLevel admin`, so **every self-update shows a UAC prompt**. Because the build is unsigned, the prompt is the yellow "Unknown publisher" one. In `quiet` mode, the plugin itself warns that it "Requires admin privileges if the installer does" ([`config.rs` L14–23](https://github.com/tauri-apps/plugins-workspace/blob/updater-v2.14.1/plugins/updater/src/config.rs#L14-L23)).
  - MSI is always per-machine, so `msiexec /i … /passive` also elevates on every update.
- The update target is chosen at compile time: `x86_64` or `aarch64` ([`updater.rs` L1782–1787 on `dev`](https://github.com/tauri-apps/plugins-workspace/blob/dev/plugins/updater/src/updater.rs)). An x64 build running on Arm keeps fetching x64 updates.
- **Reported, not verified on Learn:** SmartScreen keys on the Mark-of-the-Web that browsers add to downloads. A file the app downloads itself carries no MotW, so unsigned **updates** shouldn't trigger SmartScreen; only the first setup.exe a tester downloads in a browser should ([MS Q&A summary](https://learn.microsoft.com/en-us/answers/questions/5683038/annoying-block-in-place-on-downloaded-files)).

### 3.7 Licences (against AGENTS.md's list)

| Component | Ships to players? | Licence | Fits? |
|---|---|---|---|
| NSIS core, stubs, plug-ins (`NSISdl`, `System`, `nsDialogs`, `StartMenu`) | yes, inside setup.exe | zlib/libpng ([NSIS licence](https://nsis.sourceforge.io/License); [COPYING](https://github.com/kichik/nsis/blob/master/COPYING)) | yes |
| NSIS **LZMA** module: Tauri's **default** compression (`SetCompressor /SOLID lzma`, `installer.nsi` L10–15; default in `config.rs` L1067) | yes: the decompressor is in the stub | **CPL-1.0** with an exception: linking doesn't subject your code to CPL, but changes to the LZMA files stay CPL ([NSIS licence](https://nsis.sourceforge.io/License)) | **not on our list → owner ruling**, or set `compression: "zlib"` (zlib/libpng) |
| NSIS bzip2 module | only if `compression: "bzip2"` | bzip2 licence (BSD-style) | not literally on the list |
| `nsis_tauri_utils.dll` | yes | MIT OR Apache-2.0 ([Cargo.toml](https://github.com/tauri-apps/nsis-tauri-utils/blob/dev/Cargo.toml)) | yes |
| `NSIS-ApplicationID`, `nsProcess` plugins | **no:** used by Tauri **v1** only ([v1 bundler](https://github.com/tauri-apps/tauri/blob/tauri-bundler-v1.5.0/tooling/bundler/src/bundle/windows/nsis.rs#L38)). Tauri 2 uses COM calls and the Restart Manager instead (`shell.nsh`, `process.nsh`) | n/a | n/a |
| WiX 3.14.1 (what Tauri uses) | the build tool doesn't ship | MS-RL ([wix3 LICENSE](https://github.com/wixtoolset/wix3/blob/develop/LICENSE.TXT)) | build-only, fine |
| WiX v4/v5/v6 | build tool | MS-RL source, plus the **Open Source Maintenance Fee** EULA on binaries since 2025-03-19 (first in v6.0.0). Payable by users with ≥ US$10k annual revenue who use it for revenue ([OSMFEULA](https://github.com/wixtoolset/wix/blob/main/OSMFEULA.txt), [commit 4d3f7c8](https://github.com/wixtoolset/wix/commit/4d3f7c8cf)) | n/a to Tauri today |
| WiX content inside a Tauri MSI | yes | Tauri's template uses no `util:` custom actions, so no WiX custom-action DLL is embedded (`main.wxs`). The WixUI dialog definitions and default bitmaps are compiled in. Whether they carry MS-RL obligations is **unverified**. The MSI is executed by Windows Installer, which is part of Windows. | likely fine; unverified |

- Correction to `launcher-updater.md` ("WiX (MS-RL plus a fee)"): the fee applies to WiX v6 binaries, and only for revenue ≥ US$10k. Tauri uses WiX 3.14, which has no fee.

## 4. MSIX at $0

- **Unsigned MSIX** installs only through `Add-AppxPackage -AllowUnsigned`, on Windows 11. The manifest needs a special OID in `Publisher`. If the package contains executables, "you'll need to run PowerShell as administrator" because it "must be installed for all users". Microsoft adds: "Don't use this feature to distribute your app widely" ([Unsigned MSIX](https://learn.microsoft.com/en-us/windows/msix/package/unsigned-package)).
- **Self-signed MSIX:** each tester must import our certificate into `LocalMachine\TrustedPeople` from an elevated PowerShell. Otherwise the install fails with `0x800B0109` ([MSIX troubleshooting](https://learn.microsoft.com/en-us/windows/msix/msix-troubleshooting-guide), [signing guide](https://learn.microsoft.com/en-us/windows/msix/package/sign-msix-package-guide)). Sideloading is on by default since Windows 10 2004, so Developer Mode isn't needed.
- **One-click web install is off:** `ms-appinstaller:` links have been disabled by default since December 2023, after malware abuse. Players must download the file first ([MSRC blog](https://www.microsoft.com/en-us/msrc/blog/2023/12/microsoft-addresses-app-installer-abuse), [feature status](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/distribution-feature-status)).
- **How packaging fits a launcher** ([How packaged desktop apps run](https://learn.microsoft.com/en-us/windows/msix/desktop/desktop-to-uwp-behind-the-scenes)):
  - The app installs to `C:\Program Files\WindowsApps\<full name>`, read-only and locked. The launcher can't patch its own files; only App Installer or Store updates change them.
  - Writes "outside the package" are "allowed if the user has permissions". So games in `D:\Games\MedSim` are real files.
  - Writes under `AppData` and HKCU from a packaged app are redirected to a private per-package store. Those are deleted on uninstall, and other processes may not see them (a game reading the launcher's config, for example).
- **Updates:** App Installer auto-update is driven by an `.appinstaller` file (`OnLaunch`, `HoursBetweenUpdateChecks`, `ShowPrompt`, `UpdateBlocksActivation`), on Windows 10 2004 and later ([Auto-update](https://learn.microsoft.com/en-us/windows/msix/app-installer/auto-update-and-repair--overview)). It replaces `tauri-plugin-updater` and Tauri doesn't produce MSIX itself. **Unverified:** Tauri's guide lists no MSIX target.
- **Verdict:** not worth it for testers at $0. It means admin PowerShell or a certificate import per tester, a second update system, and AppData/registry virtualisation surprises. Its benefits (clean uninstall, Store) need a trusted signature anyway. Revisit only with Store distribution.

## 5. What the big launchers do

| Launcher | Launcher default folder | Games default folder | Scope / UAC | Source |
|---|---|---|---|---|
| Steam | `C:\Program Files (x86)\Steam\` | `…\Steam\steamapps\common\`; more libraries via Settings > Storage | per-machine install (UAC once). **Reported:** the *Steam Client Service* (`SteamService.exe`) lets Steam install and update games under Program Files without prompting | [Steam: Moving a Steam installation](https://help.steampowered.com/en/faqs/view/4BD4-4528-6B2E-8327); service: reported ([Steam forum](https://steamcommunity.com/discussions/forum/1/4300317773581693898/)) |
| Epic Games Launcher | legacy: `C:\Program Files\Epic Games\Launcher\…`; **"Epic Games Launcher Preview": `C:\Users\<user>\AppData\Local\Epic Games\Launcher\`** (per-user) | `C:\Program Files\Epic Games\<Game>` | the legacy launcher is per-machine; how game installs avoid repeated UAC is **unverified** | Epic support pages (search snippets; direct fetch returned 403): [change default path](https://www.epicgames.com/help/en-US/c-202300000001639/c-Trending_0/how-to-change-the-default-installation-path-for-the-epic-games-launcher-a202300000014246), [move a game](https://www.epicgames.com/help/en-US/c-Category_EpicGamesStore/c-EpicGamesStore_LauncherSupport/how-to-move-an-installed-game-from-the-epic-games-launcher-to-another-directory-on-your-computer-a000084687) |
| Battle.net | `C:\Program Files (x86)\Blizzard Battle.net desktop app` (older: `…\Battle.net`) | `C:\Program Files (x86)\<Game>`; data in `C:\ProgramData\Battle.net` | per-machine. **Reported:** a background "Agent" in ProgramData does the installs | [Blizzard: Compatibility Mode](https://us.support.blizzard.com/en/help/article/32532), [Uninstalling Battle.net](https://us.support.blizzard.com/en/help/article/30304) |
| EA app | `C:\Program Files\Electronic Arts\EA Desktop\EA Desktop` (can't be changed in the UI) | `C:\Program Files\EA Games` (**reported**) | per-machine, with an `EABackgroundService.exe` service | [EA help](https://help.ea.com/en/articles/platforms/ea-app-download-install-update/); games folder: [EA forums](https://answers.ea.com/t5/Technical-Issues-PC/Where-is-the-game-s-folder/td-p/13647165) |
| Ubisoft Connect | `C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher` | `…\Ubisoft Game Launcher\games\<Game>` | per-machine; how it avoids UAC is **unverified** | [Ubisoft Help 000063991](https://www.ubisoft.com/en-us/help/connectivity-and-performance/article/finding-the-installation-location-for-your-ubisoft-game/000063991) |
| Riot Client | **`C:\Riot Games\Riot Client`**: drive root, outside Program Files | `C:\Riot Games\<Game>` | games outside Program Files; the Vanguard anti-cheat is separate, in `C:\Program Files\Riot Vanguard` | [Riot: Configure your firewall](https://support.riotgames.com/en-us/riot/security/configure-your-firewall), [Fix My League](https://support-leagueoflegends.riotgames.com/hc/en-us/articles/115002832247-Fix-My-League-The-First-Steps-to-Tech-Help) |
| RSI Launcher | `C:\Program Files\Roberts Space Industries\RSI Launcher` | `C:\Program Files\Roberts Space Industries\StarCitizen\<LIVE/PTU>`; "Library folder" can be changed | per-machine; logs in `%APPDATA%\rsilauncher` | [RSI: Install the launcher](https://support.robertsspaceindustries.com/hc/en-us/articles/115013373508-Install-the-RSI-Star-Citizen-Launcher), [Error 8001/8004](https://support.robertsspaceindustries.com/hc/en-us/articles/360012273294-Error-Code-8001-8004), [Launcher 2.0](https://robertsspaceindustries.com/en/comm-link/transmission/19818-Introducing-The-RSI-Launcher-20) |

**Pattern.** The old launchers install per-machine into Program Files. They put games there too, and keep a privileged helper service so updates don't prompt. Steam is the clearest case, though its service is only reported. Writing such a service is a system-level component. It needs signing to be trusted, and it is out of scope at $0. Two launchers step around it:
- Riot puts games at `C:\Riot Games`. **Unverified:** standard users can create folders at the root of C:, and Riot depends on that.
- Epic's newer Preview launcher installs per-user into `%LOCALAPPDATA%`.

## 6. Arm64 Windows 11

- Windows 11 on Arm emulates **x86 and x64** apps; Windows 10 on Arm emulates only x86. Prism, the emulator since 24H2, is faster. Emulation is user-mode only, so drivers must be Arm64 ([How emulation works on Arm](https://learn.microsoft.com/en-us/windows/arm/apps-on-arm-x86-emulation)). An x64 Tauri build therefore runs on Arm, emulated.
- Tauri builds native Arm64 with `rustup target add aarch64-pc-windows-msvc`, then `tauri build --target aarch64-pc-windows-msvc`. Visual Studio's "MSVC v143 – VS 2022 C++ ARM64 build tools" must be installed. "The NSIS installer itself will still be x86 running on the ARM machine via emulation. The app itself will be a native ARM64 binary" (guide). The default NSIS `installerTarget` is `x86-unicode` (`config.rs` L1101).
- Tauri's WiX template supports `arm64` and installs to `ProgramFiles64Folder` (`main.wxs` L1–12).
- **Unverified:** whether an emulated x64 WebView2 host performs well on Arm.
- MedSim itself is x64 Unreal and will run emulated, which is its own question for `medsim-unreal`.

## Also relevant: Smart App Control can block unsigned testers outright

- Windows 11 Smart App Control blocks an app that the cloud service can't call safe **and** that is unsigned. "There is currently no way to bypass Smart App Control protection for individual apps." The only options are to turn SAC off or to sign the app ([SAC FAQ](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions)).
- SAC starts in evaluation mode on clean installs and either switches on or off. Testers whose SAC is **on** won't get a "Run anyway" button.
- Microsoft says Artifact Signing Public Trust is designed to support SAC (same FAQ). This strengthens the existing plan to sign once customers arrive. Testers should know to check Windows Security > App & browser control > Smart App Control.

---

## Recommendation

1. **Installer: Tauri's NSIS bundler, `installMode: "currentUser"`.**
   - No UAC at install, at uninstall, or on any self-update.
   - Works with `tauri-plugin-updater` as-is, and can be built on Linux CI.
   - The folder picker, Start-menu shortcut, optional desktop shortcut and an HKCU Uninstall entry (Uninstall button, version, publisher, icon, size) all come out of the box.
   - Settings would show Uninstall only, with no Modify button. That is fine: repair and move belong in the launcher.
2. **Launcher folder.**
   - Suggest `%LOCALAPPDATA%\Programs\BuildMed Hub`, Microsoft's per-user standard. This needs a one-line change in a custom `.nsi` template (`installer.nsi` L355), to be re-diffed against upstream on each Tauri upgrade.
   - The zero-maintenance fallback is Tauri's own `%LOCALAPPDATA%\BuildMed Hub`.
   - Set `bundle.publisher` to "BuildMed" and `homepage`, and keep the product name stable, because it is the Uninstall key's name.
3. **App data.** Settings go in `%APPDATA%\<identifier>`. Caches, logs, WebView2 data and download staging go in `%LOCALAPPDATA%\<identifier>`. These are Tauri's defaults.
4. **Games.** The default library is `%LOCALAPPDATA%\BuildMed\Games\<Product>`: per-user, no UAC, outside the launcher folder so a launcher reinstall never touches it. The launcher asks per product and lets the player pick any folder, for example `D:\Games\BuildMed`.
   - If the player picks a folder they can't write to (such as `C:\Program Files`), the launcher says so and asks for another. No helper service at $0.
   - Stage downloads on the target drive.
   - Game uninstall deletes only the files in that product's manifest, never `RMDir /r` on a player-chosen folder.
   - A `C:\BuildMed` root library in Riot's style is an option, but whether standard users can create it is unverified.
5. **Compression.** Set `bundle.windows.nsis.compression: "zlib"`, unless the owner rules that NSIS's LZMA module (CPL-1.0 with linking exception) is acceptable. The size cost on a ~10 MB launcher is small (**unverified**: measure on the first build).
6. **WebView2.** Keep `downloadBootstrapper` (0 MB). Windows 11 already ships the runtime.
7. **Arm64.** Ship x64 first; it runs emulated. Add an `aarch64-pc-windows-msvc` build and a `windows-aarch64` updater entry when an Arm tester appears.
8. **No MSI.** It is per-machine only, so every update needs UAC, and it builds only on Windows.
9. **No MSIX.** It needs admin PowerShell or a certificate import per tester, App Installer updates in place of ours, and AppData/registry virtualisation.
