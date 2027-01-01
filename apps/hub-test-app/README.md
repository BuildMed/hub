# Hub Test App

The tiny product milestone 1 installs, updates, verifies, launches and uninstalls (#9, #19). When launched it shows its version, a greeting, and the files in its `data` folder. On Windows it shows them in a message box with no console window, and on other systems it prints them. A missing or malformed file shows an error and exits with code 1, as does a box that can't be shown.

For unattended checks (#19) the app takes one optional argument and then opens no dialog: `--print-version` writes the version alone to stdout (`1.0.0`), and `--print` writes the same text the box shows. Both check the whole build first: each exits with code 0, or writes the problem to stderr and exits with code 1 if the build is broken; an unknown argument exits with code 2. On Windows the app has no console, so capture stdout through a pipe or a file:

```sh
out=$(path/to/hub-test-app.exe --print-version) && [ "$out" = 1.0.0 ]
```

**Testers:** close the box before updating or uninstalling. The app keeps running while the box is open, and Windows can't replace or delete a running executable.

The build links the VC runtime statically (`build.rs`, as the launcher does through `tauri-build`), so it runs on a clean Windows PC without the VC++ redistributable. It also embeds `app.manifest`, which makes the app per-monitor DPI aware (a sharp box on high-DPI screens) and gives the box the current Windows look, and links with `/Brepro`, so rebuilding the same source in the same folder gives the same executable byte for byte.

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

## Packaging it for Development

`tools/hub-release` publishes only a package that lists its files and says what it is. On Windows, from a clean checkout:

```sh
python -I scripts/package_test_app.py v1 <new folder outside the repo>
```

It builds the app, stages it as above, and writes `<folder>.files.txt` and `<folder>.build.json`. The build ID is the version and the commit, such as `1.0.0-0123abc`. The **Test App package** workflow does the same on GitHub's Windows machine, started by hand on `main`, and has GitHub attest the lists. Anyone signed in to GitHub can download what it keeps for 3 days, which the owner allowed for this app only (2027-01-01).

**Before publishing what the workflow made, check where it comes from.** Anyone can make a run with an artifact of the same name from a fork, and `hub-release` doesn't look at the attestation:

```sh
gh run download <run> --repo BuildMed/hub --name test-app --dir packages && cd packages
for f in v1.files.txt v1.build.json; do
  gh attestation verify "$f" --bundle attestation.jsonl --repo BuildMed/hub \
    --signer-workflow BuildMed/hub/.github/workflows/test-app.yml \
    --source-ref refs/heads/main --source-digest <commit> --deny-self-hosted-runners && echo "$f is good"
done
```

Publish only when both are good. The list names every file of the package by its SHA-256, and `hub-release` checks the files against it.

## Notices

The app uses no third-party crates: only the Rust standard library and `user32.dll`. `scripts/licences.py notices` generates `THIRD-PARTY-NOTICES.txt` from its dependency graph, as it does the launcher's, because `Cargo.toml` names the product in `[package.metadata.buildmed]`. Like every notices file, it carries the Rust standard library's notices from `licenses/rust-std.txt` (`docs/dependencies.md`).
