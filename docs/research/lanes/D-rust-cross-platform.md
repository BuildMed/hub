# Rust for a Cross-Platform Game Launcher & Updater (Research Report D)

**Date:** 2026-12-02
**Context:** Closed-source cross-platform game launcher/hub (Windows, macOS, Linux) that installs, updates (optional auto-update), and launches studio products, starting with a ~1.3 GB Windows-only Unreal Engine 5 game. Strict licence rule: shipped code/assets must be first-party or `MIT`, `BSD`, `Apache-2.0`, `ISC`, or `zlib` (no `GPL`, `LGPL`, `AGPL`, share-alike, non-commercial, or paid licences). Budget: $0/month; testers can click through unsigned OS warnings.

---

## Summary Table

| Dimension | Short Answer | Key Evidence & Studio Fit |
| :--- | :--- | :--- |
| **1. Is Rust usual / helpful?** | **Emerging in indie/open-source; very helpful for the updater core, mixed for native UI.** | Major commercial launchers still use **C++ + CEF** (Steam, Epic, Riot) or **C++ + Qt + CEF** (Battle.net), while indie/community launchers use **Electron** (`itch`, Heroic), **C#** (Playnite), or **Rust/Tauri** (Modrinth App, Freedom Launcher, Kanso) and **Rust/GPUI** (Irori). Rust excels at the **downloader, verifier, patcher, and low-RAM background hub**. |
| **2. Best UI option under constraints** | **Tauri 2** (Rust backend + webview UI) | Dual-licensed `MIT OR Apache-2.0` ([tauri-apps/tauri](https://github.com/tauri-apps/tauri)); ~3–15 MB binaries on Win/Mac; full HTML/CSS theming and native webview accessibility; mature v2 desktop release. **Slint**'s $0 Royalty-free licence is a *custom licence requiring visible attribution* (`AboutSlint` or download-page badge), not `MIT`/`BSD`/`Apache-2.0`; **Qt** requires `LGPLv3` or ~$3.5k–$5k+/dev/yr commercial; **gpui** is pre-1.0 with lagging accessibility. |
| **3. Updater core crates** | **All core primitives exist under `MIT`/`Apache-2.0`/`BSD-3-Clause`.** | `reqwest` + `tokio`, `blake3` (`Apache-2.0` option), `sha2`, `ed25519-dalek` / `minisign-verify`, `zstd` (`BSD-3-Clause` option of `libzstd`), `fastcdc`, `qbsdiff` / `bidiff` / `ddelta`, `tar` / `zip` / `flate2`, `std::process::Command`. |
| **4. Self-update on 3 OSes** | **Solved by `tauri-plugin-updater` or `velopack` (`MIT`).** | Windows locks running `.exe` files (requires installer/helper swap or rename-and-stage via `self-replace`); macOS swaps `.app` bundle + relaunches (watch code-signature cache); Linux unlinks/renames atomically (`AppImage` swap or package). |
| **5. $0 packaging & trust** | **Works for testers on all 3 OSes, with OS click-through friction.** | **Windows:** SmartScreen blue prompt ("More info" -> "Run anyway") on unsigned `.exe`/`.msi`/NSIS. **macOS:** Paid **$99/yr** Apple Developer Program is required for Developer ID signing & notarization; on macOS 15 Sequoia+, right-click -> Open is gone, so testers must use *System Settings -> Privacy & Security -> Open Anyway* or `xattr -cr`. **Linux:** Zero signing fee; AppImage needs `chmod +x` (and `libfuse2t64` on Ubuntu 24.04). |
| **6. Windows-only UE5 game on macOS/Linux** | **Show "Not available on this OS".** | Bundling or supporting Wine/Proton/`umu-launcher` or Apple Game Porting Toolkit (`D3DMetal`) for a DX12 UE5 game creates severe shader-stutter, Nanite/Lumen, media-codec, and GPU driver support burdens for a small studio. |

---

## 1. Is Rust a Normal Choice for Game Launchers and Updaters?

### Real-World Rust Launchers & Updaters
Rust is not the historical industry default, but it has become a **proven modern choice** for cross-platform launchers, mod hubs, and application updaters:

* **Modrinth App (`Theseus`)** — Cross-platform game/mod launcher built with **Tauri (Rust backend) + Vue.js + SQLite**. Source licence: **GPL-3.0-only** (with branding/binary terms restrictions) ([modrinth/code](https://github.com/modrinth/code)).
* **Irori** — Cross-platform universal game launcher built in **Rust using GPUI**. Licence: **MIT** ([irori-app/irori](https://github.com/irori-app/irori)).
* **Freedom Launcher** — Lightweight desktop game launcher built with **Tauri (Rust backend) + React**. Licence: **MIT** ([arelove/Freedom-Launcher](https://github.com/arelove/Freedom-Launcher)).
* **RecompLauncher** — Cross-platform manager/launcher for static game recompilations built with **Tauri**. Licence: **GPL-3.0** ([elripalda/RecompLauncher](https://github.com/elripalda/RecompLauncher)).
* **Kanso** — Modular Windows game launcher built with **Tauri v2 + React + pure-Rust core**. Licence: **GPL** ([SpheralComa441/Kanso](https://github.com/SpheralComa441/Kanso)).
* **Heronite** — Linux/Windows game launcher built with **Rust + GPUI**. Licence: **GPL-3.0** ([RafaelGoulartB/Heronite](https://github.com/RafaelGoulartB/Heronite)).
* **Velopack** — Cross-platform desktop installer and delta auto-update engine written in **Rust**, with SDKs for Rust, C#, C++, JS, and Python. Licence: **MIT** ([velopack/velopack](https://github.com/velopack/velopack), [docs.velopack.io](https://docs.velopack.io)).

*(Note: Community launcher `knightmar/rust_launcher_lib` and Tauri launcher `launcherdev11/rust-launcher` also exist on GitHub; their exact root licences were not verified in search results — `UNVERIFIED`.)*

### How Major & Established Launchers Compare

| Launcher | Primary Stack | Why They Chose It / Notes | Licence | Source |
| :--- | :--- | :--- | :--- | :--- |
| **Steam (Valve)** | **C++** + **CEF** (`steamwebhelper`) | Legacy native C++ core; migrated UI from VGUI2 to Chromium Embedded Framework for store/overlay/chat. | Proprietary | [ValveSoftware GitHub issues](https://github.com/ValveSoftware) / Steam client docs (verified via search) |
| **Epic Games Launcher** | **C++** + **CEF** (`UnrealCEFSubProcess`) | Built on Unreal/native C++ backend with CEF web views; re-architected for faster cold start across Win/Mac/Linux. | Proprietary | [dev.epicgames.com](https://dev.epicgames.com) / Epic engineering announcements |
| **Battle.net (Blizzard)** | **C++** + **Qt/QML** + **CEF** | Native C++ Agent patcher + Qt structural shell + custom Chromium browser views. | Proprietary | Blizzard engineering & Battle.net client architecture (verified via search) |
| **Riot Client** | **C++** microservices + **CEF** | Decoupled local C++ backend services + HTML/JS front-end plugins rendered in CEF. | Proprietary | [technology.riotgames.com](https://technology.riotgames.com/news/architecture-league-client-update) |
| **RSI Launcher** (Star Citizen) | **C++** patcher + **Electron / React / TS** | Web-tech launcher UI paired with native C++ download/verification/patching backend. | Proprietary | Star Citizen RSI Launcher stack references (verified via search) |
| **itch.io App (`itch`)** | **Electron / React / TS** + **Go** (`butler`) | Electron UI driving `butler`, a standalone Go CLI binary for signature/delta patching. | **MIT** | [itchio/itch](https://github.com/itchio/itch), [itchio/butler](https://github.com/itchio/butler) |
| **Heroic Games Launcher** | **Electron / React / MUI** + Python/CLI runners | Wraps `legendary`, `gogdl`, `nile` CLIs across Linux/Windows/macOS. | **GPL-3.0** | [HeroicGamesLauncher/HeroicGamesLauncher](https://github.com/HeroicGamesLauncher/HeroicGamesLauncher) |
| **Prism Launcher** | **C++** + **Qt** | Forked from MultiMC; lightweight native desktop UI without Chromium overhead. | **GPL-3.0** | [PrismLauncher/PrismLauncher](https://github.com/PrismLauncher/PrismLauncher) |
| **Playnite** | **C# (.NET)** + **WPF** | Windows-only rich library manager; fast UI development on Windows, no Mac/Linux. | **MIT** | [JosefNemec/Playnite](https://github.com/JosefNemec/Playnite) |

**Takeaway on "Would Rust help?":**
Major studios use C++ + CEF mainly because they started 10–20 years ago and already maintain huge C++ codebases. For a **new small-studio launcher**, Rust helps directly in the **updater/installer core** (memory safety on untrusted network/archive parsing, fast parallel hashing/zstd decompression, native executables with zero runtime installer, small binary size, and clean `MIT`/`Apache-2.0`/`BSD-3-Clause` crates). Rust helps *less* if you force a bespoke pure-Rust native GUI toolkit when standard web CSS (via Tauri 2) or .NET XAML (via Avalonia) ships product-hub UI faster.

---

## 2. Cross-Platform UI Options (Rust vs. Non-Rust)

### Rust UI Frameworks

| Framework | Licence (Allowed?) | Typical Release Binary Size | Look / Theming Flexibility | Accessibility (a11y) | Maturity | Linux Dependencies |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Tauri 2** ([tauri-apps/tauri](https://github.com/tauri-apps/tauri)) | **MIT OR Apache-2.0** (**Allowed**) | **~3–15 MB** on Win/Mac (`WebView2` / `WKWebView`); `.deb`/`.rpm` small, **AppImage ~70–100 MB+** (bundles WebKitGTK). | **Highest:** full HTML/CSS/JS ecosystem (React, Svelte, Tailwind, animations). | **Excellent:** inherits native OS WebView DOM/ARIA accessibility trees. | **High (v2 stable):** production-ready desktop + mobile, audited security model. | `libwebkit2gtk-4.1`, GTK3/GLib/Mesa. Known **NVIDIA + Wayland DMA-BUF** blank-window bug (mitigated by setting `WEBKIT_DISABLE_DMABUF_RENDERER=1` before init). |
| **egui / eframe** ([emilk/egui](https://github.com/emilk/egui)) | **MIT OR Apache-2.0** (**Allowed**) | **~2–10 MB** stripped. | **Low–Medium:** immediate-mode; great for dev/debug tools, tedious for polished store/product-card layouts, rich typography, or CSS-like transitions. | **Good:** built-in [AccessKit](https://github.com/AccessKit/accesskit) integration for screen readers. | **High:** battle-tested in Rust game tools and utilities. | X11/Wayland (`winit`), OpenGL (`glow`) or Vulkan (`wgpu`), `libxkbcommon`. |
| **iced** ([iced-rs/iced](https://github.com/iced-rs/iced), [iced.rs](https://iced.rs)) | **MIT** (**Allowed**) | **~3–15 MB** stripped (depends on `wgpu` vs `tiny-skia`). | **Medium:** Elm-architecture widgets with style structs; clean custom themes, weaker complex animations/rich HTML-like text. | **Partial / WIP:** long-standing AccessKit work (GitHub #552) is incomplete in upstream main. | **Moderate–High:** powers System76 COSMIC, but pre-1.0 with periodic breaking API changes. | `winit` (X11/Wayland), `fontconfig`, `freetype`, `libxkbcommon`, Vulkan/OpenGL (`wgpu`). |
| **Slint** ([slint-ui/slint](https://github.com/slint-ui/slint), [slint.dev/licensing](https://slint.dev/licensing)) | **GPLv3** OR **Paid Commercial** OR **Royalty-free** (**Caution — custom licence**) | **~few MB** stripped native binary; <300 KiB engine RAM. | **Medium–High:** declarative `.slint` markup compiles to native code; crisp styling, smaller component ecosystem than web. | **Good:** native [AccessKit](https://github.com/AccessKit/accesskit) support. | **High:** polished 1.x API for desktop & embedded. | `libxcb`, `libxkbcommon`, `fontconfig`, `freetype`, OpenGL/Vulkan (optional GStreamer/FFmpeg for media). |
| **Dioxus** ([DioxusLabs/dioxus](https://github.com/DioxusLabs/dioxus), [dioxuslabs.com](https://dioxuslabs.com)) | **MIT OR Apache-2.0** (**Allowed**) | **~2–15 MB** (`wry` WebView); **~10–20 MB** (`Blitz` native renderer). | **High (`wry`):** HTML/CSS via React-like Rust RSX. **Medium (`Blitz`):** pure-Rust HTML/CSS without JS (still maturing). | **Good (`wry`):** OS WebView a11y. **WIP (`Blitz`):** uses AccessKit. | **High (Wry) / Experimental (Blitz):** `dioxus-desktop` via `wry` is solid; `Blitz` native renderer is newer. | Via `wry`: same `libwebkit2gtk-4.1` & NVIDIA caveats as Tauri. Via `Blitz`: `wgpu`/Wayland/X11. |
| **gpui** ([zed-industries/zed](https://github.com/zed-industries/zed)) | `gpui` crate is **Apache-2.0** (**Allowed**, but Zed app is **GPL-3.0-or-later**; verify `Cargo.lock` with `cargo-about`). | **~15–30+ MB** standalone (full Zed is ~70–90 MB). | **Medium–High:** Tailwind-like Rust builder API, fast 120fps GPU rendering; few built-in widgets unless adding community `gpui-component` / `gpui-kit`. | **Poor / Deferred:** native UIA/NSAccessibility/AT-SPI largely unimplemented. | **Pre-1.0 / Niche:** tightly coupled to Zed; not regularly published to `crates.io` by upstream (community mirrors like `gpui-pre`). | Vulkan loader, `libx11`/`libxcb`/`libwayland`, `fontconfig`, `freetype`, OpenSSL. |

**Critical Licence Note on Slint:** Slint's **Royalty-free Licence** ([slint.dev/licensing](https://slint.dev/licensing)) costs **$0** for proprietary **desktop, mobile, and web** apps (embedded/microcontrollers require a paid commercial licence), **but it mandates visible Slint attribution** (either the `AboutSlint` widget in an About/splash screen or a Slint badge on the public download webpage). Because it is a custom proprietary licence with a mandatory attribution/badge clause—not `MIT`, `BSD`, `Apache-2.0`, `ISC`, or `zlib`—it **violates a strict licence whitelist** unless the owner explicitly grants an exception.

### Non-Rust Alternatives

| Framework | Licence (Allowed?) | Binary Size | Look / Theming & Accessibility | Maturity & Linux Dependencies |
| :--- | :--- | :--- | :--- | :--- |
| **Electron** ([electron/electron](https://github.com/electron/electron)) | **MIT** shell; bundles Chromium (`BSD` + media/third-party notices; check codec flags) (**Allowed if proprietary codecs excluded**) | **~60–90+ MB** compressed (**150+ MB** unpacked). | Full Chromium CSS/DOM + AT-SPI/UIA/NSAccessibility; highest RAM usage (~150–300 MB idle). | Very mature. Linux AppImage suffers from **unprivileged user-namespace sandbox errors** (`SUID sandbox helper`) on Debian/hardened kernels. |
| **.NET Avalonia** ([AvaloniaUI/Avalonia](https://github.com/AvaloniaUI/Avalonia), [avaloniaui.net](https://avaloniaui.net)) | **MIT** core (**Allowed**; optional paid *Avalonia Accelerate* tooling €299–€899/yr/seat is unnecessary). | **~35–50 MB** with NativeAOT + trimming; **60–100+ MB** self-contained JIT. | XAML styling (Skia-rendered); strong native a11y (`Avalonia.FreeDesktop.AtSpi`, UIA, NSAccessibility). | Mature. Linux needs `libx11-6`, `libice6`, `libsm6`, `libfontconfig1`, Mesa/OpenGL (and `libicu` unless invariant globalization). |
| **Flutter Desktop** ([flutter/flutter](https://github.com/flutter/flutter), [flutter.dev](https://flutter.dev)) | **BSD-3-Clause** (**Allowed**) | **~15–35 MB** (Win/Mac/Linux). | Impeller/Skia custom canvas; consistent cross-OS look; built-in Semantics -> UIA/NSAccessibility/AT-SPI. | Mature. Linux runner requires **GTK 3** (`libgtk-3`), GLib/GIO, Vulkan/OpenGL. |
| **Qt** ([qt.io/licensing](https://www.qt.io/licensing)) | **LGPLv3 / GPLv3 / Commercial** (**Disallowed**) | Dynamic Qt libs (~30–60+ MB) (`UNVERIFIED` exact minimal bundle). | Native/QML; strong a11y; battle-tested (Battle.net, Prism). | **Fails studio constraints:** `LGPLv3`/`GPLv3` are banned by policy, and commercial Qt costs ~$3,500–$5,000+/dev/yr (with a capped Small Business tier). |

---

## 3. Rust Crates for the Updater Core

All crates below match the studio's permissive licence whitelist (electing the permissive side on dual-licensed crates):

| Capability | Crate | Licence (Repo / crates.io) | Notes for a ~1.3 GB UE5 Game Updater | Source |
| :--- | :--- | :--- | :--- | :--- |
| **Async runtime** | `tokio` | `MIT` | Async file I/O, HTTP streaming, concurrent chunk downloads, timeouts/retries. | [crates.io/crates/tokio](https://crates.io/crates/tokio), [tokio-rs/tokio](https://github.com/tokio-rs/tokio) |
| **HTTP + Resume** | `reqwest` | `MIT OR Apache-2.0` | Streaming `bytes_stream()` + HTTP `Range: bytes=<offset>-` header for resumable downloads with `rustls` TLS. | [crates.io/crates/reqwest](https://crates.io/crates/reqwest), [seanmonstar/reqwest](https://github.com/seanmonstar/reqwest) |
| **Fast hashing** | `blake3` | `CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception` | Elect `Apache-2.0`. SIMD/multi-threaded Merkle hashing; orders of magnitude faster than SHA-256 on 1.3 GB builds. | [crates.io/crates/blake3](https://crates.io/crates/blake3), [BLAKE3-team/BLAKE3](https://github.com/BLAKE3-team/BLAKE3) |
| **Standard SHA-2** | `sha2` | `MIT OR Apache-2.0` | Pure Rust SHA-256/SHA-512 when interoperability with external CDN/OCI/S3 checksums is needed. | [crates.io/crates/sha2](https://crates.io/crates/sha2), [RustCrypto/hashes](https://github.com/RustCrypto/hashes) |
| **Manifest signing** | `ed25519-dalek` | `BSD-3-Clause` | Pure-Rust Ed25519 verification for signed release manifests (`latest.json` / build manifests). | [crates.io/crates/ed25519-dalek](https://crates.io/crates/ed25519-dalek), [dalek-cryptography/curve25519-dalek](https://github.com/dalek-cryptography/curve25519-dalek) |
| **Minisign verify** | `minisign-verify` | `MIT` | Zero-dependency verifier for Minisign signatures (lightweight alternative to raw `ed25519-dalek` wire format). | [crates.io/crates/minisign-verify](https://crates.io/crates/minisign-verify), [jedisct1/rust-minisign-verify](https://github.com/jedisct1/rust-minisign-verify) |
| **Compression** | `zstd` (`zstd-rs`) | `BSD-3-Clause` (wrapper); upstream `libzstd` is `BSD-3-Clause OR GPL-2.0` | Elect `BSD-3-Clause`. Fast decompression for game chunks, archives, or patches. (Pure-Rust alternatives like `ruzstd` exist if avoiding C toolchains.) | [crates.io/crates/zstd](https://crates.io/crates/zstd), [gyscos/zstd-rs](https://github.com/gyscos/zstd-rs) |
| **Content-defined chunking** | `fastcdc` | `MIT` | Splits large UE5 `.pak` / `.ucas` files into deterministic variable-sized chunks for CDN-friendly delta sync without per-version patch matrices. | [crates.io/crates/fastcdc](https://crates.io/crates/fastcdc), [nlfiedler/fastcdc-rs](https://github.com/nlfiedler/fastcdc-rs) |
| **Delta patching** | `qbsdiff` | `MIT` | Fast, memory-saving `bsdiff` 4.x compatible binary diff/patch. | [crates.io/crates/qbsdiff](https://crates.io/crates/qbsdiff), [hucsmn/qbsdiff](https://github.com/hucsmn/qbsdiff) |
| **Delta patching** | `bidiff` | `MIT OR Apache-2.0` | Parallelized Rust `bsdiff`-style diff/patch optimized for larger inputs and lower memory. | [crates.io/crates/bidiff](https://crates.io/crates/bidiff), [divvun/bidiff](https://github.com/divvun/bidiff) |
| **Delta patching** | `ddelta` | `MIT` | Streaming Rust port of `ddelta` (`bsdiff` variant) for low-memory sequential patching. | [crates.io/crates/ddelta](https://crates.io/crates/ddelta), [lights0123/ddelta-rs](https://github.com/lights0123/ddelta-rs) |
| **Zstd `--patch-from`** | `zstd` (`Decoder::with_ref_prefix` + `ZSTD_c_windowLog`) | `BSD-3-Clause` | Zstd's `--patch-from` works by passing the old file as raw-content prefix/dictionary and setting `windowLog` >= reference size. **Caution:** for a 1+ GB `.pak`/`.ucas` file, large windows require huge RAM; `fastcdc` chunking + `zstd` per chunk is safer. | [gyscos/zstd-rs](https://github.com/gyscos/zstd-rs), [crates.io/crates/zstd](https://crates.io/crates/zstd) |
| **Archives** | `tar`, `zip`, `flate2` | `tar`: `MIT OR Apache-2.0`; `zip` (`zip2`): `MIT`; `flate2`: `MIT OR Apache-2.0` | Streaming tar/zip/gzip extraction; `zip2` also supports Zstd-compressed zip entries. | [rust-lang/tar-rs](https://github.com/rust-lang/tar-rs), [zip-rs/zip2](https://github.com/zip-rs/zip2), [rust-lang/flate2-rs](https://github.com/rust-lang/flate2-rs) |
| **Process launching** | `std::process::Command` | `MIT OR Apache-2.0` (Rust stdlib) | Spawns the game `.exe` with working directory, CLI flags, env vars, and exit-code monitoring. | Rust standard library |

---

## 4. Launcher Self-Update on Windows, macOS, and Linux

### OS Constraints on Replacing a Running Executable
* **Windows:** Locks mapped `.exe`/`.dll` files while running; an active process **cannot overwrite or delete** its own `.exe` in place, though it *can* rename/move the running binary or hand off to an external installer/helper process ([mitsuhiko/self-replace](https://github.com/mitsuhiko/self-replace), [docs.velopack.io](https://docs.velopack.io)).
* **macOS:** Unix allows unlinking/renaming atomically, **but** overwriting a binary in-place on the same inode can trigger macOS **code-signature cache invalidation (`SIGKILL`)**; replacing the whole `.app` bundle cleanly and relaunching is required ([mitsuhiko/self-replace](https://github.com/mitsuhiko/self-replace)).
* **Linux:** Allows unlinking or atomically `rename()`-ing over a running executable path (`ETXTBSY` forbids *writing directly into* the open file, not atomically replacing the directory entry via rename; the old inode stays alive until exit) ([mitsuhiko/self-replace](https://github.com/mitsuhiko/self-replace)).

### Self-Update Options in Rust

1. **Tauri Updater Plugin (`tauri-plugin-updater`)** — **MIT OR Apache-2.0** ([tauri-apps/plugins-workspace](https://github.com/tauri-apps/plugins-workspace), [v2.tauri.app/plugin/updater/](https://v2.tauri.app/plugin/updater/)).
   * **How it works:** Reads a signed static `latest.json` manifest (Ed25519 `.sig` generated at build time), downloads the platform update, verifies the signature, installs, and restarts via `tauri-plugin-process`.
   * **Per-OS mechanics:**
     * *Windows:* Runs the downloaded **NSIS** or **MSI** installer (`installMode` configurable) and exits so the installer swaps files and relaunches.
     * *macOS:* Downloads `.app.tar.gz`, replaces the `.app` bundle, and relaunches.
     * *Linux:* Supports **AppImage** (swaps the `.AppImage` file), **Deb**, and **RPM** (Note: `.deb`/`.rpm` system package updates may require privilege elevation if installed system-wide).
   * **Limitation:** Downloads the **full** launcher bundle per update (no built-in delta updates out of the box), which is fine while the launcher itself is ~10–15 MB on Win/Mac.

2. **`self_update` (`MIT`) + `self-replace` (`Apache-2.0`)** ([jaemk/self_update](https://github.com/jaemk/self_update), [mitsuhiko/self-replace](https://github.com/mitsuhiko/self-replace)).
   * **How it works:** Designed for **single-binary Rust executables** (e.g., `egui`/`iced` apps or CLI helpers). `self_update` fetches releases from GitHub/S3/static JSON; `self-replace` handles the Windows rename/helper-process dance and atomic Unix `rename()`.
   * **Caveat:** Does **not** manage Windows Start Menu shortcuts, Add/Remove Programs entries, or macOS `.app` bundle structures by itself.

3. **Velopack (`velopack` crate + `vpk` CLI)** — **MIT** ([crates.io/crates/velopack](https://crates.io/crates/velopack), [docs.velopack.io](https://docs.velopack.io)).
   * **How it works:** Written in Rust with an official `velopack` Rust SDK (`VelopackApp::build().run()` startup hook + `UpdateManager`). `vpk pack` produces `Setup.exe` (Windows, installs to `%LocalAppData%` with **no UAC prompt**), `.pkg`/`.app` (macOS), and `.AppImage` (Linux), plus automatic **Zstd-compressed binary delta packages** and static `releases.json` feeds.
   * **Trade-off:** Replaces Tauri's native bundler/updater pipeline with `vpk` (adds `.NET tool` CI dependency for `vpk`, though zero `.NET` runtime ships to end users).

---

## 5. Packaging and Trust per OS at $0

| OS | Packaging Formats | What Happens Unsigned / Un-notarized ($0) | What Testers Must Click or Run | Future Paid Path (Reference, seen `2026-12-02`) |
| :--- | :--- | :--- | :--- | :--- |
| **Windows** | **NSIS** (`.exe` setup), **MSI** (`.msi`), or **Portable `.exe`** | **Microsoft Defender SmartScreen** shows the blue *"Windows protected your PC — Unknown publisher"* block on first downloads because the binary has no trusted signature or download reputation. | Click **"More info"** -> **"Run anyway"** (or Right-click file -> **Properties** -> check **Unblock** -> **Apply**). | **Azure Artifact Signing** (formerly Trusted Signing) Basic: **$9.99/month** (5,000 signatures/mo), or OV/EV certs (~$200–$500+/yr). Note: OV & Azure signing still require download reputation over time to clear SmartScreen. |
| **macOS** | **`.dmg`** or **`.app.tar.gz`** / **`.zip`** (ad-hoc signed on Apple Silicon via `codesign -s -`) | **Gatekeeper** checks any web-downloaded file carrying `com.apple.quarantine`. Because notarization requires a paid Developer ID certificate, Gatekeeper blocks launch (*"Apple cannot check it for malicious software"* or *"cannot be opened because the developer cannot be verified"*). On **macOS 15 Sequoia and later**, the old **Control/Right-click -> Open shortcut was removed**. | **GUI:** Double-click app -> dismiss dialog (**OK**) -> **Apple menu () -> System Settings -> Privacy & Security** -> scroll to Security -> click **"Open Anyway"** -> authenticate (Touch ID/password) -> **Open**.<br>**Terminal:** `xattr -cr /path/to/Launcher.app` (strips `com.apple.quarantine`). | **Apple Developer Program:** **$99 USD/year** ([developer.apple.com/programs/](https://developer.apple.com/programs/)), strictly required for Developer ID certificates and Apple notarization. |
| **Linux** | **AppImage**, **`.deb`/`.rpm`**, **Flatpak**, or **`.tar.gz` / `.tar.zst`** | No central Gatekeeper/SmartScreen popups or signing fees. **AppImage caveat:** Ubuntu 24.04 ships FUSE 3 without FUSE 2, so AppImages fail unless `libfuse2t64` is installed. **Flatpak caveat:** Sandbox blocks launching arbitrary host binaries or writing outside home without Flatseal/overrides. | **Tarball / AppImage:** `chmod +x Launcher.AppImage` (or GUI *Properties -> Allow executing as program*) -> double-click/run. On Ubuntu 24.04, `sudo apt install libfuse2t64` once (or `--appimage-extract-and-run`).<br>**`.deb`:** `sudo apt install ./launcher.deb`. | **$0** (GPG repo signing is free if hosting an APT/RPM repo later). |

---

## 6. Running a Windows-Only UE5 Game from a macOS/Linux Launcher

**Recommended launcher behaviour on macOS and Linux: Show "Not available on this OS" (disable Install/Play with a clear platform badge, while still letting testers browse notes, settings, and account state).**

* **Why not bundle or auto-launch via Proton / Wine / GPTK?**
  * **macOS:** DirectX 12 Windows UE5 games do not run on standard Linux Proton/DXVK (macOS lacks native Vulkan and MoltenVK lacks full DX12 parity). Running UE5 DX12 on Apple Silicon relies on **Apple Game Porting Toolkit (`D3DMetal`) / CrossOver**, which suffers from 5–15 minute initial HLSL-to-MSL shader-compilation freezes/stutters, Nanite/Lumen/Ray-Tracing crashes on older M1/M2 chips or mismatched macOS versions, `Windows Media Foundation` intro-video crashes, and `CAMetalLayer` window-focus hangs.
  * **Linux:** Orchestrating **Proton / Wine / `umu-launcher`** (as Heroic or Lutris do) requires managing Wine prefixes, `vcrun2022`/`d3dcompiler_47` winetricks, Vulkan driver versions, and shader caches—turning a $0 small-studio launcher into a compatibility-layer support team.
* **Practical path:** Keep Wine/Proton/`umu-launcher` and CrossOver/GPTK strictly out of official launcher scope until the studio intentionally ships and QAs a native macOS/Linux build or a verified SteamOS/Proton target. (Advanced Linux testers who manually run the Windows game outside the launcher via `umu-launcher`/Proton can still exist, without the launcher promising support.)

---

## Recommendation for a Small Studio

**Choose one stack: Tauri 2 (`MIT OR Apache-2.0`) — Rust backend/updater core + lightweight web frontend (HTML/CSS/TypeScript) — with custom Rust game-patching logic and `tauri-plugin-updater` for launcher self-updates.**

### Reasons
1. **100% Licence-Clean for Closed-Source Shipping:** Tauri 2 (`MIT OR Apache-2.0`), `reqwest`, `tokio`, `ed25519-dalek`, `minisign-verify`, `fastcdc`, `tar`, `zip`, `blake3` (`Apache-2.0` option), and `zstd` (`BSD-3-Clause` option) all stay strictly inside `MIT`/`BSD`/`Apache-2.0` with **$0 fees** and no Slint attribution-badge clause or Qt LGPL/commercial issues.
2. **Right-Sized Use of Rust:** Rust handles the hard, OS-sensitive parts—resumable HTTPS streaming (`reqwest` Range requests), fast `blake3` verification of the 1.3 GB UE5 build, `ed25519` manifest verification, `fastcdc` + `zstd` chunked/file patching, and launching the UE5 `.exe`—while HTML/CSS handles the product library, login screen, settings, and progress bars rapidly with built-in OS WebView accessibility.
3. **$0 Packaging & Self-Update Fit:** Produces small (~3–15 MB) installers on Windows (NSIS/MSI) and macOS (`.app`), and includes `tauri-plugin-updater` for signed launcher self-updates out of the box. For the 1.3 GB UE5 game itself, a custom Rust chunk/file manifest (`fastcdc` + `zstd` + `blake3`) hosted on static object storage/CDN avoids re-downloading the full 1.3 GB on small patches.

### Risks & Mitigations
* **Linux WebKitGTK + NVIDIA DMA-BUF blank/crash bug:** Set `WEBKIT_DISABLE_DMABUF_RENDERER=1` at the very start of `main()` on Linux (`#[cfg(target_os = "linux")]`) before initializing Tauri, and build Linux binaries on an older baseline (e.g., Ubuntu 22.04) to avoid `GLIBC` mismatches.
* **Linux AppImage bloat & `libfuse2` friction:** Tauri AppImages bundle WebKitGTK (~70–100 MB+) and require `libfuse2t64` on Ubuntu 24.04. Mitigate by shipping both an **AppImage** and a **`.deb`** (or `.tar.gz`), which is tiny and skips FUSE.
* **Cross-WebView UI quirks:** WebView2 (Windows Chromium), WKWebView (macOS Safari), and WebKitGTK (Linux) have minor CSS/font differences; stick to standard modern CSS and test on all three OSes before release.
* **Full-bundle launcher self-updates:** `tauri-plugin-updater` downloads the whole launcher package on launcher updates (not deltas). This is negligible while the launcher is ~10–15 MB; if the launcher ever grows large, swap the self-updater to **Velopack** (`MIT`).

---

## Source List

* **Rust & Major Launchers:**
  * Modrinth App (`modrinth/code`): https://github.com/modrinth/code
  * Irori (`irori-app/irori`): https://github.com/irori-app/irori
  * Freedom Launcher (`arelove/Freedom-Launcher`): https://github.com/arelove/Freedom-Launcher
  * RecompLauncher (`elripalda/RecompLauncher`): https://github.com/elripalda/RecompLauncher
  * Kanso (`SpheralComa441/Kanso`): https://github.com/SpheralComa441/Kanso
  * Heronite (`RafaelGoulartB/Heronite`): https://github.com/RafaelGoulartB/Heronite
  * itch.io App (`itchio/itch`) & `butler` (`itchio/butler`): https://github.com/itchio/itch, https://github.com/itchio/butler
  * Heroic Games Launcher: https://github.com/HeroicGamesLauncher/HeroicGamesLauncher
  * Prism Launcher: https://github.com/PrismLauncher/PrismLauncher
  * Playnite: https://github.com/JosefNemec/Playnite
  * Riot Games Client architecture: https://technology.riotgames.com/news/architecture-league-client-update
  * ValveSoftware (Steam CEF `steamwebhelper`): https://github.com/ValveSoftware
  * Epic Games (`dev.epicgames.com` / CEF): https://dev.epicgames.com
* **UI Frameworks:**
  * Tauri 2 & plugins: https://github.com/tauri-apps/tauri, https://github.com/tauri-apps/plugins-workspace, https://v2.tauri.app/plugin/updater/
  * egui / eframe: https://github.com/emilk/egui
  * iced: https://github.com/iced-rs/iced, https://iced.rs
  * Slint: https://github.com/slint-ui/slint, https://slint.dev/licensing
  * Dioxus: https://github.com/DioxusLabs/dioxus, https://dioxuslabs.com
  * GPUI / Zed: https://github.com/zed-industries/zed
  * AccessKit: https://github.com/AccessKit/accesskit
  * Electron: https://github.com/electron/electron
  * Avalonia UI: https://github.com/AvaloniaUI/Avalonia, https://avaloniaui.net
  * Flutter: https://github.com/flutter/flutter, https://flutter.dev
  * Qt Licensing: https://www.qt.io/licensing
* **Rust Updater & Self-Update Crates:**
  * `tokio`: https://crates.io/crates/tokio, https://github.com/tokio-rs/tokio
  * `reqwest`: https://crates.io/crates/reqwest, https://github.com/seanmonstar/reqwest
  * `blake3`: https://crates.io/crates/blake3, https://github.com/BLAKE3-team/BLAKE3
  * `sha2`: https://crates.io/crates/sha2, https://github.com/RustCrypto/hashes
  * `ed25519-dalek`: https://crates.io/crates/ed25519-dalek, https://github.com/dalek-cryptography/curve25519-dalek
  * `minisign-verify`: https://crates.io/crates/minisign-verify, https://github.com/jedisct1/rust-minisign-verify
  * `zstd`: https://crates.io/crates/zstd, https://github.com/gyscos/zstd-rs
  * `fastcdc`: https://crates.io/crates/fastcdc, https://github.com/nlfiedler/fastcdc-rs
  * `qbsdiff`: https://crates.io/crates/qbsdiff, https://github.com/hucsmn/qbsdiff
  * `bidiff`: https://crates.io/crates/bidiff, https://github.com/divvun/bidiff
  * `ddelta`: https://crates.io/crates/ddelta, https://github.com/lights0123/ddelta-rs
  * `tar`, `zip`, `flate2`: https://github.com/rust-lang/tar-rs, https://github.com/zip-rs/zip2, https://github.com/rust-lang/flate2-rs
  * `self-replace`: https://crates.io/crates/self-replace, https://github.com/mitsuhiko/self-replace
  * `self_update`: https://crates.io/crates/self_update, https://github.com/jaemk/self_update
  * Velopack: https://github.com/velopack/velopack, https://crates.io/crates/velopack, https://docs.velopack.io
* **OS Trust, Signing & Platform Docs:**
  * Apple Developer Program ($99/yr, seen 2026-12-02): https://developer.apple.com/programs/
  * Apple Support — Safely open apps on your Mac (Gatekeeper / Open Anyway): https://support.apple.com/en-us/102445
  * Microsoft Azure Artifact Signing / Trusted Signing ($9.99/mo Basic, seen 2026-12-02): https://azure.microsoft.com/en-us/pricing/details/artifact-signing/
  * Tauri v2 AppImage & Linux debugging (WebKitGTK / NVIDIA): https://v2.tauri.app/distribute/appimage/, https://v2.tauri.app/develop/debug/
