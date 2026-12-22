# Adding a dependency

Everything that ships to players follows the licence list in `AGENTS.md` ("Licences"). The gate is in three parts, all run by CI and by `bash scripts/check.sh`:

| Check | What it covers |
|---|---|
| `python3 -I scripts/licences.py check` (`--release` before a release) | **What ships:** the normal dependency graph (no build, dev or proc-macro crates) of every workspace member under `apps/`, on each member's release targets and features from `[package.metadata.buildmed]` (defaulting to `deny.toml`'s `[graph] targets` and default features, and cross-checked against `tauri.conf.json` and `index.html`). Each crate's licence must be on `deny.toml`'s `allow` list, which is exactly `AGENTS.md`'s list. No exceptions apply here, except that crates awaiting the owner's decision in `licenses/pending-owner.toml` only warn; `--release` refuses them too. |
| `cargo deny check` | **The whole workspace:** licences (with crate exceptions for build-only tools), security advisories, yanked crates, and crates.io as the only source. |
| `python3 -I scripts/licences.py notices --check` | Each notices file matches what ships, followed by the Rust standard library's notices (`licenses/rust-std.txt`, below). The launcher bundles `licenses/THIRD-PARTY-NOTICES.txt`. A member under `apps/` that ships on its own names its product in `[package.metadata.buildmed]` and gets `THIRD-PARTY-NOTICES.txt` in its own folder (the Hub Test App's is `apps/hub-test-app/THIRD-PARTY-NOTICES.txt`); every other member is part of the launcher's. |

The scripts need Python 3.11 or newer (`python3`, or `python`/`py` on Windows). cargo-deny and cargo-about are developer tools and never ship: `cargo install --locked cargo-deny` and `cargo install --locked cargo-about --features cli`.

The UI build uses Trunk (MIT or Apache-2.0), the wasm-bindgen CLI (MIT or Apache-2.0) and Binaryen’s wasm-opt (Apache-2.0). These developer tools never ship. [The CI installer](../scripts/ci-install-trunk.sh) checks each archive against its SHA-256 digest. When upgrading a tool, update [the version pins](../scripts/trunk-versions.sh) and the corresponding digest together. The wasm-bindgen CLI must match wasm-bindgen in `Cargo.lock`.

## Steps

1. **Check the licence first.** `cargo add` it in a branch, then run `python3 -I scripts/licences.py check`. If anything it pulls in fails, find who pulls it in with `cargo tree -e normal,no-proc-macro --target all -i <crate>` and look for a feature flag or another crate that avoids it.
2. **Never widen the list yourself.** Adding a licence to `allow`, or a crate to `licenses/shipping-exceptions.toml` (the owner's named exceptions, such as `option-ext` under MPL-2.0), is the owner's call. Copyleft (GPL, LGPL, AGPL, and MPL apart from the named exceptions), share-alike, non-commercial, no-derivatives and paid licences stay out of what ships.
3. **Build-only crates** (a build script, a code generator, a proc macro) may use any free licence that allows commercial use, because they never ship. Add each one to `deny.toml`'s `exceptions` by crate name, and its licence to `about.toml`'s `accepted` if cargo-about needs it. `licences.py check` fails if an excepted crate ever ships, unless the owner approved that crate by name in `licenses/shipping-exceptions.toml`.
4. **A crate with no `license` field:** read its licence files, then add a `[[licenses.clarify]]` entry to `deny.toml` (and a matching `clarify` to `about.toml`).
5. **A crate awaiting the owner's decision** (only while the owner decides, with an issue): add it to `licenses/pending-owner.toml` and as a crate exception in `deny.toml` marked NOT APPROVED. CI then warns instead of failing, and a release still refuses it. Remove both entries once the owner decides.
6. **Regenerate the notices** with `python3 -I scripts/licences.py notices` and commit the notices files it changes.
7. **In the PR**, list each new or upgraded dependency with its licence and the notice it needs (the PR template has a section for it).

## Workspace rules the gate relies on

- First-party crates set `publish = false`; cargo-deny and cargo-about skip them as private.
- Shipping members live under `apps/` (the launcher, its UI, the `hub-anchor` installer helper and the Hub Test App). `crates/` ships only through them. `tools/` and `worker/` never ship to players.
- `Cargo.lock` is committed; CI runs with `--locked`.
- **`worker/` is its own Cargo workspace** with its own `Cargo.lock` and npm `package-lock.json`, and a root workspace must leave it out (`exclude = ["worker"]`). It runs on Cloudflare and never ships, so `licences.py` and the notices file don't cover it, and its crates and npm packages follow the rule for developer tools. `scripts/ci-worker.sh` still runs `cargo deny` on it with the root `deny.toml`. A PR that changes its dependencies names their licences all the same (`worker/README.md`).

## Copyright notices

cargo-about falls back to a licence's template text when it can't match a crate's own licence file. A template names nobody (`<year> <copyright holders>`). `licences.py notices` replaces each such text with, in order:

1. an entry in `licenses/overrides.toml`: the upstream licence for that exact crate version, verbatim in `licenses/overrides/`, with the URL it came from at the packaged commit;
2. the crate's own licence files (including a `license-file` in a subfolder), verbatim;
3. otherwise the standard text, labelled with its Cargo.toml authors and repository.

The third case keeps CI usable, but `licences.py check --release` refuses it: before a release, every such crate gets an override (#26). Overrides are per version, so a version bump asks for the licence to be checked again.

When upstream declares the licence without publishing its terms, link the declaration and include the standard terms. Set `authors = true` when upstream names no holder. This labels the packaged authors separately, including when none are listed. For objc2, `terms` appends the MIT text its upstream licensing document links to.

## The Rust standard library

The standard library and its built-in crates ship as the Rust toolchain ships them, including LLVM compiler-rt under Apache-2.0 WITH LLVM-exception in `compiler_builtins`; their notices come from `licenses/rust-std.txt` (owner, 2026-12-19; `AGENTS.md`, "Licences"). Every Rust executable contains the standard library and the crates built into it: `core`, `alloc` and `std` (MIT or Apache-2.0), `compiler_builtins` with LLVM's compiler-rt (MIT and Apache-2.0 with the LLVM exception), and third-party crates such as `hashbrown`, `rustc-demangle`, `addr2line`, `gimli`, `miniz_oxide`, `adler2`, `memchr`, `object` and `libc`. They aren't in `Cargo.lock`, so cargo-about doesn't see them. `licenses/rust-std.txt` holds their notices, and `licences.py notices` puts it into every notices file.

- **Generate it** with `python3 -I scripts/licences.py rust-std`, from a toolchain with the `rust-src` and `rust-docs` components (`rustup component add rust-src rust-docs`). It reads the toolchain's `COPYRIGHT-library.html` for the Rust tree's own files, runs `cargo tree` on the standard library's workspace in `rust-src` for every target in `deny.toml` (with the features the Rust project ships it with), and takes each crate's licence files from its exact source in `rust-src`'s `library/vendor/`, and `compiler_builtins`' from its `LICENSE.txt`. Don't edit the file by hand.
- **`compiler_builtins` compiles libm's math code in by path**, so libm never shows in the graph; the generator adds `library/compiler-builtins/libm/LICENSE.txt` to that crate's section.
- **Regenerate it when the toolchain that builds releases changes, or `deny.toml`'s targets do.** The file names both and carries a digest of itself. `licences.py check` fails if the file is missing or its digest doesn't match, and warns when the toolchain or targets differ from the local ones; `check --release` refuses that, and regenerates the file to compare. `licences.py rust-std --check` (CI's licences job, and `scripts/check.sh` when the components are installed) regenerates and compares: it fails on a difference when the toolchain matches and warns otherwise.

## Microsoft's static VC runtime

On `*-pc-windows-msvc`, the launcher (through `tauri-build`'s `static_vcruntime`), the `hub-anchor` installer helper and the Hub Test App (through their `build.rs` files) link `libcmt` and `libvcruntime` statically, and the Universal CRT dynamically (it comes with Windows 10 and 11). The rule (owner, 2026-12-19; `AGENTS.md`, "Licences"):

- It ships under the Visual Studio licence terms of the edition that builds the release, Visual Studio Community, meeting its Distribution Requirements: significant primary functionality; end-user terms that protect Microsoft's code at least as much as those terms (the tester-stage EULA in setup, #73, before builds go to testers); and indemnifying Microsoft.
- Only the linker's output ships: never a `.lib`, a debug runtime (`debug_nonredist`) or a preview toolset.
- No notice is required, so the notices files don't list it.
- Static linking means a security fix in the VC runtime needs a rebuild and a new release of the launcher and of every product that links it.

Sources: [Deployment in Microsoft C++](https://learn.microsoft.com/en-us/cpp/windows/deployment-in-visual-cpp) (static linking is one of three supported deployment methods), [the Visual Studio 2026 Distributable Code list](https://learn.microsoft.com/en-us/visualstudio/releases/2026/redistribution), [Visual Studio licensing guidance](https://www.microsoft.com/licensing/guidance/Visual-Studio) and [the Visual Studio 2026 Community licence terms](https://visualstudio.microsoft.com/license-terms/vs2026-ga-community/). The static `.lib` files aren't named on the Distributable Code list; the owner accepted that on this guidance.

## Components that aren't crates

Notices for what isn't a Cargo dependency live as text files in `licenses/extra/`, and `licences.py notices` appends them. Today that is:

- **NSIS** (zlib licence): the installer stub, the zlib compression module and the NSISdl, StartMenu, System and nsDialogs plug-ins. The installer uses `compression: zlib`; NSIS's LZMA module is CPL-1.0 and stays out (ADR 0004).
- **nsis_tauri_utils** (MIT): the plug-in Tauri's NSIS template calls.
- **WebView2LoaderStatic** (BSD 3-Clause): `webview2-com-sys` links the loader on MSVC. On upgrade, compare both the x64 and arm64 static libraries against `build/native/<arch>/WebView2LoaderStatic.lib` in [Microsoft.Web.WebView2](https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.3800.47). Keep the package's `LICENSE.txt` and `NOTICE.txt` in `licenses/extra/webview2-loader.txt`.

The Windows resource map installs the generated file beside the launcher. The NSIS template deletes mapped resources on uninstall. `scripts/build_installer.py` unpacks setup and checks the file byte for byte and the plug-in DLLs against the `NSIS plug-ins:` lines in `licenses/extra/nsis*.txt`. Fonts, art and sounds follow `AGENTS.md`'s font and art rules; each third-party one gets a credit file here.

The WebView2 runtime isn't bundled: the installer downloads Microsoft's bootstrapper (ADR 0001), so it needs no notice in this file.

## Crates added for crash reports

[`docs/crash-reports.md`](crash-reports.md#dependencies) lists every crate Sentry reporting adds to what ships, with its version, licence and what pulls it in. Update that table when `sentry` or `backtrace` changes.
