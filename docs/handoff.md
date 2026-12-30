# Handoff to the hub's chief of staff

From the MedSim chief of staff, 2026-12-02, at the owner's request. You run `BuildMed/hub` from here; MedSim (`BuildMed/medsim-unreal`) keeps its own chief of staff.

> **Out of date since 2026-12-27.** MedSim is now a Rust program for Windows, not the Unreal package described below, and its Development version is what the hub ships first. Read the 2026-12-30 section of `docs/decisions.md` before anything here.

## Where things stand

- **Repo:** `BuildMed/hub`, public and source-available since 2026-12-18 (it was private at handoff), cloned at `E:\hub` on Jedi. Docs and agent rules only, no code. PRs use merge commits, and merged branches are deleted.
- **Owner decisions:** `docs/decisions.md`. The 2026-12-18 sections replace parts of the 2026-12-02 ones (public repo, hosting, logins in a later Security milestone).
- **Architecture:** ADRs 0001–0004 in `docs/adr/` (stack, manifest and chunk format, signing and download access, install layout). Each had a cross-family second opinion.
- **Research:** `docs/research/launcher-updater.md` with lanes A–D in `docs/research/lanes/`, and `docs/research/windows-install.md`.
- **Infrastructure:** the private R2 bucket exists (free tier, public address off). The Worker, its KV store and the signing keys don't exist yet.
- **Where it started:** BuildMed/medsim-unreal#880, which records the first two rounds of owner answers and points here.

## The product being installed

- MedSim: Windows only (Win64 Shipping, DirectX 12), about 1.4 GB packaged and 1.3 GB zipped. One folder: `Windows\MedSim.exe` plus `ThirdPartyNotices.txt` and `HOW-TO-PLAY.txt`.
- Packaged in medsim-unreal by `python -P tools/unreal/package.py --platform Win64`, after `bash tools/unreal/import_assets.sh`; its licence gate runs inside `package.py`.
- Today's prototype builds are private GitHub pre-releases on medsim-unreal: `v0.1.0-prototype.2026-12-02`, with `.2` being cut on 2026-12-02. They don't need to be updatable.

## Next steps (updated 2026-12-18)

1. **Repo tooling:** done in #3: hooks, the licence gate and notices, CI on three OSes, the review record and landing script, and the skills (`AGENTS.md`, "Tooling"). The owner's licence call for Tauri's and Leptos's runtime crates is #4.
2. **Milestone 1 tickets:** filed as #4–#29 in the GitHub milestone "Milestone 1" (with #2 and #3), then #34, #35, #37, #40 (ADR 0004's open council findings) and #41 for the revised install layout; #30, #31 and #38 are for after it. The tracer bullet (#19):
   - the hub installs per machine (ADR 0004 as revised in #33);
   - it reads a signed release record for the **Hub Test App** through the Worker;
   - it downloads and verifies the chunks;
   - it activates the build;
   - it launches the app on Windows 11.

   The runbook is `docs/tracer-bullet.md` (Worker deploy: `worker/DEPLOY.md`).

   After that come the RSI-style UI with the MedSim "Coming soon" tile, the mock sign-in, the self-update prompt, repair, and uninstall.
3. **Proofs the ADRs require before testers:** a WebView2 showcase screen; the Worker's CPU and quota tests; the account-wide R2 budget check in `hub-publish`; key generation and a restore test; Smart App Control on a clean Windows 11 PC.
4. **MedSim integration comes after milestone 1:** chunking benchmarks on real MedSim builds (ADR 0002), then an issue on medsim-unreal for its publish step (`docs/open-questions.md`).

## Carry-overs to keep in mind

- Everything shipped to players follows the licence list in `AGENTS.md`. A GPL launcher (Heroic, Lutris, Legendary) may be studied, never copied.
- Costs, accounts, making anything public, and the sales model all belong to the owner.
- The owner follows progress through pictures: screenshots of the launcher UI in each PR.
