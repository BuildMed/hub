# BuildMed Hub

The BuildMed launcher: one app that installs, updates and launches BuildMed products. MedSim, the laparoscopic surgery simulator (`BuildMed/medsim-unreal`), is the first product.

**Status:** no code yet. The owner settled the plan on 2026-12-18 (`docs/decisions.md`): a Rust engine with Tauri 2 and a Leptos UI, a per-machine Windows installer (Program Files), chunked signed downloads, the launcher on GitHub Releases and products on a private Cloudflare R2 bucket. Milestone 1 installs a small test product and shows MedSim as "Coming soon".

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
