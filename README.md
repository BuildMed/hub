# BuildMed Hub

The BuildMed launcher: one app that installs, updates and launches BuildMed products. MedSim, the laparoscopic surgery simulator (`BuildMed/medsim-unreal`), is the first product.

**Status:** the first code is in: the Cargo workspace, the showcase screen and the Windows installer (issue #2). The owner settled the plan on 2026-12-18 (`docs/decisions.md`): a Rust engine with Tauri 2 and a Leptos UI, a per-machine Windows installer (Program Files), chunked signed downloads, the launcher on GitHub Releases and products on a private Cloudflare R2 bucket. Milestone 1 installs a small test product. MedSim comes next, starting with its Development version (`docs/decisions.md`, 2026-12-30).

## Layout

```
Cargo.toml            workspace root
crates/hub-engine     engine library (no UI)
apps/hub              Leptos UI (Trunk), with the Tauri app in src-tauri/
apps/hub-test-app     tiny test product (later issue)
tools/hub-publish     publisher CLI (later issue)
worker/               Cloudflare Worker (later issue)
```

## Build (Windows)

Needs the Rust stable MSVC toolchain with the `wasm32-unknown-unknown` target, the Visual Studio C++ build tools, Trunk (`cargo install --locked trunk`) and the Tauri CLI (`cargo install --locked tauri-cli --version 2.13.1`).

- `cargo test --workspace`: the engine and app tests.
- `cargo tauri dev`: run the hub with live reload.
- `python -I scripts/build_installer.py`: build `target/release/bundle/nsis/BuildMed Hub_<version>_x64-setup.exe` on Windows, without this machine's folder names in it (a plain `cargo tauri build` stops before bundling). The installer is described in `apps/hub/src-tauri/windows/nsis/README.md`.

Public and source-available: you may read the code, but all rights are reserved (see `LICENSE`). Nothing here is open source. Product builds stay private to testers.

## Start here

1. [`AGENTS.md`](AGENTS.md): the rules for agents working in this repo.
2. [`docs/handoff.md`](docs/handoff.md): where things stand and what to do next, for this repo's chief of staff.
3. [`docs/decisions.md`](docs/decisions.md): what the owner has decided, with dates.
4. [`docs/research/launcher-updater.md`](docs/research/launcher-updater.md): the research summary, with the lane notes under `docs/research/lanes/`.
5. [`docs/open-questions.md`](docs/open-questions.md): what still needs the owner.

## What it must do (owner, 2026-12-02)

- Install, update and launch each product into its own folder.
- Check each installed product for updates. The player chooses auto-update when installing a product, and can change it later.
- Download and run on Windows, macOS and Linux, even while MedSim itself is Windows-only.
- Serve several products later, with room for logins and licences once the sales model is decided.
