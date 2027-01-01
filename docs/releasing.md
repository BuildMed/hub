# Releasing BuildMed Hub

How the hub's own installer is built and published. Products have another way ([`hub-release`](../tools/hub-release/README.md)).

Nobody builds, signs or publishes without the word of the person named. There is no schedule.

| Step | Who |
|---|---|
| 1. Before a build | Chief of staff |
| 2. Build | Chief of staff, on the captain's word for that build |
| 3. Try it on a real Windows PC | Whoever has one |
| 4. Sign it for self-updates | The owner. **Comes with self-updates (#24)** |
| 5. Publish | Chief of staff, on the owner's word for that release |

## 1. Before a build

- `keys/` on `main` holds the keys that are in use, and `plugins.updater.pubkey` in `tauri.conf.json` is the updater key among them. **A hub trusts the root it was built with for good,** so an installer built before new keys are in place has to be uninstalled and replaced ([`keys.md`](keys.md)).
- [`apps/hub/release-build.json`](../apps/hub/release-build.json) holds the addresses and IDs that the hub needs to sign in and download. They are all public. Secrets never go there, and the build refuses a value that isn't of the right form.
- `python3 -I scripts/licences.py check --release` passes ([`dependencies.md`](dependencies.md)). The workflow runs it too, with the Rust that builds the installer, and stops if the notices are for another version.
- The Worker and the account service answer at those addresses.
- The version in the workspace's `Cargo.toml` is new: a published version is never built again.
- The owner has approved the tester licence in `docs/legal/tester-eula.md` as it is.

## 2. Build

Run the **Installer** workflow by hand on `main` (`gh workflow run installer.yml --ref main`). It builds on GitHub's Windows machine, as the owner decided, and keeps the result for 7 days:

| File | What it is |
|---|---|
| `BuildMed-Hub_<version>_x64-setup.exe` | The installer. It has no Windows certificate yet, so Windows warns about it |
| `THIRD-PARTY-NOTICES.txt` | The same notices as inside it |
| `SHA256SUMS`, `attestation.jsonl` | What was built, and GitHub's signed statement of the commit it came from |

**Anyone signed in to GitHub can download it while it is kept,** because the repository is public. So a build needs the captain's word, and holds nothing that a stranger shouldn't have. The workflow holds no secret and no signing key.

A developer builds one with `python -I scripts/build_installer.py`. Without `--release`, that hub can't sign in or download unless the variables are set by hand.

## 3. Check it

Always check where it comes from before anyone installs it: a fork can make a run whose artifact has the same name. On any computer with `gh`:

```sh
gh run download <run> --repo BuildMed/hub --name installer --dir installer && cd installer
sha256sum --check SHA256SUMS
gh attestation verify "$(ls *-setup.exe)" --bundle attestation.jsonl --repo BuildMed/hub \
  --signer-workflow BuildMed/hub/.github/workflows/installer.yml --source-ref refs/heads/main --source-digest <commit> --deny-self-hosted-runners
```

Then, on a real Windows PC as an ordinary user: install it, sign in, install a product, play, and uninstall. CI can't do that.

## 5. Publish

Once, before the first release: turn on **Immutable releases** in the repository's settings. It is off now. From then on nobody can change or replace a published release's files or move its tag ([GitHub, "Immutable releases"](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)).

1. Make a **draft** release for the tag `v<version>` on the commit that was built, and attach the files of step 2, plus those of step 4 once #24 exists. GitHub recommends the draft because nothing can be added afterwards.
2. Download the draft's files and check them as in step 3.
3. Publish it, on the owner's word.

A mistake is never repaired in place: it gets a new version. Going back is a new version too, because neither the installer nor the updater installs an older one.
