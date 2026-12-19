# Hub Test App

The tiny product milestone 1 installs, updates, verifies, launches and uninstalls (#9, #19). When launched it shows its version, a greeting, and the files in its `data` folder. On Windows it shows them in a message box with no console window, and on other systems it prints them. A missing or malformed file shows an error and exits with code 1, as does a box that can't be shown.

**Testers:** close the box before updating or uninstalling. The app keeps running while the box is open, and Windows can't replace or delete a running executable.

The build links the VC runtime statically (`build.rs`, as the launcher does through `tauri-build`), so it runs on a clean Windows PC without the VC++ redistributable.

## Versions

The executable is the same in every version. Each version's other files come from `builds/<version>/`:

| File | v1 | v2 |
|---|---|---|
| `version.txt` | `1.0.0` | `2.0.0` (changed) |
| `data/greeting.txt` | version 1 text | version 2 text (changed) |
| `data/unchanged.txt` | present | the same bytes |
| `data/removed-in-v2.txt` | present | dropped |
| `data/added-in-v2.txt` | absent | added |

So updating from v1 to v2 keeps a file, changes some, adds one and removes one. The tests check this, and they check every path against the descriptor's path rules (ADR 0002). Git keeps these files' bytes exact (`.gitattributes`), so both builds are the same on every checkout.

## Staging a build

```sh
cargo build -p hub-test-app --release --locked
bash scripts/stage-test-app.sh v1 target/release/hub-test-app.exe <empty folder>
```

The folder then holds `hub-test-app.exe`, that version's files and `THIRD-PARTY-NOTICES.txt`, ready for the publish tool (`tools/hub-publish`, #10) to chunk and sign. The app finds its files next to its own executable, so the descriptor's entry is `hub-test-app.exe` at the build root, with no arguments, and the app doesn't depend on the working directory.

## Notices

The app uses no third-party crates: only the Rust standard library and `user32.dll`. `scripts/licences.py notices` generates `THIRD-PARTY-NOTICES.txt` from its dependency graph, as it does the launcher's, because `Cargo.toml` names the product in `[package.metadata.buildmed]`. Notices for the Rust standard library itself, which neither this file nor the launcher's lists yet, are tracked in the follow-up ticket.
