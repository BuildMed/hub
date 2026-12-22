# Temporary macOS runner for CI

CI's `Rust (macos-latest)` job runs on GitHub's machines. When GitHub has none free, it cancels the job after about 15 minutes ("The job was not acquired by Runner of type hosted"), and `main` stays red though nothing failed. For those shortages only, the job can run on a Mac of ours (owner, 2026-12-22).

**The switch** is the repository variable `CI_MAC_SELF_HOSTED`. Set to `true`, it sends the macOS job to a runner with the labels `self-hosted`, `macOS`, `ARM64` and `buildmed-hub-ci`. Unset, which is normal, nothing changes. The check keeps its name either way, so `scripts/land.sh` sees the same check.

## Rules

This repository is public, and a runner executes whatever a workflow tells it to, on someone's own computer.

- **Fork approval stays at "all external contributors"** while any self-hosted runner is registered (Settings, Actions, General). This is the real protection: a fork's pull request can edit the workflow and name our runner itself, so the condition in `ci.yml` only stops accidents.
- **Approve no fork's workflow run** while a runner is registered.
- **Register it with `--ephemeral`**, so it takes one job and then unregisters. Register it again for the next job.
- **Online only while a job needs it.** Afterwards, unset the variable, check that GitHub lists no runners, and delete the runner's folder from the Mac.
- **No secrets on it.** Keep signing keys and tokens out of the runner's environment, and run it as a user without admin rights where you can.
- The chief of staff agrees to each use beforehand.

## Using it

1. Check the approval policy: `gh api repos/BuildMed/hub/actions/permissions/fork-pr-contributor-approval` must say `all_external_contributors`.
2. Put `rustup` on the runner's `PATH`. The job installs its own Rust, so the Mac needs no default toolchain.
3. Register the runner with `--ephemeral --labels buildmed-hub-ci` and start it.
4. Set the variable: `gh variable set CI_MAC_SELF_HOSTED --body true`.
5. Open the pull request, or push to it. Re-running a run from before the switch existed doesn't help, because a re-run uses its old workflow file.
6. When the job is done, unset it with `gh variable delete CI_MAC_SELF_HOSTED`. Then check that `gh api repos/BuildMed/hub/actions/runners --jq .total_count` says 0.

## What the job leaves alone

The job doesn't touch the Mac's own Rust. It installs the current stable toolchain into the runner's temporary folder (`CARGO_HOME` and `RUSTUP_HOME`), which the runner empties for each job. It also skips the Rust cache step, whose cleanup deletes the `cargo` and `rustc` that were there before the job, and `credentials.toml`. The checkout and build output stay in the runner's own folder until you delete it.
