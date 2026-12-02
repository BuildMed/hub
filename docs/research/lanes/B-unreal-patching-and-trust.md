# Research Report (Topic B): Unreal Engine 5.8 Patching & Windows Trust

*Date verified: 2026-12-02. Local engine inspected: Unreal Engine 5.8.4 (`C:/Program Files/Epic Games/UE_5.8`).*

---

## Summary Table

### Part 1 — Unreal Engine 5.8 Patching Mechanisms

| Mechanism | What it produces / does | Host requirement | Updates C++ `.exe`/`.dll`? | IoStore (`.utoc`/`.ucas`) support | EULA shippability & key dependencies |
|---|---|---|---|---|---|
| **BuildPatchTool** (`BuildPatchTool.exe` v1.9.0) | Offline CLI generating compressed binary `.manifest`, `1 MiB` rolling-hash `.chunk` files, `.chunkdb`, and `.delta` diffs | Build/CI pipeline only (outputs static files) | Yes (chunks all staged files) | Yes (chunks `.pak`, `.utoc`, `.ucas`, `.exe`, `.dll` as opaque files) | **Engine Tool (`Program`) — do NOT ship to end users.** Runs in CI only. |
| **BuildPatchServices** (`Runtime/Online/BuildPatchServices`) | Runtime C++ module that downloads manifests/chunks/deltas over HTTP, verifies SHA-1/SHA-256, recycles local chunks, and patches files on disk | Plain static HTTP/HTTPS server or CDN | Yes (patches any file in `BuildRoot`) | Yes (file-level / rolling-byte chunking over any staged file) | **Runtime Engine Code — shippable** in game or standalone UE `Program` updater. Pulls `Core`, `CoreUObject`, `Analytics`, `AnalyticsET`, `HTTP`, `Json`, `OpenSSL 1.1.1t` (OpenSSL/SSLeay dual license). |
| **ChunkDownloader** (`Plugins/Runtime/ChunkDownloader`) | Runtime plugin downloading `.pak` files listed in `BuildManifest-<Platform>.txt` and mounting them via `FCoreDelegates::MountPak` | Plain static HTTP/HTTPS server or CDN | **No** (content `.pak`s only, mounted at runtime) | **Broken out of the box** (only cleans `*.pak`; `MountPak` fails on `.utoc`/`.ucas` or missing `.utoc`) | **Runtime Plugin — shippable.** Pulls `Core`, `ApplicationCore`, `CoreUObject`, `HTTP` (and `OpenSSL 1.1.1t` via `HTTP` on Win64), plus `PakFile` delegate. |
| **Pak / IoStore Patch Paks** (`-generatepatch -basedonreleaseversion`) | UAT/UnrealPak/IoStore workflow creating `_P.pak`, `_P.utoc`, `_P.ucas` sidecars relative to a saved release | Any transport (must deliver sidecars into `Content/Paks`) | **No** (cooked assets/content only) | Native (`-GenerateDiffPatch` excludes identical `FIoChunkId`s) | **Build/Packaging Tools (`Developer/IoStoreUtilities`, `AutomationTool`, `UnrealPak`) — do NOT ship.** Only generated `_P.*` data ships. |

### Part 2 — Windows Trust, Code Signing & Update Integrity

| Option / Mechanism | SmartScreen behaviour (2026) | Cost & billing cadence (seen 2026-12-02) | Eligibility / Constraints | Best fit |
|---|---|---|---|---|
| **Unsigned / Self-signed** | Severe `"Windows protected your PC"` warning; zero reputation carry-over across builds | $0 | Enterprise policies often block outright | Internal dev only |
| **Azure Artifact Signing** (formerly Trusted Signing) | Shows verified publisher name; builds reputation over time per cert/hash | **Basic:** $9.99/mo (5,000 sigs/mo); **Premium:** $99.99/mo (100,000 sigs/mo); $0.005/sig overage (recurring) | Paid Azure Pay-As-You-Go required; **Individuals:** US & Canada only; **Orgs:** US, Canada, EU, UK, AU, JP, etc. (1–20 business days vetting) | Lowest-friction cloud HSM signing for an eligible small studio |
| **OV Code Signing** (Certum SimplySign, SSL.com, Sectigo) | Treated **identically to EV** by SmartScreen since Microsoft's 2024 policy change; builds reputation over time | **~$99–$715/yr** recurring (e.g., Certum SimplySign from ~$99–$249/yr; SSL.com eSigner from $180/yr or $20/mo; Sectigo ~$515–$715/yr list) | Mandatory FIPS 140-2 L2 / EAL 4+ hardware token or cloud HSM since June 1, 2023; 460-day max cert validity | Best fallback if outside Azure Artifact Signing's supported countries |
| **EV Code Signing** | **No longer bypasses SmartScreen** automatically; builds reputation like OV | **~$289–$1,300+/yr** recurring (e.g., Certum SimplySign EV $459/yr; SSL.com EV $349/yr 1-yr; Sectigo EV ~$715/yr) | Stricter org vetting; only needed for kernel drivers (WHCP) or enterprise procurement mandates | Unnecessary extra cost for a game/updater |
| **SignPath** (`signpath.org` / `signpath.io`) | Uses SignPath Foundation cert (OSS) or BYO OV/EV cert (commercial) | **Free** for pure OSS; **custom commercial quote** for closed-source | **Closed-source commercial products do NOT qualify** for free Foundation tier | Not viable as a free option for closed-source |
| **Signed Update Manifests** (`minisign` / `signify` / Ed25519 vs `TUF`) | Orthogonal to SmartScreen (verifies update payload inside updater) | $0 (ISC / Apache-2.0 / MIT libraries) | Must include local monotonic version tracking (and expiry/key rotation if using TUF) | Mandatory alongside Authenticode to prevent MITM/CDN-hack/rollback attacks |

---

## Part 1: What Unreal Engine 5.8 Offers for Patching

### 1. BuildPatchTool and BuildPatchServices

#### What It Produces and How It Works
- **Chunked manifest architecture:** Inspected locally in `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/`. It splits every file in `-BuildRoot` into content-addressed chunks using a 64-bit polynomial rolling hash (`FRollingHash`) and SHA-1 (`ChunkData.h`, `BuildPatchSettings.h`).
- **Chunk sizes:** Default chunk window is **`1048576` bytes (1 MiB)** (`FDirectoryChunkerConfiguration::OutputChunkWindowSize` at `BuildPatchSettings.h:429`), configurable via `-ChunkWindowSize` and clamped between **`32000` bytes (32 KB)** and **`10485760` bytes (10 MiB)** (`BuildPatchTool.exe -mode=ChunkBuildDirectory -help`).
- **Storage format:** Chunks are stored with a binary header (`FChunkHeader`, magic `0xB1FE3AA2`), **zlib-compressed** (`NAME_Zlib` at `ChunkData.cpp:667, 920`), and optionally **AES-256-GCM encrypted** (`ChunkData.cpp:651, 888`).
- **Manifest format (`.manifest`):** Binary compressed manifest (`FManifestHeader`, magic `0x44BEC00C`, `ManifestData.cpp:22`; legacy JSON manifests still readable). Stores `AppID`, `AppName`, `BuildVersion`, `BuildId`, `LaunchExe`, `LaunchCommand`, `PrereqIds`/`PrereqPath`/`PrereqArgs`, `UninstallActionPath`/`Args`, custom fields, install tags, and per-file chunk stitch lists (`FChunkPart` GUID + offset + size) alongside per-file MD5, SHA-1, and SHA-256 hashes (`IBuildManifest.h`, `ManifestData.h:91-200`).
- **Delta optimisation (`-mode=ChunkDeltaOptimise`):** Even if bytes shift inside a `.pak`/`.ucas`/`.exe`, `ChunkDeltaOptimiser` compares `ManifestA` and `ManifestB` using a smaller sliding scan window (default **`8191` bytes**, accepted range **`128 B` to `128 KiB`**) and emits new **`1 MiB`–`10 MiB`** diff chunks plus a `.delta` manifest at `Deltas/<DestBuildId>/<SourceBuildId>.delta` (`BuildPatchSettings.h:497-544`, `BuildPatchUtil.cpp:224-236`, `BuildPatchTool.exe -mode=ChunkDeltaOptimise -help`). Note: if `Pak`/`IoStore` blocks are compressed or encrypted, a small asset change inside a single compressed block changes the compressed bytes downstream of the edit; keeping `-PatchSource` layout ordering or reasonable IoStore/Pak compression block sizes limits blast radius.

#### Is `BuildPatchTool` Usable Outside Epic Games Store / Dev Portal?
- **Yes — there are two distinct distributions with the same name:**
  1. **Epic Games Developer Portal BPT** (`dev.epicgames.com/docs/epic-games-store/services/buildpatch-tool/instructions`): downloaded from the Dev Portal and takes `-OrganizationId`, `-ProductId`, `-ArtifactId`, `-ClientId`, `-ClientSecretEnvVar` (`UploadBinary` mode) to push builds into EGS sandboxes.
  2. **In-tree UE 5.8 `BuildPatchTool.exe`** (`C:/Program Files/Epic Games/UE_5.8/Engine/Binaries/Win64/BuildPatchTool.exe`, version **1.9.0**, target descriptor `BuildPatchTool-Win64-Shipping.target`): bundled with UE 5.8 and operates **100% offline/locally** on `-BuildRoot` and `-CloudDir` with no EOS/EGS credentials. Running `BuildPatchTool.exe -help` confirms 10 local modes: `ChunkBuildDirectory`, `ChunkDeltaOptimise`, `ExtractMetaData`, `InstallManifest`, `DiffManifests`, `Compactify`, `Enumeration`, `MergeManifests`, `PackageChunks`, and `VerifyChunks`.

#### Can `BuildPatchServices` Ship in a Game or Separate Updater `.exe`?
- **Yes.** `BuildPatchServices` resides in `Engine/Source/Runtime/Online/BuildPatchServices` (a Runtime module, with zero `UnrealEd`/`Editor`/`Developer` dependencies in `BuildPatchServices.Build.cs`).
- It exposes `IBuildPatchServicesModule` (`IBuildPatchServicesModule.h`) and `IBuildInstaller` (`IBuildInstaller.h`) with full support for fresh install (`MakeInstall`), delta update (`MakeUpdate`), verify/repair (`MakeRepair`), verify-only (`MakeVerifyOnly`), uninstall (`MakeUninstall`), resumable staging, disk space checks, rate limiting, and prerequisite execution (`BuildPatchSettings.h:63-378`).
- Because it has no Editor dependency, it can be linked either inside the Shipping game or inside a minimal standalone UE `TargetType.Program` updater/launcher `.exe` (the exact architecture `BuildPatchTool.exe` itself uses). Caveat: a running Windows `.exe` cannot overwrite itself in-place while locked, so in-game patching cannot update the game's own `.exe`/`.dll` without a separate updater/bootstrapper process.

#### Hosting Requirements
- **Plain static HTTP/HTTPS server or CDN** (e.g., S3 + CloudFront, Cloudflare R2, nginx). No server-side compute is required (`IBuildPatchServicesModule::SetCloudDirectories` accepts HTTP/HTTPS base URLs; `CloudChunkSource.cpp` fetches chunks via UE's `HTTP` module).
- For `EFeatureLevel::Latest` unencrypted builds, `BuildPatchUtil.cpp:58-72` and `ManifestData.cpp:101-108` resolve chunks at `<CloudRoot>/ChunksV5/plain/<00..99>/<MiniBase64RollingHash>_<MiniBase64Guid>.chunk` and deltas at `<CloudRoot>/Deltas/<DestBuildId>/<SrcBuildId>.delta`.
- If private/authenticated downloads are desired later, `BuildPatchServices` supports optional `FMessageHandler` callbacks to mint signed/expiring CDN URLs (`UriProvider.cpp:25-83`, `CloudChunkSource.cpp:719-735`).

#### Licence & Modules Pulled In
- **EULA status:**
  - `BuildPatchServices` is **Runtime Engine Code** (`Engine/Source/Runtime/`) and **may ship** in a standalone Product (subject to Epic's EULA terms and royalty rules above $1M lifetime gross revenue).
  - `BuildPatchTool.exe` (`TargetType: "Program"` in `BuildPatchTool-Win64-Shipping.target`) is a build/packaging tool (**Engine Tool** under Epic's EULA §25 definition: *"other software that may be used to develop standalone products based on the Licensed Technology"*) — keep it in CI/build scripts and **do NOT ship `BuildPatchTool.exe` to end users**.
- **Modules pulled in (`BuildPatchServices.Build.cs:15-56`):**
  - Public: `Core`
  - Private: `CoreUObject`, `Analytics`, `AnalyticsET`, `HTTP`, `Json`
  - ThirdParty (Win64): **`OpenSSL 1.1.1t`** (`Engine/Source/ThirdParty/OpenSSL/OpenSSL.tps`), governed by the **dual OpenSSL / Original SSLeay license** (`Engine/Source/ThirdParty/Licenses/OpenSSL_License.txt`). Note: `HTTP.Build.cs:88-96` already requires `OpenSSL` on Windows (unless `bUseXCurl` is enabled), so any UE Windows Shipping binary using `HTTP` already pulls it in. Its SSLeay/OpenSSL terms require retaining copyright notices and attribution (e.g., in `ThirdPartyNotices.txt` / documentation).

---

### 2. The `ChunkDownloader` Plugin

#### What It Does
- Located at `C:/Program Files/Epic Games/UE_5.8/Engine/Plugins/Runtime/ChunkDownloader` (`EnabledByDefault: true`, `Type: Runtime` in `ChunkDownloader.uplugin`).
- Provides `FChunkDownloader` (`ChunkDownloader.h`), which downloads a plain-text manifest (`BuildManifest-<PlatformName>.txt`, e.g., `BuildManifest-Windows.txt`) from configured CDN URLs, maps numeric `ChunkId`s to ordered lists of container files, caches them under `<ProjectPersistentDownloadDir>/PakCache/`, and mounts them asynchronously at runtime via `FCoreDelegates::MountPak` (`ChunkDownloader.cpp:191, 418, 1178`).

#### Hosting Needs
- **Plain static HTTP/HTTPS server or CDN.** Configured in `DefaultGame.ini` under `[/Script/Plugins.ChunkDownloader]` (`CdnBaseUrls=...`, `ChunkDownloader.cpp:530-552`).
- Serves `<CdnBaseUrl>/<ContentBuildId>/BuildManifest-<PlatformName>.txt` and the tab-delimited entries' `<RelativeUrl>` files (`ChunkDownloader.cpp:334-366, 1178-1179`). Cache-control headers should disable long caching on `BuildManifest-*.txt` or vary `<ContentBuildId>` per release.

#### Limits (Critical Findings in UE 5.8 Source)
1. **Incompatible with IoStore (`.utoc`/`.ucas`) out of the box:**
   - `ChunkDownloader.cpp:438` only scans for `*.pak` when pruning orphaned cache files (`FileManager.FindFiles(StrayFiles, *CacheFolder, TEXT("*.pak"))`).
   - `ChunkDownloader.cpp:188-191` loops over every `FPakFileEntry` in a chunk and passes it to `FCoreDelegates::MountPak.Execute(FullPathOnDisk, PakReadOrder)`.
   - Meanwhile, `FPakPlatformFile::Mount` (`IPlatformFilePak.cpp:6123-6196`) checks for a companion `.utoc` whenever IoStore is active and **fails the mount** (`"utoc not found"`) if `bMountFailOnMissingUtoc` is true (`IPlatformFilePak.cpp:72, 6186-6191`). Putting `.utoc`/`.ucas` as separate manifest entries causes `MountPak` to run directly on `.utoc`/`.ucas` and fail; omitting them causes `.pak` mounting to fail unless IoStore is disabled (`bUseIoStore=False`) or `ChunkDownloader` is customized.
   - *(Note: UE 5.8 also contains `Engine/Source/Runtime/Experimental/IoStore/OnDemand/` — an experimental successor for streaming IoStore containers on demand — whereas `ChunkDownloader` remains a legacy `.pak`-focused plugin.)*
2. **Whole-file `.pak` replacement (no byte/chunk delta patching):** If one asset inside a 300 MB `.pak` changes, players redownload the entire 300 MB `.pak` (`Download.cpp:100, 121`).
3. **Cannot update executables or engine binaries:** Only mounts content `.pak`s inside the running game (`MountPak`). Code/`.exe`/`.dll` updates still require a separate installer/updater.
4. **Weak integrity checking & infinite retries:** SHA-1 verification only runs if `FileVersion` starts with `"SHA1:"` (`Download.cpp:81-89`, `ChunkDownloader.cpp:939-943`); `LoadManifest` trusts `SizeOnDisk == Entry.FileSize` on startup (`ChunkDownloader.cpp:468-471`) unless `ValidateCache()` is explicitly called. Failed downloads retry indefinitely with a linear backoff capped at 60 seconds (`Download.cpp:184-200`).

#### Licence & Modules Pulled In
- **EULA status:** `ChunkDownloader` is a **Runtime** plugin (`ChunkDownloader.uplugin:16`) and **may ship** in a Product under Epic's EULA.
- **Modules pulled in (`ChunkDownloader.Build.cs:9-16`):** `Core`, `ApplicationCore`, `CoreUObject`, `HTTP` (which pulls `OpenSSL 1.1.1t` on Win64), plus runtime `PakFile` via `FCoreDelegates::MountPak` / `OnUnmountPak`.

---

### 3. Pak / IoStore Patch Paks and `-generatepatch` / `-basedonreleaseversion`

#### How the Flow Works
Inspected in `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Programs/AutomationTool/Scripts/CopyBuildToStagingDirectory.Automation.cs` and `Engine/Source/Developer/IoStoreUtilities/Private/IoStoreUtilities.cpp` / `IoStoreWriter.cpp`:
1. **Baseline release (`-createreleaseversion=1.0`):** `BuildCookRun` saves release metadata (including `AssetRegistry.bin` and baseline `.pak`/`.utoc`/`.ucas` containers) under `<ProjectRoot>/Releases/1.0/<Platform>/` (`ProjectParams.cs:3105-3115`).
2. **Patch build (`-generatepatch -basedonreleaseversion=1.0`):**
   - `CopyBuildToStagingDirectory.Automation.cs:3874-3876` appends `_P` to container/pak names (`GetPakFilePostFix`).
   - For `.pak` non-IoStore files, UAT invokes `UnrealPak` with `-generatepatch=<BasePakPath>` (`CopyBuildToStagingDirectory.Automation.cs:363-366`).
   - For IoStore (`-iostore`), UAT passes `-PatchSource=<BaseRelease/*.utoc> -GenerateDiffPatch` to the IoStore command (`CopyBuildToStagingDirectory.Automation.cs:425-432, 4665-4688`, `IoStoreUtilities.cpp:9817-9829`). `IoStoreWriter` hashes every `FIoChunkId` against `PatchSourceReaders` and excludes identical chunks, emitting sidecar `*_P.utoc` / `*_P.ucas` (plus `*_P.pak` for non-asset loose files like `.ini`/`.res` per `CopyBuildToStagingDirectory.Automation.cs:4655-4660`).
3. **Layout preservation without diff sidecars:** If `-basedonreleaseversion` is used *without* `-generatepatch`, `IoStoreWriter::EnableDiskLayoutOrdering` (`IoStoreUtilities.cpp:5167`, `IoStoreWriter.cpp:2245-2255`) preserves the physical byte layout of unchanged chunks from the previous container so external binary/chunk diff tools (like `BuildPatchTool`) achieve small deltas.

#### How Patch Size Behaves with Cooked Assets
- **Package / `FIoChunkId` granularity:** The smallest unit in a `_P.pak` or `_P.utoc`/`_P.ucas` is an entire cooked package or bulk/shader chunk (`dev.epicgames.com/documentation/en-us/unreal-engine/how-to-create-a-patch-in-unreal-engine`). Modifying one property re-emits that whole cooked package.
- **Re-cook blow-up risks:** If cooking is non-deterministic (uninitialized properties, timestamps, re-saved legacy assets, shader library reordering in `global.utoc`/`global.ucas` or `.ushaderbytecode`), unchanged assets produce different binary bytes or hashes, causing `UnrealPak`/`IoStore` to include gigabytes of "changed" packages or global shader containers in `_P.*`.
- **No C++ / `.exe` coverage:** `-generatepatch` only packages staged content containers; any C++ change requires updating the Win64 binaries separately. Moreover, accumulating `_P` patches across many releases requires either shipping cumulative patches against `1.0` or chaining `_P` files cleanly in `Content/Paks`.

#### Licence & Modules Pulled In
- **EULA status:** `AutomationTool`, `UnrealPak`, and `IoStoreUtilities` (`Engine/Source/Developer/IoStoreUtilities/`) are **Engine Tools** (`Developer/` and `Programs/`) and **must NOT ship** in the product. Only the generated `.pak` / `.utoc` / `.ucas` data files ship to end users, read at runtime by `PakFile` and `IoStore` (`Runtime/Core`).

---

## Part 2: Trust on Windows

### 1. Windows Defender SmartScreen Behaviour & Reputation Building

- **Unsigned or self-signed binaries:** Trigger the blocking `"Windows protected your PC"` modal with `"Unknown publisher"` (requires clicking *More info -> Run anyway*; managed enterprise endpoints frequently block execution). Every new build hash starts with **zero** reputation (`learn.microsoft.com/en-us/windows/apps/publish/store-policies/smartscreen-reputation-for-app-developers`).
- **2024 EV Policy Change (Critical):** Historically, Extended Validation (EV) certificates bypassed SmartScreen on day one. Under Microsoft's updated Trusted Root Program & SmartScreen policy (2024), **EV certificates no longer grant instant SmartScreen reputation**. **OV and EV certificates are treated identically** on initial release: both show the SmartScreen warning on a brand-new binary hash until reputation builds (`learn.microsoft.com/en-us/windows/apps/publish/store-policies/smartscreen-reputation-for-app-developers`).
- **How reputation builds:** SmartScreen combines **file-hash reputation** (whether enough Windows users download/run that exact SHA-256 without malware signals) and **publisher reputation** (whether the signing certificate's subject/identity has a positive track record). Signing every `.exe`, `.dll`, and installer consistently with the **same** CA-issued certificate—and always applying an **RFC 3161 timestamp**—lets publisher reputation carry forward across updates and survive certificate expiration/renewal, softening warnings over time. Distributing via Microsoft Store is the only path with instant SmartScreen bypass (Microsoft re-signs Store packages), which does not apply to off-Store distribution.

### 2. Code-Signing Options & Current Prices

#### Industry Baseline Rules (Mandatory Since June 1, 2023)
- Under **CA/Browser Forum Ballot CSC-13** (effective **June 1, 2023**), private keys for **all** publicly trusted code-signing certificates (**both OV and EV**) must be generated and stored in a **FIPS 140-2 Level 2 / FIPS 140-3 / Common Criteria EAL 4+** hardware cryptographic module (physical USB token, local/cloud HSM, or CA-managed cloud signing). Exportable `.pfx`/`.p12` software keys are no longer issued.
- Maximum certificate validity is capped at **460 days (~15 months)**; multi-year purchases require periodic reissuance (`ssldragon.com`, CA/B Forum rules).

#### Option Comparison (All Costs Recurring)

| Provider / Tier | Type | Current Price (seen 2026-12-02) | Hardware / CI Setup | Eligibility & Notes |
|---|---|---|---|---|
| **Microsoft Azure Artifact Signing** (formerly Trusted Signing) | Cloud HSM (short-lived certs rotated per signing) | **Basic:** **$9.99/mo** (5,000 sigs/mo); **Premium:** **$99.99/mo** (100,000 sigs/mo); **$0.005/sig** overage. *Not prorated; recurring monthly.* ([azure.microsoft.com](https://azure.microsoft.com/en-us/pricing/details/artifact-signing)) | Fully cloud/API-based (Azure CLI / `TrustedSigning` / `signtool` integration); zero USB token shipping | Requires paid Pay-As-You-Go Azure subscription. **Individuals:** US & Canada only (Entra Verified ID + matching Individual billing account). **Organizations:** US, Canada, EU, UK, Australia, NZ, Japan, South Korea, Singapore, Switzerland, Norway, Israel; 1–20 business days vetting ([learn.microsoft.com](https://learn.microsoft.com/en-us/azure/artifact-signing/overview)). |
| **Certum (SimplySign Cloud or Card)** | OV ("Standard") or EV | **OV Cloud (SimplySign):** ~$99–$249/yr (reseller to direct); **EV Cloud (SimplySign):** **$459.00 net/yr** (card set $429/yr) ([certum.store](https://certum.store)). *Recurring annual.* | Cloud HSM via SimplySign app/TOTP or physical crypto card | Open Source cert (€25–€69/yr) is for OSS only; commercial closed-source needs Standard/OV or EV. |
| **SSL.com (OV / EV + eSigner)** | OV / IV or EV | **OV/IV eSigner:** from **$180/yr** ($15/mo annual tier, 240 sigs/yr) or **$20/mo**; **EV Cert:** **$349/yr** (1-yr) down to $249/yr (3-yr), plus **eSigner cloud add-on ~$29/mo** for CI/CD API ([ssl.com](https://www.ssl.com/certificates/ev-code-signing)). *Recurring.* | USB YubiKey token or eSigner cloud HSM API | Automated CI/CD without a plugged-in USB token requires paying for eSigner cloud signing. |
| **Sectigo / DigiCert** | OV or EV | **Sectigo EV/OV:** ~$515–$715/yr list (discounts via resellers); **DigiCert KeyLocker:** from **~$83–$99+/mo (~$1,000+/yr)** ([sectigo.com](https://www.sectigo.com), [digicert.com](https://www.digicert.com)). *Recurring.* | USB token or DigiCert KeyLocker cloud | Enterprise-priced; no SmartScreen advantage over cheaper OV/Artifact Signing. |
| **SignPath** (`signpath.org` / `signpath.io`) | Signing governance SaaS | **Free tier:** $0 (OSS only); **Commercial:** custom enterprise quote (no public self-serve price). *Recurring.* | Cloud CI/CD orchestration + BYO OV/EV cert or HSM | **Closed-source commercial products do NOT qualify** for the free SignPath Foundation tier (requires OSI-approved OSS license, no proprietary components, no commercial dual-licensing; signs under "SignPath Foundation" publisher) ([signpath.org/terms](https://signpath.org/terms)). |

### 3. Signing the Update Data Itself (Manifests, Chunks & Rollback Protection)

Authenticode only protects the updater/game `.exe` and `.dll`s; it does **not** authenticate `.manifest`, `.chunk`, `.pak`, `.utoc`, or `.ucas` files downloaded from a CDN. If a CDN account, DNS record, or S3 bucket is compromised—or an attacker MITMs HTTP—an unsigned manifest lets an attacker serve malicious assets or downgrade the client to an old vulnerable `.exe`.

#### Approaches
1. **Minisign / Signify (Ed25519 detached signatures) — lightweight, single-studio friendly:**
   - **`minisign`** (`https://jedisct1.github.io/minisign/`, **ISC license** — permissive, shippable) and OpenBSD **`signify`** (`https://man.openbsd.org/signify`, **ISC license**) sign arbitrary files/manifests using **Ed25519**.
   - **How it works:** Keep the Ed25519 private signing key offline or in a protected CI secret; embed the tiny 32-byte public key inside the Authenticode-signed updater binary. The CI pipeline signs the update manifest (e.g., `release.manifest.minisig`, covering build version, file/chunk SHA-256 hashes, and sizes). The updater verifies the manifest's Ed25519 signature *before* downloading or applying chunks, and verifies every downloaded chunk/file hash against the manifest. (Verifying Ed25519 in C++ can use `libsodium` [ISC] or a small permissive Ed25519 implementation, or `OpenSSL 1.1.1t` which UE already ships and supports `EVP_PKEY_ED25519` — **UNVERIFIED** whether UE 5.8's `OpenSSL` build enables Ed25519 symbols in `Build.cs` export headers without checking symbol exports.)
   - **Downgrade / rollback protection (must be built explicitly):** `minisign` itself is stateless. Store a strictly monotonic integer `sequence` (or semantic build counter) inside the signed manifest (or `minisign`'s authenticated **trusted comment**). The updater persists the highest installed `sequence` locally and **rejects** any manifest with `incoming.sequence < installed.sequence` (unless an explicit authenticated downgrade override is built).
   - **Freeze protection:** Include a `published_at` / `expires_at` timestamp in the signed manifest so the updater can warn if a CDN serves stale frozen metadata.
2. **TUF (The Update Framework) — full compromise-resilient standard:**
   - Specification at `https://theupdateframework.github.io/specification` (**Apache-2.0 / MIT** reference implementations).
   - Splits trust across four signed JSON metadata roles: **`root`** (offline quorum keys, authorizes key rotation/revocation), **`targets`** (maps build files/hashes/versions), **`snapshot`** (consistent view across targets), and **`timestamp`** (online key, short TTL such as 1–7 days).
   - **Built-in protections:** Automatically enforces monotonic role `version` numbers (anti-rollback), short `expires` on `timestamp`/`snapshot` (anti-freeze), and key revocation via `root` without shipping a new updater binary.
   - **Trade-off:** Significantly more operational machinery (4 key roles, periodic `timestamp` re-signing cron job so clients don't expire) than a single studio needs on day one, though TUF-style `version` + `expires` fields can be adopted inside a simple Ed25519-signed JSON/binary manifest.

---

## Takeaways for a Small Studio

1. **Best Unreal patching architecture for both a game updater today and a multi-product launcher later:** Use **`BuildPatchTool.exe` (in CI only)** + **`BuildPatchServices` (shipped in a standalone UE `TargetType::Program` updater/launcher `.exe`)** backed by a **plain static HTTPS CDN** (e.g., S3/R2 + CloudFront).
   - Unlike `ChunkDownloader` or `_P.pak`/`_P.utoc` patches, `BuildPatchServices` handles **everything** in one uniform flow: `.exe`/`.dll` updates, IoStore `.utoc`/`.ucas` files, prerequisites, install/repair/verify/uninstall, and **multiple `AppID`s / products**—directly matching the future multi-product launcher requirement.
   - Its `ChunkBuildDirectory` + `ChunkDeltaOptimise` pipeline keeps patches small even on a 1.4 GB Windows build, while still working cleanly if you enable `-PatchSource` layout ordering in IoStore.
   - **Avoid `ChunkDownloader`** for a Windows Shipping UE 5.8 game: it only cleans/mounts `.pak`s, breaks when IoStore `.utoc`/`.ucas` is enabled, cannot patch `.exe`/`.dll` files, and only does full-pak replacement.
2. **EULA & permissive-licence compliance:**
   - Keep `BuildPatchTool.exe`, `UnrealPak`, `AutomationTool`, and `IoStoreUtilities` strictly on CI/build machines (they are Engine Tools).
   - `BuildPatchServices` is Runtime Engine Code and may ship in your standalone updater/launcher `.exe`. Audit and ship the `OpenSSL 1.1.1t` notice (`Engine/Source/ThirdParty/Licenses/OpenSSL_License.txt`) in `ThirdPartyNotices.txt` (note: UE's `HTTP` module already pulls `OpenSSL` on Win64).
3. **Code signing choice — skip EV, use Azure Artifact Signing (if eligible) or Certum SimplySign OV:**
   - Since Microsoft removed EV's instant SmartScreen bypass in 2024, **do not pay $300–$1,300/yr for EV**.
   - **First choice:** **Azure Artifact Signing Basic ($9.99/mo, 5,000 sigs/mo)** if your legal entity (or US/Canada individual) is in a supported country—zero hardware token headaches, seamless CI/CD integration, and full SmartScreen publisher reputation accumulation.
   - **Fallback (if outside Azure's supported countries):** **Certum SimplySign OV** (~$99–$249/yr cloud HSM) or **SSL.com OV + eSigner** (~$180+/yr), signing every `.exe`, `.dll`, and installer with the same cert + RFC 3161 timestamp.
   - **Rule out SignPath's free tier:** it is strictly for OSI-approved open-source software with no closed-source components.
4. **Authenticate the update feed itself:**
   - Because `BuildPatchServices` manifests are not asymmetrically signed by default (their optional encryption is symmetric AES-256-GCM, unsuitable as a public client trust root), wrap or accompany the `.manifest` URL fetch with an **Ed25519-signed envelope** (e.g., `minisign` format or a small Ed25519-signed JSON wrapper containing `{ product_id, build_sequence, published_at, manifest_url, manifest_sha256 }`) verified against an embedded public key in your Authenticode-signed updater. Persist `build_sequence` locally to block rollback attacks. If you later scale to untrusted third-party mirrors, upgrade the envelope to full **TUF** (`root`/`targets`/`snapshot`/`timestamp`).

---

## Source List

### Local Unreal Engine 5.8 Files (`C:/Program Files/Epic Games/UE_5.8`)
- `C:/Program Files/Epic Games/UE_5.8/Engine/Binaries/Win64/BuildPatchTool.exe` (CLI `-help`, `-mode=ChunkBuildDirectory -help`, `-mode=ChunkDeltaOptimise -help`, `-mode=InstallManifest -help`)
- `C:/Program Files/Epic Games/UE_5.8/Engine/Binaries/Win64/BuildPatchTool-Win64-Shipping.target`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/BuildPatchServices.Build.cs`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/Public/Interfaces/IBuildPatchServicesModule.h`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/Public/Interfaces/IBuildInstaller.h`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/Public/Interfaces/IBuildManifest.h`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/Public/BuildPatchSettings.h`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/Private/BuildPatchUtil.cpp`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/Private/Data/ChunkData.h` and `ChunkData.cpp`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/Private/Data/ManifestData.h` and `ManifestData.cpp`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/Private/Installer/CloudChunkSource.cpp`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/BuildPatchServices/Private/Installer/UriProvider.cpp`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Online/HTTP/HTTP.Build.cs`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/ThirdParty/OpenSSL/OpenSSL.tps`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/ThirdParty/Licenses/OpenSSL_License.txt`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Plugins/Runtime/ChunkDownloader/ChunkDownloader.uplugin`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Plugins/Runtime/ChunkDownloader/Source/ChunkDownloader.Build.cs`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Plugins/Runtime/ChunkDownloader/Source/Public/ChunkDownloader.h`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Plugins/Runtime/ChunkDownloader/Source/Private/ChunkDownloader.cpp`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Plugins/Runtime/ChunkDownloader/Source/Private/Download.cpp`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/PakFile/Private/IPlatformFilePak.cpp`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Runtime/Experimental/IoStore/OnDemand/IoStoreOnDemand.Build.cs`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Programs/AutomationTool/Scripts/CopyBuildToStagingDirectory.Automation.cs`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Programs/AutomationTool/AutomationUtils/ProjectParams.cs`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Developer/IoStoreUtilities/Private/IoStoreUtilities.cpp`
- `C:/Program Files/Epic Games/UE_5.8/Engine/Source/Developer/IoStoreUtilities/Private/IoStoreWriter.cpp`

### Web Sources (Verified 2026-12-02)
- Unreal Engine EULA: https://www.unrealengine.com/en-US/eula
- Unreal Engine — How to Create a Patch: https://dev.epicgames.com/documentation/en-us/unreal-engine/how-to-create-a-patch-in-unreal-engine
- Unreal Engine — ChunkDownloader API & Gameplay Guide: https://dev.epicgames.com/documentation/en-us/unreal-engine/API/PluginIndex/ChunkDownloader and https://dev.epicgames.com/documentation/en-us/unreal-engine/implementing-chunkdownloader-in-your-gameplay-in-unreal-engine
- Epic Games Store — BuildPatchTool Instructions: https://dev.epicgames.com/docs/epic-games-store/services/buildpatch-tool/instructions
- Microsoft Defender SmartScreen & EV/OV Reputation Policy: https://learn.microsoft.com/en-us/windows/apps/publish/store-policies/smartscreen-reputation-for-app-developers and https://learn.microsoft.com/en-us/windows/security/operating-system-security/virus-and-threat-protection/microsoft-defender-smartscreen/
- Microsoft Azure Artifact Signing (Pricing & Overview): https://azure.microsoft.com/en-us/pricing/details/artifact-signing and https://learn.microsoft.com/en-us/azure/artifact-signing/overview
- CA/Browser Forum Code Signing Hardware Module Requirement (June 1, 2023, Ballot CSC-13): https://cabforum.org/ (and CA summaries via Entrust/SSLDragon/Certum)
- Certum Code Signing Pricing: https://certum.store
- SSL.com Code Signing & eSigner Pricing: https://www.ssl.com/certificates/ev-code-signing
- Sectigo & DigiCert Pricing: https://www.sectigo.com and https://www.digicert.com
- SignPath Foundation & Commercial Platform: https://signpath.org/terms and https://signpath.io
- Minisign (ISC license): https://jedisct1.github.io/minisign/
- OpenBSD Signify (ISC license): https://man.openbsd.org/signify
- The Update Framework (TUF) Specification (Apache-2.0 / MIT): https://theupdateframework.github.io/specification
