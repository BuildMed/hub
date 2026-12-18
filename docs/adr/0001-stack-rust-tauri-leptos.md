# ADR 0001: Rust engine, Tauri 2 and a Leptos UI

- **Status:** accepted, 2026-12-18
- **Decided by:** the owner (grilling session, `docs/decisions.md`)
- **Second opinion:** Codex GPT-6.2 Sol, high: agree with changes

## Decision

- **Engine:** a Rust library (`hub-engine`) does the downloading, verifying, installing, repairing, launching and uninstalling. It has no UI code, so a native shell could be added later without rewriting it.
- **App:** Tauri 2. The UI is written in Leptos (Rust compiled to WebAssembly), and HTML and CSS give it its look. There is no TypeScript.
- **Rendering:** the UI runs in the OS webview: WebView2 (Evergreen, through the downloadable bootstrapper) on Windows, WKWebView on macOS and WebKitGTK 4.1 on Linux.

## Why

- **Owner's choices:**
  - The owner asked for Rust, then for "full Rust".
  - They weighed one native UI per OS (WinUI 3, SwiftUI, GTK) and turned it down: that means three UI codebases and a branded look that is hard to keep the same on each, and GTK and Qt are LGPL.
  - A GPU-drawn Rust UI (iced) makes an art-heavy launcher harder to build.
- **Tauri:** it supplies the NSIS installer (per-machine, ADR 0004) and a signed self-updater on every OS. Its licences are MIT and Apache-2.0.
- **Leptos:** MIT licensed, and Tauri documents it as a supported frontend.

## Rules that follow

- **Heavy work stays native:** transfers, hashing and file work run in native Rust. The UI receives progress in coalesced batches over Tauri IPC and never moves bytes.
- **Rust owns the checks:** product IDs and paths are checked in Rust. App commands are declared in the build script's `AppManifest::commands`, so every window can't reach them by default. Privileged ones are allowed only through explicit capabilities, for the packaged main window. News and remote artwork are treated as data only.
- **Prove the UI first:** before any reusable UI components exist, one representative screen (hero image, transitions, resize, keyboard, reduced motion) is tested on WebView2. WKWebView and WebKitGTK are tested once those platforms are in scope.
- **Linux packaging:** start with a `.deb` that uses the system's WebKitGTK and GTK. Audit an AppImage's bundled libraries against the licence list before shipping one. Test GPU rendering on Wayland and NVIDIA, because DMA-BUF can leave a blank window (`WEBKIT_DISABLE_DMABUF_RENDERER=1`).
- **Windows WebView2 tests:** a missing or out-of-date runtime, a blocked bootstrapper, and high DPI.

## Rejected

- **TypeScript UI:** easier browser debugging and animation libraries, but the owner chose all-Rust. We'd revisit this if the Leptos prototype hits a concrete limit.
- **Dioxus:** it would need its own installer and updater.
- **iced/egui:** see "Why".
- **Slint and Qt:** their licences aren't on the list.
- **Electron:** too big.
- **An Unreal-based launcher:** about 300 MB.
