# Open questions for the owner

Each needs the owner's answer (it costs money, creates an account, or is a product call). Ask through the question tool, at most four at a time, with the recommended answer first. Move each answer to `docs/decisions.md`.

## Still open

1. **Code signing and macOS notarisation,** when customers are near: Azure Artifact Signing (~$9.99/month) and the Apple Developer Program (paid yearly). Not needed while testing, by the $0 decision. Signing becomes more urgent because Windows 11's Smart App Control blocks unsigned apps on PCs where it is on (`docs/research/windows-install.md`).
2. **Who publishes MedSim builds to the hub, and how:** a step after `package.py` in medsim-unreal that runs the hub's `hub-publish` tool (it chunks the build, signs the manifest on the signing PC and uploads to R2). It needs an issue on medsim-unreal and agreement there on which repo holds the script. It isn't needed until MedSim joins the hub, after milestone 1. **Update 2026-12-30:** the Unreal package is no longer what ships. `hub-publish` in this repo takes a packaged MedSim folder instead, by hand first and on a schedule later.
3. **Terms for released binaries:** `LICENSE` covers the source and assets. The public hub installer needs its own short installation and use terms, approved by the owner, before it is distributed.
4. **The Security milestone:** what an account unlocks, which sign-in providers to use, where the backend runs and what it costs. Its design round comes after milestone 1.

## Answered on 2026-12-18 (see `docs/decisions.md`)

- **Private hosting at $0:** the launcher goes on this repo's public GitHub Releases. Products go in the private R2 bucket `buildmed-hub-builds`, reached through a tester-key Worker.
- **Language and UI stack:** a Rust engine with Tauri 2 and a Leptos UI (ADR 0001, after the cross-family second opinion).
- **Patch format:** chunked from day one.
- **Name:** "BuildMed Hub", published by BuildMed. The icon comes from the website's `logo.svg`.
- **Update-signing key:** offline on the owner's signing PC, with a backup in the owner's password manager.
