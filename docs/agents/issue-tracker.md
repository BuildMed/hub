# Issue tracker: GitHub

Open work lives in GitHub Issues on `BuildMed/hub`. Use the `gh` CLI.

## Labels

Whoever files an issue labels it at once with one priority and at least one area.

| Priority | Meaning |
|---|---|
| `P0` | Blocks milestone 1 (the tracer bullet) |
| `P1` | Needed for milestone 1 |
| `P2` | After milestone 1 |

| Area | Covers |
|---|---|
| `area:engine` | The Rust engine: download, verify, install, update, repair, launch, uninstall |
| `area:ui` | The Leptos UI and its look |
| `area:installer` | The installers and the launcher's self-update |
| `area:hosting` | R2, the Worker, `hub-publish`, keys and releases |
| `area:tooling` | Hooks, CI, the licence gate, review and landing |
| `area:docs` | Docs and ADRs |

The `to-tickets` skill's triage roles have no labels here: leave them off.

## Milestones

Issues for milestone 1 (`docs/decisions.md`: the launcher's installer and self-update, and the Hub Test App installed, updated, verified, launched and uninstalled) go in the GitHub milestone **Milestone 1**. `P2` issues have no milestone.

## Conventions

- **Create:** `gh issue create --title "..." --label P1 --label area:engine --milestone "Milestone 1" --body-file -`.
- **Blocking:** use GitHub's issue dependencies: `gh issue create --blocked-by <n>` or `gh issue edit <n> --add-blocked-by <m>`. A ticket can start when every blocker is closed.
- **Owner calls:** an issue that needs an owner decision (cost, accounts, making something public, licences, the sales model) says so in a line starting **Owner:**, and the work waits for that answer.
- **Closing:** a PR closes an issue with `Closes #<n>` in its body, only when it does all of it.
