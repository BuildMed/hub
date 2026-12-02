# Open questions for the owner

Each needs the owner's answer (it costs money, creates an account, or is a product call). Ask through the question tool, at most four at a time, with the recommended answer first. Move each answer to `docs/decisions.md`.

1. **Private hosting at $0.** "Testers only" and "$0" rule out a public releases repo. Options (`docs/research/launcher-updater.md`, "Hosting"):
   - (a) a **private GitHub repo** for builds; testers get GitHub access, and the launcher signs in with GitHub (needs an OAuth app on the BuildMed org);
   - (b) **Cloudflare R2** private bucket (free tier; needs a Cloudflare account);
   - (c) something else.

   Recommended: (a) for the tester phase. It needs no new service, and the hosting can move to R2 or a CDN when customers come; design the launcher so the download source is swappable.
2. **Language and UI stack.** The owner asked about Rust. Candidates: Tauri 2 (Rust core, web UI), Rust with egui or iced, or C# with Avalonia. Lane D recommends Tauri 2 (`docs/research/launcher-updater.md`, "Is Rust a good choice?"). The stack is hard to reverse, so it gets a second opinion before the ADR.
3. **Patch format from day one, or full downloads first?** Full downloads are simplest; chunked or delta patches save testers about 1.3 GB per release. The design should allow chunked downloads either way.
4. **Code signing and macOS notarisation,** when customers are near: Azure Artifact Signing (~$9.99/month) and the Apple Developer Program (paid yearly). Not needed while testing, by the $0 decision.
5. **Who publishes MedSim builds to the hub, and how:** a step after `package.py` in medsim-unreal that chunks the build, signs the manifest and uploads it. It needs an issue on medsim-unreal and its owner's agreement on which repo holds the script.
6. **Name shown to players** ("BuildMed Hub"?) and the icon.
7. **Where the update-signing key lives** (offline on the owner's PC, or a GitHub Actions secret) and who holds the backup.
