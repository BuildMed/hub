# Handoff to the hub's chief of staff

From the MedSim chief of staff, 2026-12-02, at the owner's request. You run `BuildMed/hub` from here; MedSim (`BuildMed/medsim-unreal`) keeps its own chief of staff.

## Where things stand

- **Repo:** `BuildMed/hub`, private, cloned at `E:\hub` on Jedi. Docs and agent rules only, no code. PRs use merge commits, and merged branches are deleted.
- **Owner decisions so far:** `docs/decisions.md`. In short: a full cross-platform launcher that is also the updater; the player chooses auto-update; one track; no logins yet; testers only; $0 a month; explore Rust.
- **Research:** `docs/research/launcher-updater.md`, with the four lane notes in `docs/research/lanes/`. Lane D (Rust, cross-platform, per-OS packaging) may still have been running at hand-off. Its notes land at `E:\medsim-unreal\.verify\research-launcher\D.md`; copy them to `docs/research/lanes/D-rust-cross-platform.md` and fold them into the summary.
- **Where it started:** BuildMed/medsim-unreal#880, which records the first two rounds of owner answers and points here.

## The product being installed

- MedSim: Windows only (Win64 Shipping, DirectX 12), about 1.4 GB packaged and 1.3 GB zipped. One folder: `Windows\MedSim.exe` plus `ThirdPartyNotices.txt` and `HOW-TO-PLAY.txt`.
- Packaged in medsim-unreal by `python -P tools/unreal/package.py --platform Win64`, after `bash tools/unreal/import_assets.sh`; its licence gate runs inside `package.py`.
- Today's prototype builds are private GitHub pre-releases on medsim-unreal: `v0.1.0-prototype.2026-12-02`, with `.2` being cut on 2026-12-02. They don't need to be updatable.

## Next steps

1. **Settle the open questions** (`docs/open-questions.md`) with the owner, starting with private hosting (question 1) and the stack (question 2, after lane D). Record each answer in `docs/decisions.md`.
2. **Get a second opinion** on the stack, the manifest and patch format, and the update-signing scheme from a reviewer on a different model family. Then write the ADRs (`docs/adr/0001-...`).
3. **Set up the repo's tooling:** agent skills, git hooks, CI, a review record and a landing script, borrowing from medsim-unreal's `.githooks/`, `scripts/` and `.claude/skills/` where they fit. Ask the owner which of medsim-unreal's rules carry over.
4. **Break the work into tickets** (`to-tickets` skill) on `BuildMed/hub`, starting with a tracer bullet: the launcher reads a signed manifest, downloads one MedSim build from the chosen private host, verifies it, installs it and launches it on Windows.
5. **Ask MedSim for its half** as an issue on medsim-unreal: a publish step after `package.py` that produces the hub's manifest and data and uploads them.

## Carry-overs to keep in mind

- Everything shipped to players follows the licence list in `AGENTS.md`. A GPL launcher (Heroic, Lutris, Legendary) may be studied, never copied.
- Costs, accounts, making anything public, and the sales model all belong to the owner.
- The owner follows progress through pictures: screenshots of the launcher UI in each PR.
