# Owner decisions

Decisions the owner, Duresa Kadi, has made for the hub. Newest last. Record new ones here, or in an ADR under `docs/adr/` once that exists, with the date and the owner's reason when given.

## 2026-12-02 (in the MedSim chief-of-staff session, BuildMed/medsim-unreal#880)

| Topic | Decision |
|---|---|
| Why | Players shouldn't reinstall MedSim (about 1.3 GB zipped) for every release, and BuildMed may offer other installable products. We aren't on Steam, so we need our own updater. |
| Audience | The owner and a few testers first; paying customers later. |
| What to build | The **full launcher**, which is also the updater. No separate in-game updater first. |
| Updates | The launcher checks each installed product for updates. **Auto-update: the player chooses when installing a product**, and can change it later. |
| Platforms | The **launcher downloads and runs on Windows, macOS and Linux**, even though MedSim is Windows-only for now. A product the player's OS can't run shows as unavailable. |
| Language | **Explore Rust.** The owner asked whether it is usual and whether it helps (research lane D). Not decided. |
| Repo | This repo, `BuildMed/hub`, private, shared by all future products. |
| Release tracks | **One track for now.** The design may leave room for more. |
| Logins and licence keys | **Later**, once the sales model is decided (reserved for the owner, `medsim-unreal/docs/port-decisions.md`). The data model leaves room for entitlements now. |
| Who can download builds | **Testers only, not public.** No public download repo. |
| Budget | **$0 a month for now**, revisit later. Testers click through the OS warnings for unsigned apps (no code-signing certificate yet). |
| Setup scope | This repo starts as docs and agent rules only; the hub's own chief of staff picks the stack and writes the code. |

**The tension to settle first:** "testers only" and "$0" together rule out the easy free host (a public GitHub releases repo). See `docs/open-questions.md`, question 1.
