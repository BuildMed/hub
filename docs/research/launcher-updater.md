# Launcher and updater research: summary

Research of 2026-12-02 for BuildMed/medsim-unreal#880. Four Gemini 4 Hydrogen `high` lanes wrote the notes in `lanes/`; this page holds the conclusions. Lane claims are leads to check: the MedSim chief of staff spot-checked the ones marked **checked**, and every other number (prices, limits, benchmarks) needs checking at its source before a decision rests on it.

| Lane | File | Topic |
|---|---|---|
| A | `lanes/A-launchers-and-stores.md` | How non-Steam launchers and stores update; how a multi-product hub is modelled |
| B | `lanes/B-unreal-patching-and-trust.md` | Unreal's own patching (BuildPatchServices, ChunkDownloader, patch paks); Windows trust and code signing; signed manifests |
| C | `lanes/C-building-blocks-and-hosting.md` | Open-source updaters, launcher UI shells and delta tools, with licences; hosting prices and terms |
| D | `lanes/D-rust-cross-platform.md` | Rust for launchers; cross-platform UI; per-OS packaging and trust at $0 |

## Is Rust a good choice? (D)

- **Usual?** The big commercial launchers are C++ with an embedded Chromium (Steam, Epic, Riot) or C++ with Qt (Battle.net). Rust is growing in newer cross-platform launchers (the Modrinth App is Tauri, though GPL, so study only) and in updaters (Velopack's core).
- **Where it helps:** the updater core. Resumable HTTPS downloads, parallel hashing (blake3, sha2), Ed25519 checks (ed25519-dalek, minisign-verify), zstd, chunking (fastcdc) and binary diffs (qbsdiff, bidiff, ddelta) all have permissive crates. It builds one native binary per OS with no runtime to install.
- **Recommended stack: Tauri 2** (**checked:** the tauri repo ships `LICENSE-MIT` and `LICENSE-APACHE-2.0`). A Rust backend and a web UI (HTML, CSS, TypeScript) in the OS webview: WebView2, WKWebView or WebKitGTK. It is small (~3–15 MB), and `tauri-plugin-updater` gives signed self-updates on all three OSes. Pure-Rust alternatives (egui, iced) are smaller but less polished as desktop UI.
- **Risks:** on Linux with NVIDIA or Wayland, WebKitGTK can render a blank window unless `WEBKIT_DISABLE_DMABUF_RENDERER=1` is set. AppImages on Ubuntu 24.04 need `libfuse2t64`, so ship a `.deb` or tarball too.
- **Windows-only products on macOS and Linux:** show "Not available on this OS" and disable Install and Launch. Bundling Wine, Proton or Apple's Game Porting Toolkit is out of scope.

## What the big launchers do

- **The update format** comes in three families (A):
  - fixed or rolling-hash chunks: Epic's 1 MiB chunks, Battle.net's 64 KiB BLTE blocks, GOG's ~10 MB chunks;
  - content-defined chunking: Riot's FastCDC plus zstd bundles;
  - block matching plus binary diffs: itch.io's wharf/butler, which is fully open source (MIT).
- **Every launcher keeps a signed or hashed manifest per build.** It verifies chunks by hash and repairs by re-hashing local files and fetching only the damaged ranges. Only GOG offers players a rollback.
- **Hub data model** (A §3):
  - Product → Artifact (per OS or part) → immutable Build ← mutable Channel;
  - entitlements are kept separate from the updater, so a sales model can be added later without touching the patcher;
  - locally, a central registry `{product, channel} → {installPath, buildId}` plus a receipt inside each install folder.
- **Self-update:** the launcher never overwrites its own running executable. It either runs a separate agent process or installs into versioned folders behind a small stub (A §3.6, C).
- **Windows pitfalls** (A §4.2):
  - Running files are locked, including UE5's IoStore `.utoc`/`.ucas`, so a product updates only while it is closed.
  - Installing per user (`%LocalAppData%` or a folder the player picks) avoids admin (UAC) prompts.
  - Downloads are staged on the same drive as the install, so the final swap is an atomic rename.

## What Unreal offers (B)

- **BuildPatchTool ships with UE 5.8** (**checked:** `Engine/Binaries/Win64/BuildPatchTool.exe`). It runs offline, with no Epic account: it chunks a build folder into a manifest and 1 MiB chunks (**checked:** `BuildPatchSettings.h:429`), and it can precompute A→B deltas (`ChunkDeltaOptimise`). The output is static files for any HTTP host. It is an Engine Tool, so it runs on the build machine only.
- **BuildPatchServices** is a Runtime module (**checked:** `Runtime/Online/BuildPatchServices`, depends on Core, CoreUObject, Analytics, HTTP, Json and OpenSSL), so it may ship. It does install, update, repair, verify and uninstall for several apps, but only inside an Unreal program, which makes the launcher a 100+ MB Unreal app (C: an empty packaged build is ~300 MB).
- **ChunkDownloader** doesn't fit: it handles `.pak` files only (**checked:** `ChunkDownloader.cpp:438`), breaks with IoStore, replaces whole paks and can't update executables.
- **Patch paks** (`-generatepatch`) cover cooked content only, not code. A cook that isn't deterministic makes them large.
- **Worth keeping in either design:** build MedSim with `-basedonreleaseversion`. It keeps unchanged data at the same byte offsets in the IoStore containers, so any chunk or diff tool makes much smaller patches.

## Trust (B, C)

- **SmartScreen:** since 2024, EV certificates no longer skip the warning; OV and EV build reputation the same way over time. An unsigned app shows "Windows protected your PC", and the tester clicks More info, then Run anyway.
- **Cheapest real signing:** Azure Artifact Signing Basic at about $9.99 a month. For individuals it is US and Canada only; organisations wait 1–20 business days for vetting. The next option is an OV certificate at roughly $99–250 a year. SignPath's free tier excludes closed-source products. All of these are outside today's $0 budget.
- **Signing the update data** is separate from code signing and is needed anyway. The manifest gets an Ed25519 signature (minisign or signify format, ISC licence), and the launcher embeds the public key. The manifest carries a sequence number that only goes up, which blocks downgrade attacks, and an expiry. TUF is the full standard if mirrors are ever added.
- **macOS:** notarisation needs the Apple Developer Program ($99 a year). Without it, on macOS 15 and later, testers open the app through System Settings → Privacy & Security → Open Anyway (right-click → Open no longer works), or run `xattr -cr` on the app.
- **Linux:** no signing fee. An AppImage needs `chmod +x`.

## Building blocks that pass the licence rule (C)

| Need | Fits | Ruled out |
|---|---|---|
| Launcher UI shell | Tauri 2 (MIT/Apache-2.0, ~3–15 MB, uses the OS webview); Rust egui or iced (MIT/Apache); C# Avalonia (MIT, cross-platform); Electron (MIT, heavy) | Qt (LGPL/GPL/paid), Slint (its free licence isn't on our list), Unreal as the launcher (size) |
| Launcher self-update | tauri-plugin-updater; Velopack (MIT); WinSparkle/NetSparkle (Windows only) | Squirrel.Windows (unmaintained) |
| Game patching | HDiffPatch (MIT, streams multi-GB folders with bounded memory); wharf/butler (MIT, built for games); desync (BSD-3) or FastCDC + zstd for chunked downloads from any version; zstd `--patch-from` (BSD option, 2 GiB window); xdelta3 (Apache-2.0) | bsdiff on large files (~17× file size in RAM), librsync and casync (LGPL) |
| Installer for the launcher | NSIS (zlib), Tauri's bundlers; Inno Setup (its own permissive licence, not on our list; needs a ruling) | WiX (MS-RL plus a fee) |
| Projects to study | itch app and Playnite (MIT) | Heroic, Lutris, Legendary (GPL-3.0: study only, never copy code) |

## Hosting (C), against the owner's "testers only, $0"

| Option | Cost | Private? | Catch |
|---|---|---|---|
| Public GitHub Releases repo | $0 | **No** | Ruled out by "testers only". GitHub's acceptable-use policy also forbids using it as a general CDN at scale. 2 GiB per file. |
| **Private** GitHub repo releases, testers added to the repo | $0 | Yes | Each tester needs a GitHub account and repo access. The launcher signs in with GitHub (OAuth device flow, which needs an OAuth app registered on the BuildMed org) or takes a per-tester token. Fine for a handful of testers, not for customers. 2 GiB per file. |
| Cloudflare R2 | $0 within 10 GB of storage and 10M reads a month, egress always free | Yes: private bucket, with links signed by a small Worker or handed out per tester | Needs a **Cloudflare account** (owner). 10 GB holds only a few full builds, so keep the latest builds or use chunks. |
| Bunny CDN | ~$1–13 a month | With token links | Paid; the account is the owner's call. |
| AWS CloudFront | first 1 TB a month free | Signed URLs | AWS account and card; complex. |

## Takeaways (the MedSim chief of staff's read; the hub's chief of staff decides)

1. **Keep the core small and portable:** a launcher that reads a signed, multi-product, channel-aware manifest; downloads and verifies chunks or patches; stages them on the same drive; swaps atomically; and launches the product. The hub data model of A §3 can be designed now with one channel and an empty entitlement slot.
2. **Patching:** wharf-style blocks plus HDiffPatch, or FastCDC/desync chunks, both permissive and both able to run in a Rust or C# core. Epic's BuildPatchTool is the alternative if the launcher is an Unreal program, which conflicts with a small cross-platform launcher.
3. **Hosting for testers at $0:** a private GitHub repo with GitHub sign-in in the launcher needs no new service; R2 needs a Cloudflare account but scales to customers. Both are the owner's call.
4. **Trust:** unsigned for testers now. Plan Azure Artifact Signing (Windows) and an Apple Developer membership (macOS) for when customers arrive.
