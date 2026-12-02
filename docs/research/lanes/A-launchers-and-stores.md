# Non-Steam Game Distribution, Patching, and Multi-Product Launcher Architecture

**Research Date:** 2026-12-02  
**Context:** A small studio shipping a Windows-only Unreal Engine 5 application (~1.3 GB zipped, single executable directory) outside Steam, needing (1) differential/chunked updates now and (2) an extensible multi-product hub later.

---

## Summary Comparison Table

| Launcher / System | Update Discovery | Payload & Delta Strategy | Open vs. Proprietary | Resume & Verify / Repair | Rollback | Pre-download & Background | Install-Folder Handling |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Epic Games Launcher (`BuildPatchServices`)** | Binary `.manifest` (`IBuildManifest` / `ChunkDataList` + `FileManifestList`) | **1 MiB** (`1,048,576` B) chunks (`ChunksV2`–`V5`), `FRollingHash` matching + optional A→B `ChunkDeltaOptimise`, zlib/Oodle | UE `BuildPatchServices` C++ module is source-available; EGS backend/launcher is proprietary (RE'd in `legendary`) | Chunk SHA-1 + file hashes; stages in `.egstore/Pending/`; built-in Verify | No player rollback (dev reverts live build in portal) | Supported (pre-load & auto-update while launcher runs) | User-chosen folder per product; `.egstore/` metadata + `.mancpn` |
| **Battle.net (`NGDP` / `TACT` / `CASC`)** | **Ribbit** (TCP/HTTP port `1119` / HTTPS) → `BuildConfig`, `CDNConfig`, binary `Root`/`Encoding`/`Install`/`Download` | Content-addressed **BLTE** archives (`64 KiB` / `0x10000` chunks, zlib/lz4, TACT encryption) via CDN range/archive fetches | Proprietary (community-documented on `wowdev.wiki`) | Local **CASC** `.idx` + `data.###` hash checks; Scan & Repair | No player rollback | **BGDL** config + Agent pre-downloads upcoming patch data | Shared `Data/` CASC container per game; `.build.info`; `.product.db` tracking |
| **Rockstar Games Launcher** | Remote manifest/checksum index (exact wire schema **UNVERIFIED**) | Compressed data / `.rpf` (RAGE Package File) segments fetched via HTTPS CDN | Proprietary (undocumented publicly) | "Verify game file integrity" re-hashes local files/RPF and redownloads mismatches | No player rollback | Encrypted pre-load unlocked via key at release | User-chosen folder per game; launcher cache in `%LocalAppData%` / `%AppData%` |
| **RSI Launcher (*Star Citizen*)** | `P4K-MANI` binary manifest (prefix-Trie path encoding) | Chunked CDN updates to monolithic `Data.p4k` (CryPak-derived: ZSTD/Deflate/STORE) | Proprietary (Electron + C++ bindings partially analyzed in 2022) | Built-in `Verify`; community reports resume/verify-loop sensitivity on unstable links | No player rollback | **UNVERIFIED** | Channel subfolders (`StarCitizen\LIVE`, `PTU`, `EPTU`) |
| **Riot Client (`RMAN`)** | `clientconfig.rpg.riotgames.com` → **RMAN** FlatBuffers `.manifest` (~8 MB in 2019 LoL) | **FastCDC**-style Content-Defined Chunking + **zstd**, packed into `.bundle` files; HTTP range requests | Manifest format proprietary (open-source parsers e.g. `Morilli/rman`); 2019 engineering blog | 64 MB disk write slices + 128 MB download cap for clean pause/resume & verification | No player rollback | Background patching when client runs | Per-product & patchline (`live`, `pbe`) directories; `Keystone` self-updates client |
| **itch.io app + `butler` / `wharf`** | Channel build + `.pwr.sig` signature (Protobuf + Brotli) | **64 KiB** (`65,536` B) fixed blocks, 4 B rsync rolling weak hash + MD5 strong hash; server `bsdiff` (`rediff`) + Brotli q1/q9 | **Fully open source** (Go/TS: `itchio/wharf`, `itchio/butler`, `itchio/itch`) | `butler verify --wounds` (`.pww`) + `heal` repairs only damaged 64 KiB blocks (merged ≤4 MiB) | Channel/build history on backend; app rollback **UNVERIFIED** | No P2P / no formal pre-download | Managed library dir + `.itch/receipt.json.gz` per install |
| **GOG Galaxy (Gen 2)** | HTTPS zlib-compressed JSON product & depot manifests | Chunked files (~10 MB default chunking in `lgogdownloader`/`gogdl`), zlib compressed, MD5/SHA-256 hashed, CDN prefix paths | Proprietary API/client (docs at `docs.gog.com`; open-source `gogdl` / `lgogdownloader`) | Resume by chunk; built-in "Verify / Repair" | **Yes** — native **Rollback** to older live `Master` manifests | Auto-updates in background when running | Per-game folder; multi-depot (OS/language/DLC) layout |
| **Wargaming Game Center (WGC)** | Server manifest / version check (wire schema **UNVERIFIED**) | `.wgpkg` compressed patch archives in `Updates/` | Proprietary | "Check and Repair" (non-interruptible once started) | No player rollback | **"Download updates in advance"** pre-loads `.wgpkg`; **hybrid HTTP + P2P** upload | Per-game folder + `Updates/` staging; tray daemon |

---

## 1. Standalone Launchers

### 1.1 Epic Games Launcher (`BuildPatchServices` / `BuildPatchTool`)
- **Update discovery & manifest format:** Developers upload builds via `BuildPatchTool` (`UploadBinary` / `PatchGeneration`), producing a binary `.manifest` (`FBuildPatchAppManifest` / `IBuildManifest` in UE's `Runtime/Online/BuildPatchServices`). The manifest contains a header (App ID, Build Version, App Name, compression/encryption flags), a `ChunkDataList` (chunk GUIDs, 20-byte SHA-1 hashes, sizes), and a `FileManifestList` (relative file paths, sizes, attributes, file hashes, and ordered chunk GUID references) ([Epic BPT Docs](https://dev.epicgames.com/docs/epic-games-store/publishing-tools/upload-binaries/upload-binaries-with-the-build-patch-tool), [Epic `BuildPatchServices` Docs](https://dev.epicgames.com/docs/epic-games-store/services/bpt/build-patch-tool-instructions-1-7-0), [Legendary](https://github.com/derrod/legendary)).
- **Payload & delta strategy:** Files are split into **1 MiB (`1,048,576` bytes)** chunks stored on CDN under versioned directories such as `ChunksV4/00/<hash>_<guid>.chunk` (`ChunksV2`–`ChunksV5`), compressed with zlib/Oodle. `BuildPatchServices` uses rolling-hash matching (`FRollingHash`) and SHA-1 comparisons against local files to reuse existing chunks on disk. Developers can also run `BuildPatchTool` in `-mode=ChunkDeltaOptimise` (or `BinaryDeltaOptimise`) to pre-compute A→B delta chunks between two specific build versions (`BuildVersionA` → `BuildVersionB`) ([Epic BPT Docs](https://dev.epicgames.com/docs/epic-games-store/publishing-tools/upload-binaries/upload-binaries-with-the-build-patch-tool), [Legendary](https://github.com/derrod/legendary)).
- **Resume, verification, repair, rollback:** Chunks are verified by SHA-1 before assembly; partial downloads resume cleanly from remaining chunks; Verify scans local files against the active manifest and re-fetches only missing/corrupted chunks. Player-initiated rollback is not exposed in the Epic Games Launcher (developers revert the active binary in the Developer Portal).
- **Pre-download & install folders:** Supports pre-loading and background updates while the launcher runs. Each product installs into a user-selected directory containing a hidden `.egstore/` folder holding active `.manifest`, `.mancpn` component files, and a `Pending/` staging area ([Legendary](https://github.com/derrod/legendary)).

### 1.2 Battle.net (Blizzard Agent / NGDP / TACT / CASC)
- **Update discovery:** Uses **NGDP** (Next Generation Distribution Pipeline) and **Ribbit** (TCP/HTTP wrapper on port `1119`, e.g., `*.patch.battle.net:1119` or HTTPS endpoints `*.version.battle.net`) returning signed text tables for `versions`, `cdns`, and `bgdl` (background download). The client fetches text `BuildConfig` and `CDNConfig` files, then binary `Root` (path → Content Key), `Encoding` (Content Key → Encoded Key), `Install`, and `Download` manifests ([WoWDev TACT](https://wowdev.wiki/TACT), [WoWDev Ribbit](https://wowdev.wiki/Ribbit)).
- **Payload & delta strategy:** **TACT** (Trusted Application Content Transfer) fetches **BLTE**-wrapped content-addressed blocks from CDN archive packs (using HTTP range requests guided by `.index` files). BLTE splits payloads into chunks (typically `64 KiB` / `0x10000` bytes) with per-chunk headers specifying compression (`zlib`/`lz4`/none), optional encryption (with **TACT keys** for pre-patches), and checksums ([WoWDev BLTE](https://wowdev.wiki/BLTE), [WoWDev TACT](https://wowdev.wiki/TACT)).
- **Local storage, resume, repair, rollback:** Local data lives in **CASC** (Content Addressable Storage Container): numbered `data.###` archives and `.idx` lookup journals inside a `Data/` directory, plus `.build.info` in the install folder and a local `.product.db` tracking installed products/paths ([WoWDev CASC](https://wowdev.wiki/CASC), [WoWDev TACT](https://wowdev.wiki/TACT)). `Scan and Repair` verifies `.idx`/BLTE integrity against manifests and fetches only broken blocks. No player-facing rollback UI.
- **Background & process model:** A separate background daemon (`Agent.exe`) manages downloads, patching, and `bgdl` pre-downloads of upcoming encrypted patch data across all Blizzard titles.

### 1.3 Rockstar Games Launcher
- **Update discovery & payload:** Uses proprietary HTTPS manifests and checksum lists (exact wire format **UNVERIFIED** publicly) paired with RAGE Engine `.rpf` (Rockstar Package File) archives such as `update.rpf` and DLC `.rpf` files. Updates download compressed archive segments or modified `.rpf` packages from CDN rather than open rsync/CDC blocks ([Rockstar Support](https://support.rockstargames.com/articles/360047419253/How-to-verify-game-files-in-the-Rockstar-Games-Launcher)).
- **Verification, pre-load, self-update:** "Verify game file integrity" recomputes file/archive hashes against the server manifest and re-downloads mismatched segments ([Rockstar Support](https://support.rockstargames.com/articles/360047419253/How-to-verify-game-files-in-the-Rockstar-Games-Launcher)). Major launches support encrypted pre-loads unlocked via key at release time. The launcher itself uses Chromium Embedded Framework (CEF), a privileged helper (`RockstarService`), and atomic self-updates. No player rollback feature.

### 1.4 RSI Launcher (*Star Citizen*)
- **Architecture & discovery:** Built with **Electron** (Node/Chromium UI) calling **native C++ modules** via V8 bindings ([Midi12 Analysis, Dec 2022](https://blog.midi12.re/2022/12/12/Game-Launcher-Analysis/) — *note: covers 2022 Electron launcher architecture; newer RSI Launcher 2.x internals are UNVERIFIED*). The patcher reads a binary `P4K-MANI` manifest whose file-path tables are compressed using a **prefix-Trie** structure ([Midi12 Analysis](https://blog.midi12.re/2022/12/12/Game-Launcher-Analysis/)).
- **Payload & delta strategy:** Almost all assets sit inside a single monolithic CryPak-derived **`Data.p4k`** archive (using ZSTD/Deflate/STORE compression). The **Delta Patcher** compares local chunk manifests against the remote object store and fetches only changed binary chunks over CDN into `Data.p4k`.
- **Resume, verify, channels:** `Verify` validates `Data.p4k` chunks against the manifest; community troubleshooting indicates interrupted downloads or Windows folder permissions can trigger verify loops or download resets if chunks fail validation. Channels (`LIVE`, `PTU`, `EPTU`) install side-by-side in separate folders under `Roberts Space Industries\StarCitizen\<CHANNEL>` ([RSI Support](https://support.robertsspaceindustries.com/hc/en-us/articles/360000140648-Install-the-Star-Citizen-PTU)).

### 1.5 Riot Client (`RMAN`)
- **Update discovery & manifest:** Queries `clientconfig.rpg.riotgames.com` for the product/patchline **RMAN** (Riot Manifest) URL. RMAN files are serialized with **FlatBuffers** (~8 MB for *League of Legends* in 2019), enabling zero-copy parsing of the entire file tree, chunk hashes, and bundle locations ([Riot Engineering Blog, Jul 30 2019](https://technology.riotgames.com/news/supercharging-data-delivery-new-league-patcher) — *date note: 2019 post; specifics reflect 2019 LoL scale*; [Morilli/rman](https://github.com/Morilli/rman)).
- **Payload & delta strategy:** Replaced older binary-diffing (`RADS`, which used JojoDiff-like diffs and suffered heavy CPU/I/O bottlenecks) with **Content-Defined Chunking (CDC)** modeled on **FastCDC** (>1 GB/s/core) plus **zstd** compression. Files split into variable-size chunks (>300,000 chunks for LoL) are packed server-side into `<5,000` multi-megabyte **`.bundle`** archives on AWS S3/CDN; clients fetch needed chunks via **HTTP range requests** or bundle reads, eliminating version-to-version binary diff generation ([Riot Engineering Blog, Jul 30 2019](https://technology.riotgames.com/news/supercharging-data-delivery-new-league-patcher)).
- **Resume, verify, multi-product & self-update:** Disk writes are grouped into **64 MB slices** aligned to chunk boundaries (with a **128 MB** read-ahead download cap) so interrupted updates pause/resume or roll back incomplete writes cleanly ([Riot Engineering Blog, Jul 30 2019](https://technology.riotgames.com/news/supercharging-data-delivery-new-league-patcher)). The unified **Riot Client** manages multiple titles and patchlines (`live`, `pbe`) and self-updates its own binaries via its **Keystone** self-update infrastructure.

### 1.6 itch.io App + `butler` / `wharf`
- **Update discovery & manifest:** Open-source (`github.com/itchio/wharf`, `butler`, `itch`). Builds are pushed to named channels (`windows`, `beta`), producing a **Protocol Buffers** signature (`.pwr.sig`) and patch (`.pwr`), wrapped in a `CompressionSettings` header ([Wharf Docs](https://itch.io/docs/wharf/), [Wharf Patch Format](https://itch.io/docs/wharf/the-patch-format.html)).
- **Payload & two-phase delta strategy:**
  1. **Upload / Default Patch:** `butler push` splits every file into **64 KiB (`65,536` B)** fixed blocks, computes a **4-byte rsync-style rolling weak hash** and an **MD5 strong hash** (chosen for speed), diffs linearly against the previous signature into `BLOCK_RANGE` (copy) and `DATA` (fresh data, ≤4 MB per op) instructions, and compresses with **Brotli quality 1** ([Wharf Docs](https://itch.io/docs/wharf/), [Butler Offline Docs](https://itch.io/docs/butler/offline.html)).
  2. **Server Optimization (`rediff`):** To fix rsync's weakness when 1-byte shifts invalidate 64 KiB blocks (common in compiled binaries), itch.io runs `butler rediff` asynchronously using **`bsdiff`** and recompresses with **Brotli quality 9** ([Butler Offline Docs](https://itch.io/docs/butler/offline.html)).
- **Verify, repair ("healing"), folders:** `butler verify --wounds` checks local files against `.pwr.sig` and emits a **wounds file (`.pww`)** listing damaged 64 KiB blocks (merged up to 4 MiB); `heal` repairs only damaged byte ranges ([Wharf Wounds Format](https://itch.io/docs/wharf/the-wounds-format.html)). Local state is tracked in `.itch/receipt.json.gz`.

### 1.7 GOG Galaxy (Gen 2)
- **Update discovery & depots:** Uses **zlib-compressed JSON** build and depot manifests over HTTPS (`docs.gog.com` + open-source `heroic-gogdl` / `lgogdownloader`). A game is structured into **Packages** containing OS/language/DLC **Depots** ([GOG Depots](https://docs.gog.com/depots/), [GOG Adding Depots](https://docs.gog.com/adding-depots/)).
- **Payload & verification:** Files are split into **zlib-compressed chunks** (~10 MB default chunk sizing in `lgogdownloader`), fetched from CDN paths prefixed by hash (`ab/cd/<hash>`), and verified via **MD5 / SHA-256** ([heroic-gogdl](https://github.com/Heroic-Games-Launcher/heroic-gogdl), [lgogdownloader](https://github.com/Sude-/lgogdownloader)).
- **Repair, rollback, channels:** Includes **Verify / Repair** and a rare **player-facing Rollback** feature: GOG retains historical `Master` manifests so Galaxy can fetch the older manifest and re-download only missing legacy chunks ([GOG Build Branches](https://docs.gog.com/build-branches/)). Supports `Master`, `Staging`, and public or password-protected **Beta** branches ([GOG Build Branches](https://docs.gog.com/build-branches/), [GOG Build Your Game](https://docs.gog.com/build-your-game/)).

### 1.8 Wargaming Game Center (WGC)
- **Update discovery & payload:** Proprietary launcher distributing `.wgpkg` compressed update archives staged in a per-game `Updates/` directory (internal manifest/diffing format **UNVERIFIED** publicly) ([WGC Support](https://na.wargaming.net/support/en/products/wgc/article/23240/)).
- **Distribution, pre-download, repair:** Combines HTTP CDN downloads with optional **P2P (BitTorrent-style) seeding** (user-configurable upload limits / "No uploading"). Supports **"Download updates in advance"** to pre-stage `.wgpkg` files days before patch day, and **Check and Repair** (non-interruptible once started) to verify files against server manifests ([WGC Support](https://na.wargaming.net/support/en/products/wgc/article/23240/)).

---

## 2. Platform Stores as Alternatives

| Store / Platform | Upfront / Annual Cost | Revenue Share | Studio / Technical Requirements | Handles Differential Updates for Us? |
| :--- | :--- | :--- | :--- | :--- |
| **itch.io** (`itch` app + `butler`) | **$0** (no account or submission fee) | **Open Revenue Sharing:** developer sets **0%–100%** (default **10%**), minus payment processor fees (PayPal/Stripe ~2.9% + $0.30) | No approval queue; web uploads capped at ~2 GB (use `butler push` for larger builds or automatic channels). Must comply with basic legal/content ToS. | **Only for users of the desktop `itch` app** (Wharf + `bsdiff` + Brotli). Direct web downloaders still get full zips unless you ship your own updater. |
| **Epic Games Store** (Self-Publishing) | **$100 USD** recoupable submission fee per product | **100% on first $1M net revenue** per product per calendar year (effective **June 1, 2025**, resetting Jan 1) via Epic payments; **88%/12%** above $1M. (*Epic First Run*: 100% for first 6 months regardless of cap.) | Free **IARC** age ratings in Developer Portal (plus regional ratings like GRAC for South Korea); EGS achievements; crossplay across PC storefronts if multiplayer; store review for stability/quality. | **Yes, fully.** Upload via `BuildPatchTool`; Epic Games Launcher handles 1 MiB chunking, `ChunkDeltaOptimise`, SHA-1 verify, and repair automatically. |
| **Microsoft Store** (`MSIX` / `MSIXVC`) | **$0** registration fee (Microsoft eliminated both individual and company onboarding fees) | **12%** cut (**88%** to dev) for PC games on Microsoft commerce; **15%** for non-gaming apps (or **0%** if using own commerce for non-gaming apps) | Package as `.msix`/`.msixbundle` or GDK `.msixvc` (+ `.ekb` encryption); pass Partner Center certification/compliance review & IARC ratings. | **Yes, fully.** `AppxBlockMap.xml` splits files into **64 KB SHA2-256 slices**, enabling automatic OS-level differential updates via Store (or self-hosted via `.appinstaller` `UpdateUri`). |

Sources: [itch.io Wharf](https://itch.io/docs/wharf/), [Butler Offline](https://itch.io/docs/butler/offline.html), [Epic Publishing Tools](https://dev.epicgames.com/docs/epic-games-store/publishing-tools/introduction), [Epic Publishing Workflow](https://dev.epicgames.com/docs/epic-games-store/publishing-tools/publishing-tools-workflow), [Epic First Run](https://dev.epicgames.com/docs/epic-games-store/publishing-tools/epic-first-run), [MS Store Benefits](https://learn.microsoft.com/en-us/windows/apps/publish/get-started/benefits), [MS Free Individual Reg](https://learn.microsoft.com/windows/apps/publish/free-individual-registration), [MS Revamped Company Onboarding](https://learn.microsoft.com/windows/apps/publish/revamped-company-onboarding), [MSIX Differential Updates](https://learn.microsoft.com/windows/msix/desktop/differential-updates), [MSIX Block Map](https://learn.microsoft.com/windows/uwp/app-packages/app-package-block-map), [GDK MSIXVC](https://learn.microsoft.com/en-us/gaming/gdk/pcs/packaging/package-pc-game-original-msixvc).

---

## 3. Multi-Product Hub Design

Mature hubs separate **commercial ownership**, **backend service config**, **mutable release channels**, and **immutable downloadable builds**:

1. **Product / Artifact / Build Hierarchy:**
   - **Epic Developer Portal model:** `Organization -> Product -> Sandbox (Dev / Stage / Live) -> Deployment` alongside `Artifact -> Binaries` and `Offer -> Entitlement` ([Epic Portal Hierarchy](https://dev.epicgames.com/docs/epic-games-store/requirements-guidelines/store-presence/product-settings-sandbox-deployment)). A single `Product` can own multiple `Artifacts` (e.g., Windows client, headless server, DLC).
   - **GOG / itch.io model:** `Product -> Packages -> Depots` (split by OS/language/DLC) ([GOG Depots](https://docs.gog.com/depots/)) or `Game -> Channel -> Build`.
2. **Versions & Channels:**
   - A `Build` is an **immutable** content-addressed manifest + version string (`1.4.2+build89`).
   - A `Channel` (`stable`, `beta`, `staging`, or invite/password-gated) is a **mutable pointer** to a `BuildId`. Keeping historical build manifests/chunks on CDN enables instant server-side channel rollback or client-side version pinning (as GOG Galaxy does) ([GOG Build Branches](https://docs.gog.com/build-branches/)).
3. **Entitlements & Licences (Sales-Model Agnostic):**
   - Keep `Offer` (pricing/SKU/trial/seat/subscription rules) decoupled from `Entitlement`. At login, the hub fetches a signed token or entitlement list (`[{ productId, channelAccess, expiresAt }]`). Download URLs (short-lived signed CDN URLs) or decryption keys (like Blizzard TACT keys) are issued only if an active entitlement matches, which accommodates perpetual keys, institutional seat licences, or subscriptions later without changing the patcher.
4. **Per-Product Install Folders & Local State:**
   - Maintain a central hub registry (analogous to Battle.net's `.product.db` or itch's SQLite/receipts) mapping `{productId, channel}` → `{installPath, activeBuildId, manifestHash}`, plus an in-folder receipt/manifest copy (like `.egstore/` or `.itch/receipt.json.gz`) so the hub can "Locate existing install" if the OS or hub is reinstalled ([Legendary](https://github.com/derrod/legendary), [WoWDev TACT](https://wowdev.wiki/TACT)).
   - Default to a user-writable base directory (e.g., `%LocalAppData%\<Studio>\Library\<Product>`) with per-product path override, and place `Pending/` staging on the **same drive/filesystem** so final swaps use fast atomic renames rather than cross-volume copies.
5. **Launching with Arguments:**
   - Launch records inside the product manifest/config define executable relative path, working directory, and argument templates (e.g., `-channel=beta`, single-use auth exchange code, or telemetry/session flags), spawned via `CreateProcess` without shell interpolation.
6. **Launcher Self-Update:**
   - Never overwrite a running launcher `.exe`/`.dll` in place on Windows. Standard patterns:
     - **Two-process / Daemon model:** Background agent (`Agent.exe` in Battle.net, `Keystone` in Riot Client) updates the UI binaries while the UI process is closed, or
     - **Versioned-folder + stub shim (`Velopack` / Squirrel pattern):** Launcher installs to `app-<version>/`; updates unpack into `app-<newVersion>/`, rewrite a tiny launcher shim or shortcut on exit, and relaunch ([Velopack](https://velopack.io), [Velopack GitHub](https://github.com/velopack/velopack)).

---

## 4. Small-Studio Patterns Without a Big Launcher

### 4.1 Common Pattern: In-Game Check + Separate `updater.exe`
1. **Version Check:** At startup (or menu click), the UE5 game fetches a small signed JSON/Appcast endpoint (`latest.json`) over HTTPS.
2. **Hand-off:** If a newer version exists (or is required), the game displays release notes and prompts the user, spawns `updater.exe --pid <GamePID> --manifest <URL> --install-dir <Path>`, and **exits immediately**.
3. **Wait & Patch:** `updater.exe` calls `OpenProcess` + `WaitForSingleObject` on `<GamePID>` until Windows closes all game file handles, downloads the delta or chunks to a staging folder, verifies hashes, applies changes atomically (`MoveFileEx` with `MOVEFILE_REPLACE_EXISTING`), and relaunches the game.
4. **Drop-in Open-Source Frameworks:**
   - **Velopack** (`velopack.io`, Rust core + C++/C#/JS bindings): packages an exe folder into `Setup.exe`, generates `bsdiff` + `zstd` delta `.nupkg` updates, manages versioned folders, and integrates Authenticode signing ([Velopack](https://velopack.io), [Velopack GitHub](https://github.com/velopack/velopack)).
   - **WinSparkle** (`winsparkle.org`, C/C++): lightweight Appcast XML/RSS checker with Ed25519 signature verification and native Windows UI, though primarily designed around launching full/patch installers rather than fine-grained container block patching ([WinSparkle](https://winsparkle.org), [WinSparkle GitHub](https://github.com/vslavik/winsparkle)).

### 4.2 What Goes Wrong on Windows + UE5
- **Windows File Locking (`.exe`, `.dll`, UE5 `.utoc`/`.ucas`/`.pak`):** Windows locks any running executable and any memory-mapped or open file handle. UE5's **Zen Loader / IoStore** keeps active handles open on `.utoc` and `.ucas` files for the lifetime of the process. Updating in-place while the game runs fails with sharing violations unless the game exits first.
- **UAC & `C:\Program Files` Permissions:** If installed under `Program Files`, a standard-privilege game launching `updater.exe` gets `Access Denied`. Requesting `requireAdministrator` in `updater.exe`'s manifest triggers a UAC prompt on every patch; installing per-user under `%LocalAppData%` (or a user-chosen writable folder) avoids UAC entirely.
- **Windows Defender SmartScreen & Code Signing:** Downloading/executing a newly compiled `updater.exe` triggers SmartScreen ("Windows protected your PC") and AV heuristics. Crucially, Microsoft changed policy so **EV code-signing certificates no longer grant instant SmartScreen bypass**; reputation accrues per binary hash and publisher identity over real-world installs ([WinSparkle](https://winsparkle.org), [Velopack](https://velopack.io)). Keep `updater.exe` **static and unchanged** across game releases, sign it consistently with the same publisher Authenticode certificate, and verify downloaded payloads/manifests with an embedded Ed25519 public key.
- **UE5 IoStore (`.utoc` / `.ucas`) Patch Bloat & `global.utoc`:** Because IoStore packs many assets into contiguous `.ucas` containers, changing one asset or shader can shift byte offsets downstream, bloating naive binary/file diffs; additionally, `global.utoc`/`global.ucas` changes and deleted-asset records must stay strictly synchronized. Using block/chunk-based diffing (64 KiB rolling-hash + `bsdiff` like Wharf, or 1 MiB chunking / `bsdiff`+`zstd` like Velopack) or UE modular `pakchunk` patches avoids re-downloading the full 1.3 GB folder.
- **Self-Replacing `updater.exe` & Interrupted Writes:** `updater.exe` cannot overwrite its own running binary; if it ever needs updating, copy it to `%TEMP%` or stage `updater.new.exe` to swap on next launch. Never stream bytes directly over live `.ucas`/`.pak` files—download to `.tmp`, verify SHA-256, close handles, then atomically rename.

---

## Takeaways for a Small Studio

### What to Copy
1. **Start with itch.io's `wharf`/`butler` model (or Velopack) for v1 patching of a ~1.3 GB UE5 folder:** `wharf`'s 64 KiB block + rsync + `bsdiff` (`rediff`) + Brotli pipeline (or Velopack's `bsdiff` + `zstd` packages) handles byte shifts inside `.ucas`/`.pak` containers without inventing a custom virtual filesystem. You can even host static `.pwr`/`.pwr.sig` or chunk files on any cheap HTTPS CDN / S3 bucket.
2. **Design the manifest & entitlement schema for multi-product + channels on day 1:** Model `Product -> Channel (stable/beta) -> Build -> Artifact` and a signed entitlement check early so graduating from "in-game check + `updater.exe`" to a multi-product hub requires no breaking disk migration.
3. **Default to user-writable per-product folders + static, Authenticode-signed `updater.exe`:** Avoids UAC prompts, builds SmartScreen publisher reputation on the updater binary, and keeps staging (`Pending/`) on the same volume for atomic `MoveFileEx` swaps.
4. **Evaluate Microsoft Store (MSIX) or EGS if external distribution isn't mandatory:** Zero upfront fee on Microsoft Store ($0 reg, 12% game cut, automatic 64 KB block-map deltas) and $100 recoupable / 0% cut under $1M/yr on EGS give free CDN + delta patching + code-signing trust. (Or self-host MSIX via `.appinstaller` `UpdateUri` for OS-handled 64 KB differential updates outside the Store.)

### What to Skip
1. **Skip Blizzard CASC/BLTE virtual filesystems:** Replacing OS files with custom `.idx`/`data.###` containers requires deep UE engine file-system integration for negligible gain at 1.3 GB.
2. **Skip Riot-style FastCDC + FlatBuffers + `.bundle` packing initially:** Worthwhile at 50+ GB / 300k+ chunks / millions of concurrent players; overkill for 1.3 GB where simple 64 KiB–1 MiB chunks or `bsdiff` deltas already yield tiny patches.
3. **Skip P2P seeding (Wargaming style):** Adds NAT/UPnP complexity and user bandwidth complaints while standard object-storage CDN egress for a 1.3 GB app's deltas is pennies.
4. **Skip building a Chromium/Electron hub before product #2 ships:** Ship the lightweight signed `updater.exe` + channel-aware manifest first; build the thin native hub UI only when a second product actually needs unified auth and library management.

---

## Source List

- **Epic Games Store / BuildPatchServices / BuildPatchTool**
  - Upload Binaries with the BuildPatch Tool: https://dev.epicgames.com/docs/epic-games-store/publishing-tools/upload-binaries/upload-binaries-with-the-build-patch-tool
  - BuildPatch Tool Instructions (v1.7.0): https://dev.epicgames.com/docs/epic-games-store/services/bpt/build-patch-tool-instructions-1-7-0
  - EGS Publishing Tools Introduction & Workflow: https://dev.epicgames.com/docs/epic-games-store/publishing-tools/introduction and https://dev.epicgames.com/docs/epic-games-store/publishing-tools/publishing-tools-workflow
  - Product Settings, Sandbox, and Deployment Hierarchy: https://dev.epicgames.com/docs/epic-games-store/requirements-guidelines/store-presence/product-settings-sandbox-deployment
  - Epic First Run & Revenue Share Terms (2025): https://dev.epicgames.com/docs/epic-games-store/publishing-tools/epic-first-run and https://dev.epicgames.com/docs/epic-games-store/requirements-guidelines/epic-first-run/epic-first-run-overview
  - Legendary (open-source EGS client documenting `.manifest` / `.egstore` / `ChunksV4`): https://github.com/derrod/legendary
- **Battle.net (NGDP / TACT / CASC / Ribbit / BLTE)**
  - WoWDev Wiki — TACT: https://wowdev.wiki/TACT
  - WoWDev Wiki — CASC: https://wowdev.wiki/CASC
  - WoWDev Wiki — BLTE: https://wowdev.wiki/BLTE
  - WoWDev Wiki — Ribbit: https://wowdev.wiki/Ribbit
- **Rockstar Games Launcher**
  - Rockstar Support — Verify Game File Integrity: https://support.rockstargames.com/articles/360047419253/How-to-verify-game-files-in-the-Rockstar-Games-Launcher
- **RSI Launcher (*Star Citizen*)**
  - Midi12 — *Star Citizen Game Launcher Analysis* (2022-12-12): https://blog.midi12.re/2022/12/12/Game-Launcher-Analysis/
  - RSI Support — PTU Installation & Channels: https://support.robertsspaceindustries.com/hc/en-us/articles/360000140648-Install-the-Star-Citizen-PTU
- **Riot Client (`RMAN`)**
  - Javier Blazquez, Riot Games Technology Blog — *Supercharging Data Delivery: The New League Patcher* (2019-07-30): https://technology.riotgames.com/news/supercharging-data-delivery-new-league-patcher
  - Open-source RMAN Manifest Tooling: https://github.com/Morilli/rman
- **itch.io (`butler` / `wharf`)**
  - Wharf Protocol Specification: https://itch.io/docs/wharf/
  - Wharf Patch Format (`.pwr`): https://itch.io/docs/wharf/the-patch-format.html
  - Wharf Wounds Format (`.pww` / Healing): https://itch.io/docs/wharf/the-wounds-format.html
  - Butler Offline Diffing & Patching: https://itch.io/docs/butler/offline.html
  - Wharf Reference Implementation: https://github.com/itchio/wharf
- **GOG Galaxy (Gen 2)**
  - GOG Docs — Build Your Game, Depots, Adding Depots, Build Branches: https://docs.gog.com/build-your-game/, https://docs.gog.com/depots/, https://docs.gog.com/adding-depots/, https://docs.gog.com/build-branches/
  - Open-source GOG Gen 2 clients: https://github.com/Heroic-Games-Launcher/heroic-gogdl and https://github.com/Sude-/lgogdownloader
- **Wargaming Game Center**
  - Wargaming Support — WGC Updates & Check and Repair: https://na.wargaming.net/support/en/products/wgc/article/23240/
- **Microsoft Store / MSIX / MSIXVC**
  - MSIX Overview & Differential Updates: https://learn.microsoft.com/windows/msix/overview and https://learn.microsoft.com/windows/msix/desktop/differential-updates
  - App Package Block Map (`AppxBlockMap.xml`): https://learn.microsoft.com/windows/uwp/app-packages/app-package-block-map
  - Microsoft Store Benefits & Zero Registration Fees: https://learn.microsoft.com/en-us/windows/apps/publish/get-started/benefits, https://learn.microsoft.com/windows/apps/publish/free-individual-registration, https://learn.microsoft.com/windows/apps/publish/revamped-company-onboarding
  - GDK MSIXVC Packaging & Encryption: https://learn.microsoft.com/en-us/gaming/gdk/pcs/packaging/package-pc-game-original-msixvc, https://learn.microsoft.com/en-us/gaming/gdk/pcs/packaging/pc-package-encryption, https://learn.microsoft.com/en-us/gaming/gdk/pcs/packaging/package-and-upload-pc-game
- **Small-Studio Windows Updaters**
  - Velopack: https://velopack.io and https://github.com/velopack/velopack
  - WinSparkle: https://winsparkle.org and https://github.com/vslavik/winsparkle
