# Launcher, Updater, Delta Patching & Hosting Research (Topic C)

> **Context:** Windows-only Unreal Engine 5 commercial closed-source product (~1.4 GB packaged, ~1.3 GB zipped, single `.exe` folder), distributed outside Steam, currently $0 hosting spend, future multi-product launcher/hub.
> **Licence constraint for anything shipped to players:** First-party or **MIT, BSD, Apache-2.0, ISC, or zlib** only. No GPL, LGPL, AGPL, MPL-unless-noted, share-alike, non-commercial, or paid licences.
> **Verification date:** `2026-12-02` (all repo release tags, LICENSE files, pricing tiers, and ToS pages checked on this date).

---

## Summary Table

### Part 1A — App Installers & Updaters

| Name | Licence (from repo/official page) | Ships-OK? | Multi-GB / UE5 Fit |
| :--- | :--- | :--- | :--- |
| **Velopack** (`velopack/velopack`) | MIT | **Yes** | **Moderate** — active, zstd deltas, but zstd delta has a **2 GB single-file cap** and default installs to `%LocalAppData%`; fine for launcher self-update, fragile if a single UE `.pak`/`.ucas` exceeds 2 GB. |
| **Squirrel.Windows** (`Squirrel/Squirrel.Windows`) | MIT | **Yes** | **Poor** — unmaintained (last release 2020-09-27), ZIP/NuGet 2–4 GB issues, `bsdiff` OOMs on large blobs, `%LocalAppData%\SquirrelTemp` bloat. |
| **WinSparkle** (`vslavik/winsparkle`) | MIT | **Yes** | **Moderate (launcher only)** — active C++ Appcast updater, **no built-in delta patching** (downloads full installer/archive). |
| **NetSparkle** (`NetSparkleUpdater/NetSparkle`) | MIT | **Yes** | **Moderate (launcher only)** — active C# Appcast updater, **no built-in binary delta** (downloads full `.exe`/`.msi`/`.zip`). |
| **Tauri Updater Plugin** (`tauri-plugin-updater`) | MIT OR Apache-2.0 | **Yes** | **Good (launcher self-update)** — active, signed manifest updates; **no built-in delta** (downloads full launcher installer, ~5–15 MB, while custom Rust code handles game chunks). |
| **Electron `autoUpdater` / `electron-updater`** | MIT | **Yes** | **Mixed** — `electron-updater` NSIS `.blockmap` works for launcher self-update, **poor for 1.3 GB compressed game archives** (7z dictionary shifts invalidate 80–90% of blocks). |
| **MSIX / App Installer** | First-party Windows OS format / Microsoft tooling | **Yes** | **Poor for $0 budget** — handles 25–100+ GB & 64 KB block-map deltas natively, **but sideloading outside Microsoft Store strictly requires a paid trusted code-signing cert** (~$10/mo Azure Artifact Signing or $150–$500+/yr OV cert). |
| **Inno Setup** (`jrsoftware/issrc`) | Custom permissive (**Inno Setup License**, zlib-like; optional commercial support) | **Caveat** (permissive, not literally SPDX MIT/BSD/Apache/ISC/zlib) | **Good (initial installer only)** — active, handles >2 GB via LZMA2/disk spanning, **no delta patching**. |
| **NSIS** | **zlib/libpng** (core/plugins) + **bzip2** + **CPL-1.0 w/ Special Exception** (LZMA module) | **Yes** (if unmodified LZMA module; pure zlib if avoiding LZMA) | **Moderate (initial installer only)** — active, tiny ~34 KB stub, legacy 2 GB single-block limits require split/external archives for >2 GB, **no delta patching**. |
| **WiX Toolset** (`wixtoolset/wix`) | **MS-RL** (reciprocal) + **OSMF** commercial fee (>$10k/yr org revenue) | **No** | **Poor** — fails licence rule (MS-RL reciprocal + OSMF fee if Burn/custom actions ship) and `.cab` files hit a **2 GB per-CAB limit**. |

### Part 1B — Launcher UI Shells

| Name | Licence (from repo/official page) | Ships-OK? | Fit (Size, RAM, Windows UE Launcher) |
| :--- | :--- | :--- | :--- |
| **Tauri** (`tauri-apps/tauri`) | MIT OR Apache-2.0 | **Yes** | **Best overall** — ~3–15 MB binary, ~40–80 MB idle RAM (OS WebView2), <500 ms cold start, Rust backend ideal for fast hashing/chunking/HTTP range downloads. |
| **Electron** (`electron/electron`) | MIT | **Yes** | **Fair** — ~100–200+ MB binary, ~150–400+ MB RAM, 2–5 s cold start; fast web UI iteration, heavy footprint. |
| **Rust + `egui`** (`emilk/egui`) | MIT OR Apache-2.0 | **Yes** | **Good (minimalist)** — ~2–5 MB binary, tiny RAM, immediate-mode UI (great utility launcher, less standard desktop polish/accessibility). |
| **Rust + `iced`** (`iced-rs/iced`) | MIT | **Yes** | **Good** — ~6–15+ MB binary, low RAM (~30–60 MB), pure Rust Elm-style retained UI, no WebView2 dependency. |
| **Rust + `Slint`** (`slint-ui/slint`) | Triple: GPLv3 / **Royalty-free 2.0** (requires `AboutSlint` badge) / Paid Commercial | **No** | Fails strict allowlist (free proprietary tier is a custom Royalty-free attribution licence, not MIT/BSD/Apache/ISC/zlib). |
| **C# + WPF** (`dotnet/wpf`) | MIT | **Yes** | **Good** — Windows-only, <5 MB framework-dependent or ~40–70 MB self-contained, mature ecosystem (e.g. Playnite). |
| **C# + WinUI 3** (`microsoft/microsoft-ui-xaml`) | MIT | **Yes** | **Fair** — Windows 10/11 native look, ~30–50+ MB self-contained unpackaged footprint, heavier Windows App SDK packaging story. |
| **C# + Avalonia** (`AvaloniaUI/Avalonia`) | MIT | **Yes** | **Good** — ~30–60 MB self-contained (smaller with NativeAOT/trimming), cross-platform if expanding beyond Windows later. |
| **Qt** (`qt/qtbase`) | GPL-2.0 / GPL-3.0 / **LGPL-3.0** / Paid Commercial | **No** | Fails strict allowlist (LGPL, GPL, and paid commercial licences are all banned). |
| **Unreal Engine itself** | Epic EULA (5% royalty >$1M gross/product) | **Yes** | **Poor** — empty packaged Windows build is ~300–350 MB (~200 MB stripped), heavy GPU/VRAM use, `ChunkDownloader` is for in-game `.pak` streaming rather than multi-product launcher self-update. |

### Part 1C — Delta / Chunking Engines & Algorithms

| Name | Licence (from repo/official page) | Ships-OK? | Multi-GB Payload Fit |
| :--- | :--- | :--- | :--- |
| **bsdiff / bspatch** (`mendsley/bsdiff`) | BSD-2-Clause | **Yes** | **No** — `max(17n, 9n+m)` diff RAM (~22–24 GB RAM for 1.4 GB file!) and `n+m` apply RAM; unmaintained upstream (`v4.3`). |
| **Courgette** (Chromium) | BSD-3-Clause | **Yes** | **No** — deprecated/removed in Chromium; ~10× `(old+new)` RAM; executables only, not UE `.pak`/`.ucas` assets. |
| **Zucchini** (Chromium `components/zucchini`) | BSD-3-Clause | **Yes** | **Niche (EXEs/DLLs only)** — active Chromium successor to Courgette; smallest patches on PE binaries, does not solve multi-GB asset packs. |
| **`open-vcdiff`** (`google/open-vcdiff`) | Apache-2.0 | **Yes** | **Poor** — unmaintained since 2014 (`0.8.4`); generic RFC 3284 VCDIFF superseded by `xdelta3`/`HDiffPatch`. |
| **`puffin`** (Chromium/Android `external/puffin`) | BSD-3-Clause | **Yes** | **Niche** — specialized for re-compressing `deflate` streams (`.zip`/`.apk`), not UE IoStore/`.ucas` or zstd packs. |
| **`zstd --patch-from`** (`facebook/zstd`) | Dual **BSD-3-Clause** OR GPLv2 | **Yes** (elect BSD-3-Clause) | **Good (with <2 GB file split)** — very fast, matches/beats `bsdiff` patch size, bounded window RAM, but max long-distance window (`--long=31`) is 2 GiB. |
| **`xdelta3`** (`jmacd/xdelta`) | Apache-2.0 (3.x; note 1.x was GPL) | **Yes** | **Good** — active (`v3.2.2`), streaming sliding window (64 MiB default `-B`), very fast, low bounded RAM; larger patches than `HDiffPatch` on shifted binaries. |
| **`HDiffPatch`** (`sisong/HDiffPatch`) | MIT | **Yes** | **Best single-patcher** — active (`v5.1.3`), built for multi-GB games & directory diffs, streaming mode (`-s`) keeps RAM bounded, fast, small patches. |
| **`librsync`** (`librsync/librsync`) | **LGPL-2.1** | **No** | Fails licence rule (LGPL-2.1 banned). |
| **FastCDC** (e.g. `nlfiedler/fastcdc-rs`, `jotfs/fastcdc-go`) | MIT (`fastcdc-rs`), Apache-2.0 (`fastcdc-go`) | **Yes** | **Best for CDN chunking** — >300 MB/s–1+ GB/s throughput, near-zero RAM, turns updates into static HTTP range/chunk fetches; requires uncompressed or chunk-aligned UE assets. |
| **`casync`** (`systemd/casync`) | **LGPL-2.1+** | **No** | Fails licence rule (LGPL-2.1) + unmaintained (`v2`, 2017) + Linux-focused. |
| **`desync`** (`folbricht/desync`) | BSD-3-Clause | **Yes** | **Best off-the-shelf CAS chunker** — active (`v1.1.5`), Go, `casync`-compatible, zstd chunks, static S3/R2/HTTP serving, concurrent streaming, in-place seed reuse. |
| **itch.io `wharf` / `butler`** (`itchio/wharf`, `itchio/butler`) | MIT | **Yes** | **Excellent reference/engine** — active (`butler v15.32.0`), 64 KiB rsync block matching (<256 MB RAM) + optional `bsdiff` `rediff`, built specifically for multi-GB games. |

### Part 1D — Open-Source Game Launchers (Reference / Study)

| Name | Licence | Ships-OK? | Study Value |
| :--- | :--- | :--- | :--- |
| **Heroic Games Launcher** | **GPL-3.0-only** | **No** | Study-only: Electron/React multi-store UI, download queue & runner orchestration. |
| **Lutris** | **GPL-3.0-or-later** | **No** | Study-only: Linux-centric Python/GTK multi-runner manifest design. |
| **Legendary** | **GPL-3.0-or-later** | **No** | Study-only: clean CLI reference for chunked game manifests, resuming, and repair/verify flows. |
| **itch app** (`itchio/itch`) | MIT | **Yes** | Production desktop launcher (Electron + Go `butler` daemon) under MIT. |
| **Playnite** (`JosefNemec/Playnite`) | MIT | **Yes** | Active C#/WPF multi-game library hub architecture under MIT. |

### Part 2 — Distribution & Hosting ($0 vs Paid)

| Service | Free Tier | 100× 1.3 GB Installs (130 GB) | 1,000× 1.3 GB Installs (1,300 GB) | 100× 200 MB Patches (20 GB) | 1,000× 200 MB Patches (200 GB) | Game CDN / ToS Verdict |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **GitHub Releases (Public)** | $0 (no bandwidth cap stated) | **$0.00** | **$0.00** | **$0.00** | **$0.00** | **High ToS risk at scale** — <2 GiB/asset limit; requires **public repo**; API 60 req/hr unauth; AUP forbids using GitHub as a generic CDN/binary backend. |
| **Cloudflare R2** | 10 GB/mo, 1M Class A, 10M Class B, **$0 egress** | **$0.00** | **$0.00** | **$0.00** | **$0.00** | **Best $0 backend** — $0 egress; explicitly part of Developer Platform for large files/assets. |
| **Backblaze B2 (Direct)** | 10 GB storage free; free egress = 3× avg storage | **$1.24/mo** *(if 2 GB stored; $1.00 if 10 GB stored)* | **$12.94/mo** *(if 2 GB stored; $12.70 if 10 GB stored)* | **$0.14/mo** *(if 2 GB stored; $0.00 if ≥6.7 GB stored)* | **$1.94/mo** *(if 2 GB stored; $1.70 if 10 GB stored)* | **OK direct** — $6.95/TB/mo storage, $0.01/GB over 3× egress; free API reads. |
| **Backblaze B2 + Cloudflare Proxy** | 10 GB free B2; Bandwidth Alliance waives B2->CF egress | $0.00 (on CF Free) | $0.00 (on CF Free) | $0.00 (on CF Free) | $0.00 (on CF Free) | **Violates CF CDN Terms** — CF Service-Specific Terms forbid serving disproportionate large non-HTML files on Free/Pro/Business CDN without R2/Stream/Enterprise. |
| **Bunny CDN (Standard / Volume)** | None ($1.00/mo min spend; 14-day trial) | **$1.30/mo** *(Std EU/NA)* / **$1.00/mo** *(Vol)* | **$13.00/mo** *(Std EU/NA)* / **$6.50/mo** *(Vol)* | **$1.00/mo** *(min)* | **$2.00/mo** *(Std)* / **$1.00/mo** *(Vol)* | **Explicitly OK** — markets "Game Delivery" & "Software Distribution"; $0.005–$0.01/GB (EU/NA). |
| **AWS S3 / CloudFront** | 100 GB/mo general egress; **1 TB/mo CloudFront egress** | **~$0.05/mo** *(via CF)* / **~$2.75/mo** *(S3 direct)* | **~$25.55/mo** *(via CF)* / **~$108.05/mo** *(S3 direct)* | **~$0.05/mo** *(both)* | **~$0.05/mo** *(via CF)* / **~$9.05/mo** *(S3 direct)* | **OK** — CloudFront 1 TB always-free tier covers up to ~769 full installs/mo before paying ~$0.085/GB. |
| **Azure Blob Storage** | 100 GB/mo egress | **~$2.65/mo** | **~$104.44/mo** | **~$0.04/mo** | **~$8.74/mo** | **OK** — $0.018/GB storage (Hot LRS) + $0.087/GB Zone 1 egress after 100 GB. |
| **Google Cloud Storage** | 1 GB/mo (Premium) / 200 GB/mo (Standard Tier) | **~$15.52/mo** *(Prem)* / **~$0.04/mo** *(Std)* | **~$155.92/mo** *(Prem)* / **~$93.54/mo** *(Std)* | **~$2.32/mo** *(Prem)* / **~$0.04/mo** *(Std)* | **~$23.92/mo** *(Prem)* / **~$0.04/mo** *(Std)* | **OK** — highest egress ($0.12/GB Premium, $0.085/GB Standard Tier after 200 GB). |
| **itch.io Hosting** | **$0/mo** storage & bandwidth | **$0.00** | **$0.00** | **$0.00** | **$0.00** | **OK via itch.io platform** — 1 GB web upload / **30 GB** via `butler`; cannot be used as an unbranded raw CDN for a standalone external launcher. |

---

## Part 1: Open-Source Building Blocks

### 1.1 App Installers & Updaters

#### Velopack (`velopack/velopack`)
- **Licence:** MIT — [velopack/LICENSE](https://github.com/velopack/velopack/blob/develop/LICENSE). **Ships-OK: Yes.**
- **Language:** C# (installer/CLI), Rust (native bootstrapper/tooling), client SDKs in C#, C++, Rust, JS, Python.
- **Maintenance:** Very active; latest release `1.2.161` on `2026-09-29` ([GitHub Releases](https://github.com/velopack/velopack/releases)).
- **Multi-GB handling:** Mixed. Velopack is the modern successor to Squirrel.Windows and supports zstd-compressed delta packages, automatic fallback to full package download on delta failure, and optional WiX MSI generation ([Velopack Docs](https://docs.velopack.io/)). **Hard limit:** Velopack's zstd delta generator enforces a **2 GB single-file limit** (any single asset >2 GB cannot be delta-patched), packages >4 GB require Zip64, and default installs extract per-user into `%LocalAppData%\{packId}`. Good for updating a small launcher executable; risky as a monolithic wrapper for UE5 games if `.pak`/`.ucas` files approach or exceed 2 GB.

#### Squirrel.Windows (`Squirrel/Squirrel.Windows`)
- **Licence:** MIT — [Squirrel.Windows/COPYING](https://github.com/Squirrel/Squirrel.Windows/blob/develop/COPYING). **Ships-OK: Yes.**
- **Language:** C++ / C#.
- **Maintenance:** Unmaintained; latest release `2.0.1` on `2020-09-27` ([GitHub Releases](https://github.com/Squirrel/Squirrel.Windows/releases)). The prominent fork `clowd/Clowd.Squirrel` (`2.11.1`, `2023-11-14`) is archived in favor of Velopack.
- **Multi-GB handling:** Poor. Uses `.nupkg` (ZIP) archives and `bsdiff` deltas; hits 2–4 GB ZIP/NuGet limits without Zip64, spikes RAM/hangs during `bsdiff` on large binary blobs, and leaves/stages multi-GB temporary files in `%LocalAppData%\SquirrelTemp`.

#### WinSparkle (`vslavik/winsparkle`)
- **Licence:** MIT — [winsparkle/COPYING](https://github.com/vslavik/winsparkle/blob/master/COPYING). **Ships-OK: Yes.**
- **Language:** C++ (with C API usable from C++/Rust/C#).
- **Maintenance:** Active; latest release `v0.9.4` on `2026-07-21` ([GitHub Releases](https://github.com/vslavik/winsparkle/releases)).
- **Multi-GB handling:** Full-download only. WinSparkle fetches an RSS Appcast XML feed and downloads a full `.exe`/`.msi` installer to launch. It has **no native binary delta patching**, and large >2 GB payloads require ensuring 64-bit `length` handling in Appcast feeds. Fine only for self-updating a lightweight launcher binary.

#### NetSparkle (`NetSparkleUpdater/NetSparkle`)
- **Licence:** MIT — [NetSparkle/LICENSE.md](https://github.com/NetSparkleUpdater/NetSparkle/blob/develop/LICENSE.md). **Ships-OK: Yes.**
- **Language:** C# (.NET, WPF/WinForms/Avalonia UI support).
- **Maintenance:** Active; latest release `3.1.0` on `2026-05-05` ([GitHub Releases](https://github.com/NetSparkleUpdater/NetSparkle/releases)).
- **Multi-GB handling:** Full-download only. Like WinSparkle, it parses Appcast feeds and downloads `.exe`/`.msi`/`.zip` payloads with Ed25519 signature verification, without built-in binary/chunk delta patching. Good for self-updating a C# launcher, not a 1.4 GB game.

#### Tauri Updater Plugin (`tauri-apps/plugins-workspace` — `tauri-plugin-updater`)
- **Licence:** Dual-licensed **MIT OR Apache-2.0** — [LICENSE_MIT](https://github.com/tauri-apps/plugins-workspace/blob/v2/LICENSE_MIT), [LICENSE_APACHE-2.0](https://github.com/tauri-apps/plugins-workspace/blob/v2/LICENSE_APACHE-2.0). **Ships-OK: Yes.**
- **Language:** Rust + TypeScript.
- **Maintenance:** Very active; `tauri-plugin-updater` `v2.14.1` in `plugins-workspace` (latest repo release `2026-11-30`).
- **Multi-GB handling:** Full-download only out of the box. Tauri's official updater downloads the complete signed installer artifact (`.nsis.zip` / `.msi.zip`) per update, though community crates (`tauri-plugin-updater-delta`, `tauri-plugin-updater-plus`) add zstd/blockmap deltas. In a game launcher architecture, use `tauri-plugin-updater` **only** for the ~5–15 MB launcher itself, and implement dedicated game chunk/delta patching in Rust.

#### Electron `autoUpdater` & `electron-updater`
- **Licence:**
  - `electron/electron` (`autoUpdater`): MIT — [electron/LICENSE](https://github.com/electron/electron/blob/main/LICENSE). **Ships-OK: Yes.**
  - `electron-userland/electron-builder` (`electron-updater`): MIT — [electron-builder/LICENSE](https://github.com/electron-userland/electron-builder/blob/master/LICENSE). **Ships-OK: Yes.**
- **Language:** C++ / TypeScript.
- **Maintenance:** Very active; Electron `v45.6.0` (`2026-12-02`) and `electron-updater@6.8.12` (`2026-10-26`).
- **Multi-GB handling:** Poor for compressed game bundles. Built-in `autoUpdater` wraps Squirrel.Windows on Windows (same multi-GB limits). `electron-updater` uses NSIS `.blockmap` + HTTP Range Requests ([electron-builder NSIS docs](https://www.electron.build/nsis.html)), which works well for a small launcher. However, because NSIS packs everything into a solid 7z/LZMA archive (`app-64.7z`), changing one file shifts the compression dictionary and invalidates 80–90% of blocks on a 1.3 GB payload.

#### MSIX / App Installer
- **Licence:** First-party Windows 10/11 OS packaging format and Microsoft deployment feature (no third-party copyleft runtime shipped). **Ships-OK: Yes.**
- **Language:** XML manifest (`AppxManifest.xml` / `.appinstaller`) + Windows Deployment APIs / `makeappx.exe`.
- **Maintenance:** Actively maintained by Microsoft as the primary Windows app packaging standard ([Microsoft Learn: App Installer](https://learn.microsoft.com/en-us/windows/msix/app-installer/app-installer-file-overview)).
- **Multi-GB handling:** Technically strong, **commercial/cost blocker for $0 budget**. MSIX scales well beyond 2 GB (supports 25–100+ GB packages) and automatically generates `AppxBlockMap.xml` with 64 KB SHA-256 slices so Windows downloads only modified 64 KB blocks over HTTP Range Requests ([Microsoft Learn: Block Map](https://learn.microsoft.com/en-us/uwp/schemas/blockmap/app-package-block-map)). **Critical catch:** Sideloading MSIX / `.appinstaller` outside the Microsoft Store **strictly requires signing with a publicly trusted code-signing certificate** (Azure Artifact Signing ~$10/mo or OV cert ~$150–$500+/yr); self-signed certificates are blocked by default on player PCs ([Microsoft Learn: Sign MSIX](https://learn.microsoft.com/en-us/windows/msix/package/sign-app-package-using-signtool)).

#### Inno Setup (`jrsoftware/issrc`)
- **Licence:** Custom permissive **Inno Setup License** — [issrc/license.txt](https://github.com/jrsoftware/issrc/blob/main/license.txt). Grants free commercial use and redistribution with notice preservation; purchasing a commercial licence is *requested* by the author (`jrsoftware.org`), not legally required. **Ships-OK: Caveat** — legally permissive and non-copyleft, but not literally SPDX `MIT`/`BSD`/`Apache-2.0`/`ISC`/`zlib` if strict licence-allowlist automation is enforced.
- **Language:** Pascal (Delphi / Inno Setup scripting).
- **Maintenance:** Active; latest release `is-7_1_1` (`2026-10-28`).
- **Multi-GB handling:** Handles multi-GB initial installs cleanly via LZMA2 and automatic disk spanning (`DiskSpanning=yes`, no 2 GB total limit). Has **no built-in delta patching**, so it is only suited for a one-time bootstrapper or offline full installer.

#### NSIS (Nullsoft Scriptable Install System)
- **Licence:** Core code, plugins, and zlib module are **zlib/libpng**; bzip2 module is **bzip2**; LZMA module is **CPL-1.0 with Special Exception** permitting static/dynamic linking into closed-source installers unless modifying the LZMA module itself ([NSIS License](https://nsis.sourceforge.io/License)). **Ships-OK: Yes** (if using unmodified NSIS/LZMA, or purely zlib if avoiding LZMA).
- **Language:** C / C++ / NSIS Script.
- **Maintenance:** Active; `NSIS 3.13` released `2026-09-27` ([NSIS Main Page](https://nsis.sourceforge.io/Main_Page)).
- **Multi-GB handling:** Tiny ~34 KB installer stub, but internal installer data blocks historically hit a 2 GB ceiling; multi-GB installers typically split payloads or extract external 7z/zip archives. Has **no built-in delta patching**. Great for packaging the **launcher** installer itself.

#### WiX Toolset (`wixtoolset/wix`)
- **Licence:** **MS-RL (Microsoft Reciprocal License)** — [wix/LICENSE.TXT](https://github.com/wixtoolset/wix/blob/main/LICENSE.TXT) — **plus** FireGiant's **Open Source Maintenance Fee (OSMF)** requiring paid GitHub sponsorship for organizations >$10,000/yr revenue ([WiX OSMF Docs](https://wixtoolset.org/docs/osmf/)). **Ships-OK: No** (both MS-RL reciprocal terms if Burn bootstrapper/custom actions ship and the OSMF commercial requirement violate studio rules).
- **Language:** C# / XML / C++ (Burn/custom actions).
- **Maintenance:** Active; `v7.0.1` (`2026-10-26`).
- **Multi-GB handling:** Poor — `.msi` embeds `.cab` archives that have a **2 GB per-CAB limit**, forcing multi-CAB splitting, and offers no built-in binary/chunk delta patching for game updates.

---

### 1.2 Launcher UI Shells

- **Tauri (`tauri-apps/tauri`):**
  - **Licence:** Dual **MIT OR Apache-2.0** — [tauri/LICENSE-MIT](https://github.com/tauri-apps/tauri/blob/dev/LICENSE-MIT). **Ships-OK: Yes.**
  - **Language & Maintenance:** Rust backend + web frontend (WebView2 on Windows); `tauri` `v2.13.0`, latest workspace release `tauri-driver-v2.2.0` (`2026-11-28`).
  - **Footprint:** Binary **~3–15 MB**; idle RAM **~40–80 MB** (reuses Windows inbox WebView2); cold start **<500 ms**. Rust backend gives safe, fast native concurrency for HTTP range downloads, BLAKE3/SHA-256 verification, and `HDiffPatch`/chunk patching.

- **Electron (`electron/electron`):**
  - **Licence:** **MIT** — [electron/LICENSE](https://github.com/electron/electron/blob/main/LICENSE) (must include Chromium third-party notices). **Ships-OK: Yes.**
  - **Language & Maintenance:** C++ (Chromium/Node) + TypeScript/JS; `v45.6.0` (`2026-12-02`).
  - **Footprint:** Binary **~100–200+ MB**; idle RAM **~150–400+ MB**; cold start **2–5 s**. High resource footprint for a launcher that may sit in the background while a 3D UE5 sim runs.

- **Rust + `egui` (`emilk/egui`):**
  - **Licence:** Dual **MIT OR Apache-2.0** — [egui/LICENSE-MIT](https://github.com/emilk/egui/blob/main/LICENSE-MIT). **Ships-OK: Yes.**
  - **Language & Maintenance:** Rust; `0.38.0` (`2026-12-01`).
  - **Footprint:** Stripped binary **~2–5 MB** (`eframe` + `glow`/`wgpu`), very low RAM. Immediate-mode rendering repaints on interaction; great for compact technical tools, weaker for rich web-style store/news cards and native screen-reader accessibility.

- **Rust + `iced` (`iced-rs/iced`):**
  - **Licence:** **MIT** — [iced/LICENSE](https://github.com/iced-rs/iced/blob/master/LICENSE). **Ships-OK: Yes.**
  - **Language & Maintenance:** Rust; `0.14.0` (`2025-12-07`).
  - **Footprint:** Binary **~6–15+ MB** (pulls `wgpu` + text shaping), low RAM (~30–60 MB). No WebView2 dependency, pure Rust end-to-end, though UI layout/styling takes more Rust code than HTML/CSS in Tauri.

- **Rust + `Slint` (`slint-ui/slint`):**
  - **Licence:** Triple-licensed: GPLv3, **Royalty-free 2.0** (free for proprietary desktop with mandatory disclosure e.g. `AboutSlint` widget/badge), or Paid Commercial — [slint/LICENSE.md](https://github.com/slint-ui/slint/blob/master/LICENSE.md). **Ships-OK: No** under strict MIT/BSD/Apache-2.0/ISC/zlib rule.
  - **Language & Maintenance:** Rust / C++ + `.slint` DSL; `v1.19.1` (`2026-11-24`).
  - **Footprint:** Stripped binary **~4–8 MB**.

- **C# + WPF (`dotnet/wpf`):**
  - **Licence:** **MIT** — [wpf/LICENSE.TXT](https://github.com/dotnet/wpf/blob/main/LICENSE.TXT). **Ships-OK: Yes.**
  - **Language & Maintenance:** C# (.NET); `v10.0.15` (`2026-11-10`).
  - **Footprint:** Windows-only; framework-dependent **<5 MB** (requires .NET Desktop Runtime preinstalled) or self-contained **~40–70 MB** (reducible with trimming). Proven in production launchers (e.g. Playnite).

- **C# + WinUI 3 (`microsoft/microsoft-ui-xaml`):**
  - **Licence:** **MIT** — [microsoft-ui-xaml/LICENSE](https://github.com/microsoft/microsoft-ui-xaml/blob/main/LICENSE). **Ships-OK: Yes.**
  - **Language & Maintenance:** C++ / C# (Windows App SDK); `winui3/release/2.7.0` (`2026-11-17`).
  - **Footprint:** Windows 10/11 only; self-contained unpackaged footprint **~30–50+ MB** plus Windows App SDK runtime dependencies.

- **C# + Avalonia (`AvaloniaUI/Avalonia`):**
  - **Licence:** **MIT** — [Avalonia/licence.md](https://github.com/AvaloniaUI/Avalonia/blob/main/licence.md) (core UI framework is MIT; paid "Accelerate" tools are separate). **Ships-OK: Yes.**
  - **Language & Maintenance:** C#; `12.2.1` (`2026-12-01`).
  - **Footprint:** Self-contained **~30–60 MB** (Skia + .NET runtime; smaller with NativeAOT/trimming). Cross-platform if macOS/Linux support is added later.

- **Qt (`qt/qtbase`):**
  - **Licence:** **GPL-2.0 / GPL-3.0 / LGPL-3.0 / Paid Commercial** — [qtbase/LICENSES](https://github.com/qt/qtbase/tree/dev/LICENSES) *(note: `LICENSES/MIT.txt` only covers small build/doc snippets, not the Qt framework)*. **Ships-OK: No** (LGPL, GPL, and paid licences are all excluded by studio policy).
  - **Language & Maintenance:** C++; tag `v6.12.1` (`2026-11-23`).
  - **Footprint:** ~20–60+ MB of dynamically linked Qt DLLs.

- **Unreal Engine itself as a launcher:**
  - **Licence:** First-party / Epic EULA (5% royalty after $1M lifetime gross revenue per product; [Unreal Engine EULA](https://www.unrealengine.com/en-US/eula)). **Ships-OK: Yes**, **but poor fit.**
  - **Footprint & Capabilities:** Even an empty packaged Windows Shipping UE5 project is **~300–350 MB** (~200 MB aggressively stripped) and initializes a 3D GPU context. Epic's built-in **ChunkDownloader** plugin ([UE5 ChunkDownloader Docs](https://dev.epicgames.com/documentation/en-us/unreal-engine/chunkdownloader-plugin-for-unreal-engine)) is designed to download and mount `.pak` DLC/asset chunks inside a running UE game, not to manage self-updating launcher executables, side-by-side product libraries, or binary diffs across `.exe`/`.dll` files.

---

### 1.3 Delta / Chunking Tools & Algorithms

- **`bsdiff` / `bspatch` (`daemonology.net/bsdiff/`, `mendsley/bsdiff`):**
  - **Licence:** **BSD-2-Clause** — [mendsley/bsdiff/LICENSE](https://github.com/mendsley/bsdiff/blob/master/LICENSE). **Ships-OK: Yes.**
  - **Language & Maintenance:** C; original `v4.3` (2005), `mendsley/bsdiff` last tagged `v4.3-endsley` (`2012-10-24`, unmaintained).
  - **Multi-GB performance:** **Unusable on monolithic multi-GB files.** `bsdiff` needs `max(17n, 9n + m)` bytes of RAM to build a patch ([daemonology.net/bsdiff](https://www.daemonology.net/bsdiff/)) — **~22–24 GB RAM** for a 1.3–1.4 GB file — and `bspatch` needs `n + m` RAM (~2.8 GB) on the player's machine. Very small patches on uncompressed executables, useless on compressed archives.

- **Courgette (Chromium):**
  - **Licence:** **BSD-3-Clause** — [Chromium LICENSE](https://chromium.googlesource.com/chromium/src/+/main/LICENSE). **Ships-OK: Yes.**
  - **Language & Maintenance:** C++; **deprecated/removed** in Chromium and replaced by Zucchini.
  - **Multi-GB performance:** Required ~10× `(old + new)` RAM and ~4× slower patch application than `bsdiff`; executable-only (cannot diff UE `.pak`/`.ucas` asset data).

- **Zucchini (Chromium `components/zucchini`):**
  - **Licence:** **BSD-3-Clause** — [Chromium LICENSE](https://chromium.googlesource.com/chromium/src/+/main/LICENSE). **Ships-OK: Yes.**
  - **Language & Maintenance:** C++; actively maintained inside Chromium.
  - **Multi-GB performance:** Produces smaller patches on PE/ELF executables than Courgette/`bsdiff` with much lower memory than Courgette, **but** targets compiled code references only—not a general game asset patcher.

- **`open-vcdiff` (`google/open-vcdiff`) & `puffin` (`external/puffin`):**
  - **`open-vcdiff`:** **Apache-2.0** — [open-vcdiff/COPYING](https://github.com/google/open-vcdiff/blob/master/COPYING), C++, last tag `openvcdiff-0.8.4` (`2014-05-14`, unmaintained). Generic RFC 3284 VCDIFF block matcher.
  - **`puffin`:** **BSD-3-Clause** ([Chromium/Android external/puffin](https://android.googlesource.com/platform/external/puffin/+/main/LICENSE)), C++, active in ChromeOS/Android. Unpacks `deflate` streams (`.zip`/`.apk`) so binary diffing works across recompressed ZIP entries; not applicable to Unreal IoStore (`.ucas`/`.utoc`) or zstd-compressed `.pak` files.

- **`zstd --patch-from` (`facebook/zstd`):**
  - **Licence:** Dual **BSD-3-Clause OR GPLv2** — [zstd/LICENSE](https://github.com/facebook/zstd/blob/dev/LICENSE), [zstd/README.md](https://github.com/facebook/zstd/blob/dev/README.md). **Ships-OK: Yes** (elect BSD-3-Clause).
  - **Language & Maintenance:** C; very active, `v1.6.0` (`2026-11-23`).
  - **Multi-GB performance:** Orders of magnitude faster than `bsdiff` with bounded configurable window memory, and matches/beats `bsdiff` patch ratios on large data at `--ultra -19 --patch-from` ([zstd `--patch-from` benchmarks](https://github.com/facebook/zstd)). **Limitation:** zstd's maximum long-distance window (`--long=31`) is **2 GiB**, so single files >2 GB cannot be referenced end-to-end without splitting.

- **`xdelta3` (`jmacd/xdelta`):**
  - **Licence:** **Apache-2.0** for 3.x — [xdelta3/LICENSE](https://github.com/jmacd/xdelta/blob/main/xdelta3/LICENSE) *(note: legacy `xdelta1` was GPL; avoid 1.x)*. **Ships-OK: Yes.**
  - **Language & Maintenance:** C; active, `v3.2.2` (`2026-10-09`).
  - **Multi-GB performance:** Streaming VCDIFF encoder/decoder using a bounded sliding source window (default 64 MiB `-B`), keeping RAM low and predictable on multi-GB files. Very fast patch creation, though patch sizes are larger than `HDiffPatch`/`bsdiff` when offsets shift inside executables.

- **`HDiffPatch` (`sisong/HDiffPatch`):**
  - **Licence:** **MIT** — [HDiffPatch/LICENSE](https://github.com/sisong/HDiffPatch/blob/master/LICENSE). **Ships-OK: Yes.**
  - **Language & Maintenance:** C / C++; active, `v5.1.3` (`2026-07-31`).
  - **Multi-GB performance:** **Purpose-built for multi-GB games/apps and directory trees.** Streaming mode (`-s`) keeps memory bounded (tens of MBs instead of `17×` RAM), supports multi-threaded diffing, compresses patches with zstd/zlib/lzma2, handles directory-to-directory diffs natively (`hdiffz`/`hpatchz`), and yields very small patches. *Caveat (shared by all byte-level diff tools):* if a monolithic `.pak`/`.ucas` is compressed as a single stream, tiny asset edits can still cause large diffs unless UE asset compression is aligned/disabled or IoStore chunks are diffed sensibly.

- **`librsync` (`librsync/librsync`) & rsync-style rolling chunking:**
  - **Licence:** **LGPL-2.1** — [librsync/COPYING](https://github.com/librsync/librsync/blob/master/COPYING). **Ships-OK: No** (LGPL-2.1 banned).
  - **Language & Maintenance:** C; `v2.3.4` (`2023-02-19`). Rolling Adler-32 + MD4/BLAKE2 block sync; low memory, but LGPL disqualifies shipping `librsync` directly (though the rsync fixed-block rolling algorithm itself can be written first-party or taken from MIT `wharf`).

- **Content-Defined Chunking (`FastCDC` — e.g. `nlfiedler/fastcdc-rs`, `jotfs/fastcdc-go`):**
  - **Licence:** **MIT** ([fastcdc-rs/LICENSE](https://github.com/nlfiedler/fastcdc-rs/blob/master/LICENSE)), **Apache-2.0** ([fastcdc-go/LICENSE](https://github.com/jotfs/fastcdc-go/blob/master/LICENSE)). **Ships-OK: Yes.**
  - **Language & Maintenance:** Rust (`fastcdc-rs` `5.0.0`, `2026-08-22`) / Go (`fastcdc-go` `v0.2.0`, `2020-06-05`).
  - **Multi-GB performance:** Gear-based rolling hash + sub-minimum skipping runs at **hundreds of MB/s to >1 GB/s** (3–10× faster than Rabin CDC) with near-zero RAM (`O(max_chunk)`). Ideal for breaking uncompressed UE files/packs into content-addressed chunks (e.g., 16–256 KB avg) so *any* version-to-version update is just fetching missing chunks from a static CDN with **no precomputed pairwise patches** (v1->v3 works just as well as v2->v3). Requires uncompressed UE `.pak`/`.ucas` (compress individual chunks with zstd instead) so small edits don't scramble downstream bytes.

- **`casync` (`systemd/casync`):**
  - **Licence:** **LGPL-2.1+** — [casync/LICENSE.LGPL2.1](https://github.com/systemd/casync/blob/main/LICENSE.LGPL2.1). **Ships-OK: No.**
  - **Language & Maintenance:** C; `v2` (`2017-07-26`), unmaintained and Linux-oriented.

- **`desync` (`folbricht/desync`):**
  - **Licence:** **BSD-3-Clause** — [desync/LICENSE](https://github.com/folbricht/desync/blob/master/LICENSE). **Ships-OK: Yes.**
  - **Language & Maintenance:** Go; active, `v1.1.5` (`2026-10-17`).
  - **Multi-GB performance:** Portable, production-grade `casync`-compatible CAS chunker & client. Splits files/directory trees into variable-size zstd-compressed chunks, uploads chunks to static HTTP/S3/R2 storage, and pulls only missing chunks concurrently using local install files as seeds (low RAM, HTTP-native, any-version-to-any-version upgrades). Note: like FastCDC, works best when UE game packages aren't solid-compressed before chunking.

- **itch.io `wharf` (`itchio/wharf`) & `butler` (`itchio/butler`):**
  - **Licence:** **MIT** — [wharf/LICENSE](https://github.com/itchio/wharf/blob/master/LICENSE), [butler/LICENSE](https://github.com/itchio/butler/blob/master/LICENSE). **Ships-OK: Yes.**
  - **Language & Maintenance:** Go; `butler` `v15.32.0` (`2026-10-06`), `wharf` maintained alongside it.
  - **Multi-GB performance:** Built specifically for multi-GB games (handles 30 GB+ directories). Uses 64 KiB rsync-style block matching in **<256 MB RAM** ([itch.io Butler docs](https://itch.io/docs/butler/pushing.html)) plus optional `bsdiff` `rediff` optimization on unmatched blocks and Brotli/zstd compression.

---

### 1.4 Existing Open-Source Game Launchers Worth Studying

- **Heroic Games Launcher (`Heroic-Games-Launcher/HeroicGamesLauncher`):** **GPL-3.0-only** ([COPYING](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/COPYING)), TypeScript (Electron + React), `v3.0.0-beta.1` (`2026-11-24`). **Ships-OK: No** (study-only for multi-store UX, install queue/progress, and CLI-runner separation).
- **Lutris (`lutris/lutris`):** **GPL-3.0-or-later** ([LICENSE](https://github.com/lutris/lutris/blob/master/LICENSE)), Python (GTK), `v0.5.23` (`2026-11-26`). **Ships-OK: No** (Linux-only; study-only).
- **Legendary (`derrod/legendary`):** **GPL-3.0-or-later** ([LICENSE](https://github.com/derrod/legendary/blob/master/LICENSE)), Python, `0.21.1` (`2026-09-08`). **Ships-OK: No** (study-only; great clean architectural reference for Epic-style chunk manifest diffing, parallel chunk downloading, pause/resume, and file verification/repair).
- **itch app (`itchio/itch`):** **MIT** ([LICENSE](https://github.com/itchio/itch/blob/master/LICENSE)), TypeScript/Electron driving the MIT Go `butler` daemon, `v26.22.0` (`2026-10-06`). **Ships-OK: Yes.**
- **Playnite (`JosefNemec/Playnite`):** **MIT** ([LICENSE.md](https://github.com/JosefNemec/Playnite/blob/master/LICENSE.md)), C# (WPF), `10.66` (`2026-11-29`). **Ships-OK: Yes** (good MIT reference for a Windows C#/WPF multi-game hub UI).

---

## Part 2: Distribution & Hosting ($0 vs Paid)

> **Assumptions for monthly cost math (verified `2026-12-02`):**
> - Stored artifacts: ~2 GB total (one 1.3 GB full zipped build + one 200 MB delta patch + small manifests).
> - Workload A (100 users): 100 full installs = **130 GB/mo**; 100 delta patches = **20 GB/mo**.
> - Workload B (1,000 users): 1,000 full installs = **1,300 GB/mo**; 1,000 delta patches = **200 GB/mo**.

### 2.1 GitHub Releases
- **Per-asset limit:** **2 GiB** maximum per individual file; up to **1,000 assets** per release ([GitHub Docs: About releases](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases)). Our 1.3 GB full build and 200 MB patch both fit under 2 GiB (though growth past 2 GiB would require splitting files).
- **Total size & bandwidth:** GitHub docs state *"no limit on the total size of a release, nor bandwidth usage"* ([About releases](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases)).
- **Public vs. private repo:** **A separate PUBLIC repo is required** for unauthenticated player downloads. Private repo releases return `401`/`404` without a token, and embedding a PAT in a shipped launcher exposes repo/org access and violates security hygiene.
- **API rate limits:** Unauthenticated REST API (`api.github.com`) is limited to **60 requests/hour per IP** ([GitHub REST API Rate Limits](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api)). Players behind shared NAT/campus/office IPs can exhaust 60/hr quickly. **Workaround:** Fetch a static `manifest.json` via `https://github.com/<owner>/<repo>/releases/latest/download/manifest.json` (web redirect to `objects.githubusercontent.com`), bypassing the REST API quota.
- **ToS / AUP risk:** [GitHub Acceptable Use Policies](https://docs.github.com/en/site-policy/acceptable-use-policies/github-acceptable-use-policies) prohibit *"excessive automated bulk activity"*, placing *"undue burden on our servers"*, and using GitHub as a generic CDN/file-hosting service for automated backends. Fine for tiny beta/dev traffic or launcher self-updates; **unsuitable as the primary CDN for a commercial game**.

### 2.2 Free & Near-Free Object Storage / CDN

1. **Cloudflare R2** ([R2 Pricing](https://developers.cloudflare.com/r2/pricing/), seen `2026-12-02`)
   - **Free tier (monthly, Standard class):** 10 GB-month storage, 1,000,000 Class A (writes), 10,000,000 Class B (reads), **egress to internet: $0.00 always**.
   - **Paid rates above free tier:** Storage `$0.015/GB-mo`; Class A `$4.50/M`; Class B `$0.36/M`; **Egress `$0.00`**.
   - **Scenario cost (2 GB stored):**
     - 100 installs (130 GB): **$0.00/mo**
     - 1,000 installs (1,300 GB): **$0.00/mo**
     - 100 patches (20 GB): **$0.00/mo**
     - 1,000 patches (200 GB): **$0.00/mo**
     *(Even with 100 GB of historical versions/chunks stored: `(100 - 10) × $0.015 = $1.35/mo`; egress remains `$0.00`.)*

2. **Backblaze B2 + Cloudflare** ([Backblaze B2 Pricing](https://www.backblaze.com/cloud-storage/pricing), seen `2026-12-02`)
   - **Free tier & base pricing:** First **10 GB** storage free; pay-as-you-go **$6.95/TB/mo** (`$0.00695/GB/mo`, updated mid-2026 from $6.00/TB). Class A/B/C read/list/download API calls are free.
   - **Direct egress:** Free up to **3× average monthly stored volume**, then **$0.01/GB**.
     - *With 2 GB stored (6 GB free egress):* 100 installs = **$1.24/mo**; 1,000 installs = **$12.94/mo**; 100 patches = **$0.14/mo**; 1,000 patches = **$1.94/mo**.
     - *With 10 GB stored (30 GB free egress):* 100 installs = **$1.00/mo**; 1,000 installs = **$12.70/mo**; 100 patches = **$0.00/mo**; 1,000 patches = **$1.70/mo**.
   - **B2 + Cloudflare Bandwidth Alliance:** Egress from B2 to Cloudflare is **$0.00** under the Bandwidth Alliance, **BUT** serving large non-HTML game binaries through Cloudflare's standard Free/Pro/Business CDN proxy **violates Cloudflare's CDN Service-Specific Terms** (see §2.3 below).

3. **Bunny CDN + Bunny Storage** ([Bunny.net Pricing](https://bunny.net/pricing/), seen `2026-12-02`)
   - **Minimum spend:** **$1.00/mo** minimum (no permanent free tier; 14-day trial).
   - **Rates:** Storage from `$0.01/GB/mo` (Standard HDD, no request fees, free transfer to Bunny CDN). Standard CDN (119 PoPs): `$0.01/GB` EU/NA, `$0.03/GB` Asia/Oceania, `$0.045/GB` South America, `$0.06/GB` MEA. Volume CDN (10 PoPs): `$0.005/GB` global flat (first 500 TB).
   - **Scenario cost (EU/NA Standard / Volume, $1 min applied):**
     - 100 installs (130 GB): **$1.30/mo** (Std) / **$1.00/mo** (Vol)
     - 1,000 installs (1,300 GB): **$13.00/mo** (Std) / **$6.50/mo** (Vol)
     - 100 patches (20 GB): **$1.00/mo** (both, $1 min)
     - 1,000 patches (200 GB): **$2.00/mo** (Std) / **$1.00/mo** (Vol)

4. **AWS S3 / CloudFront** ([S3 Pricing](https://aws.amazon.com/s3/pricing/), [CloudFront Pricing](https://aws.amazon.com/cloudfront/pricing/), seen `2026-12-02`)
   - **Free tier:** AWS always-free includes 100 GB/mo general internet data transfer out; **CloudFront** always-free includes **1 TB/mo** data transfer out + 10M requests (S3 -> CloudFront transfer is free).
   - **Paid rates (US East):** S3 Standard storage `$0.023/GB/mo` (`~$0.05/mo` for 2 GB); S3 direct egress `$0.09/GB` after 100 GB; CloudFront NA/EU egress `$0.085/GB` after 1 TB.
   - **Scenario cost (S3 + CloudFront / S3 Direct):**
     - 100 installs (130 GB): **~$0.05/mo** (CF) / **~$2.75/mo** (S3 direct)
     - 1,000 installs (1,300 GB): **~$25.55/mo** (CF, ~300 GB over 1 TB) / **~$108.05/mo** (S3 direct)
     - 100 patches (20 GB): **~$0.05/mo** (both)
     - 1,000 patches (200 GB): **~$0.05/mo** (CF) / **~$9.05/mo** (S3 direct)

5. **Azure Blob Storage** ([Azure Blob Pricing](https://azure.microsoft.com/en-us/pricing/details/storage/blobs/), seen `2026-12-02`)
   - **Rates (East US Hot LRS):** Storage `$0.018/GB/mo` (`~$0.04/mo` for 2 GB); first **100 GB/mo** egress free, then **`$0.087/GB`** (Zone 1 / NA & EU).
   - **Scenario cost:** 100 installs **~$2.65/mo**; 1,000 installs **~$104.44/mo**; 100 patches **~$0.04/mo**; 1,000 patches **~$8.74/mo**.

6. **Google Cloud Storage (GCS)** ([GCS Pricing](https://cloud.google.com/storage/pricing), seen `2026-12-02`)
   - **Rates (North America Standard):** Storage `~$0.020/GB/mo` (`~$0.04/mo` for 2 GB). Egress: Premium Tier **`$0.12/GB`** (1 GB/mo Always Free); Standard Tier **`$0.085/GB`** (200 GB/mo Always Free).
   - **Scenario cost (Premium / Standard Tier):**
     - 100 installs (130 GB): **~$15.52/mo** (Prem) / **~$0.04/mo** (Std)
     - 1,000 installs (1,300 GB): **~$155.92/mo** (Prem) / **~$93.54/mo** (Std)
     - 100 patches (20 GB): **~$2.32/mo** (Prem) / **~$0.04/mo** (Std)
     - 1,000 patches (200 GB): **~$23.92/mo** (Prem) / **~$0.04/mo** (Std)

7. **itch.io Hosting** ([itch.io Creator FAQ](https://itch.io/docs/creators/faq), [itch.io Butler Docs](https://itch.io/docs/butler/pushing.html), seen `2026-12-02`)
   - **Limits & Pricing:** **$0/mo** hosting & unmetered player bandwidth (open revenue split defaults to 0% itch cut if desired; payment gateway fees apply to sales). Web browser upload capped around 1 GB; `butler` CLI allows up to **30 GB** uncompressed build size and built-in `wharf` delta patches.
   - **Caveat:** Not a generic origin/CDN for an independent third-party launcher—requires distributing via itch.io pages / `itch` app / itch keys.

### 2.3 Terms of Service Trap: Game CDN Restrictions
- **Cloudflare CDN (Free / Pro / Business) vs. Cloudflare R2:** Cloudflare retired the infamous Section 2.8 wording in May 2023 ([Cloudflare Blog](https://blog.cloudflare.com/updated-tos/)), **but replaced it with an equivalent restriction in the current Service-Specific Terms** ([Cloudflare Application Services Terms](https://www.cloudflare.com/service-specific-terms-application-services/), seen `2026-12-02`):
  > *"Cloudflare's content delivery network (the 'CDN') Service can be used to cache and serve web pages and websites. Unless you are an Enterprise customer, Cloudflare offers specific Paid Services (e.g., the Developer Platform, Images, and Stream) that you must use in order to serve video and other large files via the CDN. Cloudflare reserves the right to disable or limit your access to or use of the CDN... if you use or are suspected of using the CDN without such Paid Services to serve video or a disproportionate percentage of pictures, audio files, or other large files."*
  - **Practical consequence:** Putting **Cloudflare Free CDN** in front of **Backblaze B2** (or GitHub/VPS) to serve 1.3 GB game builds violates Cloudflare's terms and risks throttling/suspension. **Cloudflare R2** *is* part of the Cloudflare Developer Platform, so serving game builds directly from R2 (even with a custom R2 domain) is explicitly compliant.
- **GitHub Releases:** Covered by AUP bans on excessive automated bulk traffic / using GitHub as a generic binary CDN ([GitHub AUP](https://docs.github.com/en/site-policy/acceptable-use-policies/github-acceptable-use-policies)).
- **Bunny CDN, AWS CloudFront/S3, Backblaze B2 (direct), Azure Blob, GCS:** All explicitly permit commercial binary/game distribution (Bunny even markets *"Game Delivery"* on its pricing page); limits are strictly commercial pay-as-you-go billing.

---

## Takeaways for a Small Studio

1. **Best $0-to-low-cost hosting stack:** **Cloudflare R2** is the clear winner at $0/mo for 100–1,000+ installs (10 GB free storage, 10M free reads, $0 egress, ToS-compliant for large game files). Keep **Bunny CDN (Volume Network)** (`$0.005/GB`, $1/mo minimum) as a secondary/fallback CDN if ever needed, and use a **public GitHub Releases repo** only for the tiny launcher's own self-updates or early internal prototypes.
2. **Avoid the "B2 + Cloudflare Free proxy" and "MSIX sideload" traps:** B2 + CF Free proxy violates Cloudflare's Application Services Terms for large non-HTML files; MSIX sideloading solves delta updates cleanly on paper but forces paid code-signing certificates (~$10/mo–$500/yr) to avoid blocking players.
3. **Best launcher shell:** **Tauri v2** (MIT OR Apache-2.0) gives a ~5–15 MB launcher with ~40–80 MB idle RAM (WebView2) and a Rust backend well suited for fast hashing, concurrent HTTP range transfers, and patching. **C# + WPF / Avalonia** (MIT) is the best alternative if the team prefers C# over Rust. Avoid **Qt** (LGPL/GPL/paid), **Slint** (custom attribution/paid), **WiX** (MS-RL + OSMF), and **Unreal Engine itself** (~300+ MB baseline).
4. **Separate launcher self-update from game patching:** Use **Tauri's updater plugin** (or **WinSparkle**/**NetSparkle**/**NSIS**) only for the tiny launcher binary, and handle the 1.4 GB UE5 game with a dedicated multi-GB patcher:
   - **If keeping UE `.pak`/`.ucas` compressed:** Use **`HDiffPatch`** (MIT, streaming bounded RAM, directory-aware) to ship compact `v(N-1)->vN` patches (~200 MB) alongside full zips on R2, falling back to full download for older versions.
   - **If building a long-term multi-product hub:** Consider **chunked CAS (`desync` BSD-3-Clause, `wharf` MIT, or custom `FastCDC` MIT + `zstd` BSD-3-Clause)** with **uncompressed UE IoStore/pak files** (compressing each chunk with zstd instead). That gives resumable, any-version-to-any-version delta updates over plain static R2 hosting with zero pairwise patch explosion.
5. **Note on Windows SmartScreen:** Even with MIT/BSD tooling, unsigned `.exe` launchers/installers trigger Microsoft Defender SmartScreen warnings on first download outside Steam until the binary/cert builds reputation or uses a paid signing cert (e.g., Azure Artifact Signing ~$10/mo).

---

## Source List

- Velopack LICENSE & Releases: https://github.com/velopack/velopack/blob/develop/LICENSE | https://github.com/velopack/velopack/releases | https://docs.velopack.io/
- Squirrel.Windows COPYING & Releases: https://github.com/Squirrel/Squirrel.Windows/blob/develop/COPYING | https://github.com/Squirrel/Squirrel.Windows/releases
- WinSparkle COPYING & Releases: https://github.com/vslavik/winsparkle/blob/master/COPYING | https://github.com/vslavik/winsparkle/releases
- NetSparkle LICENSE & Releases: https://github.com/NetSparkleUpdater/NetSparkle/blob/develop/LICENSE.md | https://github.com/NetSparkleUpdater/NetSparkle/releases
- Tauri & Updater Plugin: https://github.com/tauri-apps/tauri/blob/dev/LICENSE-MIT | https://github.com/tauri-apps/plugins-workspace/blob/v2/LICENSE_MIT | https://github.com/tauri-apps/plugins-workspace/blob/v2/LICENSE_APACHE-2.0
- Electron & electron-builder: https://github.com/electron/electron/blob/main/LICENSE | https://github.com/electron-userland/electron-builder/blob/master/LICENSE | https://www.electron.build/nsis.html
- MSIX / App Installer & Signing: https://learn.microsoft.com/en-us/windows/msix/app-installer/app-installer-file-overview | https://learn.microsoft.com/en-us/uwp/schemas/blockmap/app-package-block-map | https://learn.microsoft.com/en-us/windows/msix/package/sign-app-package-using-signtool
- Inno Setup: https://github.com/jrsoftware/issrc/blob/main/license.txt | https://github.com/jrsoftware/issrc/releases
- NSIS: https://nsis.sourceforge.io/License | https://nsis.sourceforge.io/Main_Page
- WiX Toolset: https://github.com/wixtoolset/wix/blob/main/LICENSE.TXT | https://wixtoolset.org/docs/osmf/
- Rust UI (`egui`, `iced`, `Slint`): https://github.com/emilk/egui/blob/main/LICENSE-MIT | https://github.com/iced-rs/iced/blob/master/LICENSE | https://github.com/slint-ui/slint/blob/master/LICENSE.md
- C# UI (`WPF`, `WinUI 3`, `Avalonia`): https://github.com/dotnet/wpf/blob/main/LICENSE.TXT | https://github.com/microsoft/microsoft-ui-xaml/blob/main/LICENSE | https://github.com/AvaloniaUI/Avalonia/blob/main/licence.md
- Qt & Unreal Engine: https://github.com/qt/qtbase/tree/dev/LICENSES | https://www.unrealengine.com/en-US/eula | https://dev.epicgames.com/documentation/en-us/unreal-engine/chunkdownloader-plugin-for-unreal-engine
- Delta / Chunking Tools: https://www.daemonology.net/bsdiff/ | https://github.com/mendsley/bsdiff/blob/master/LICENSE | https://chromium.googlesource.com/chromium/src/+/main/LICENSE | https://github.com/google/open-vcdiff/blob/master/COPYING | https://android.googlesource.com/platform/external/puffin/+/main/LICENSE | https://github.com/facebook/zstd/blob/dev/LICENSE | https://github.com/jmacd/xdelta/blob/main/xdelta3/LICENSE | https://github.com/sisong/HDiffPatch/blob/master/LICENSE | https://github.com/librsync/librsync/blob/master/COPYING | https://github.com/nlfiedler/fastcdc-rs/blob/master/LICENSE | https://github.com/jotfs/fastcdc-go/blob/master/LICENSE | https://github.com/systemd/casync/blob/main/LICENSE.LGPL2.1 | https://github.com/folbricht/desync/blob/master/LICENSE | https://github.com/itchio/wharf/blob/master/LICENSE | https://github.com/itchio/butler/blob/master/LICENSE
- Open-Source Launchers: https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/COPYING | https://github.com/lutris/lutris/blob/master/LICENSE | https://github.com/derrod/legendary/blob/master/LICENSE | https://github.com/itchio/itch/blob/master/LICENSE | https://github.com/JosefNemec/Playnite/blob/master/LICENSE.md
- GitHub Policies & Limits: https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases | https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api | https://docs.github.com/en/site-policy/acceptable-use-policies/github-acceptable-use-policies
- Cloud Storage / CDN Pricing & ToS: https://developers.cloudflare.com/r2/pricing/ | https://www.cloudflare.com/service-specific-terms-application-services/ | https://www.cloudflare.com/service-specific-terms-developer-platform/ | https://blog.cloudflare.com/updated-tos/ | https://www.backblaze.com/cloud-storage/pricing | https://bunny.net/pricing/ | https://aws.amazon.com/s3/pricing/ | https://aws.amazon.com/cloudfront/pricing/ | https://azure.microsoft.com/en-us/pricing/details/storage/blobs/ | https://cloud.google.com/storage/pricing | https://itch.io/docs/creators/faq | https://itch.io/docs/butler/pushing.html
