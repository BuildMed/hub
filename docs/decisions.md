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

**Superseded on 2026-12-18:** the repo is now public ("Repo" above), the launcher is published on GitHub Releases, and the Security milestone covers logins (see the 2026-12-18 sections below). Hosting is settled.

**The tension to settle first (settled 2026-12-18):** "testers only" and "$0" together rule out the easy free host (a public GitHub releases repo). See `docs/open-questions.md`, question 1.

## 2026-12-18 (hub chief-of-staff session, grilling round 1)

| Topic | Decision |
|---|---|
| Stack | **A Rust core with a Tauri 2 UI** (HTML, CSS, TypeScript) on all three OSes. The engine (download, verify, install, update) stays a separate Rust library, so a native shell could be added later without rewriting it. The owner weighed one native UI per OS (WinUI 3, SwiftUI, GTK) and chose not to: it means three UI codebases, a harder-to-match branded look, and GTK/Qt are LGPL. Needs a second opinion from another model family before the ADR. |
| Installer | The Windows installer comes from Tauri's bundler (NSIS): recommended install folder, a folder picker, and an entry in Settings → Apps with Uninstall. The language doesn't matter for this. |
| Milestone 1 | The launcher's installer, its self-update, and a small **test product** ("Hub Test App") that the launcher really installs, updates, verifies, launches and uninstalls. **MedSim shows as a "Coming soon" tile** and isn't hooked up yet. |
| Login | **A later Security milestone** covers accounts, sign-in, OAuth and the backend. Milestone 1 has a **mock sign-in** (screens and an account slot, no real auth) so the designs are ready. |
| Windows targets | **x64.** Tested on Windows 11 (Jedi, Andor); Windows 10 runs the same build untested. Arm64 later. macOS (Titus) and Linux build from the same code and are tested after milestone 1. |
| Name | **"BuildMed Hub"**, publisher "BuildMed". |

## 2026-12-18 (grilling round 2)

| Topic | Decision |
|---|---|
| UI code | **"Full Rust": Tauri 2 with Leptos** (Rust compiled to WebAssembly) for the UI, and HTML/CSS for the look. No TypeScript. Keeps Tauri's NSIS installer and signed updater. |
| Mock sign-in | **Optional.** The launcher works signed out. A Sign in button or avatar at the top right opens a sign-in screen (email and password, plus Google, Microsoft and Discord buttons) that signs into a fake test account. Real auth comes with the Security milestone. |
| Hosting (milestone 1) | **Cloudflare R2, free tier only**, in a private bucket on BuildMed's existing Cloudflare account, reached through the Executor MCP once the owner connects it. The API token stays out of the repo. The download source is a config URL, so it can be swapped. |
| Download format | **Chunked from day one:** a signed manifest of content-addressed chunks (FastCDC + zstd). Updates fetch only the chunks that changed, and repair refetches the bad ones. Proven on the test product first. Needs a second opinion before the ADR. |
| Windows setup | **One-click, Riot style**, with a single branded page and an Install button. "Advanced options" opens the folder picker and the shortcut choices. **Installs per user** with no admin prompt on install or self-update, into `%LOCALAPPDATA%\Programs\BuildMed Hub` by default, and shows in Settings → Apps with Uninstall. Installer compression is zlib (NSIS's LZMA is CPL-1.0, which isn't on the licence list). Research: `docs/research/windows-install.md`. |
| Uninstall | The hub's uninstaller asks whether to **also remove installed BuildMed products**, with the box unchecked by default. Each product can also be uninstalled from inside the hub. |

## 2026-12-18 (grilling round 3)

| Topic | Decision |
|---|---|
| Build bucket | **Cloudflare R2 bucket `buildmed-hub-builds`**, created 2026-12-18 at the owner's request on the owner's Cloudflare account (Standard class, location ENAM, free tier only). The public `r2.dev` address is off. |
| Download access | **Tester key + Worker.** We issue each tester an access key, which they paste into the launcher once. A small Worker on the free tier, at a `workers.dev` address, checks the key and returns short-lived signed download links. Keys can be revoked one tester at a time, and this becomes the real login later. |
| Games folder | Products install by default to **`%LOCALAPPDATA%\BuildMed\Games\<Product>`**, which the player can change. The "Install to" dialog (GOG style) shows the download size, the installed size and the auto-update choice. |
| Look | **RSI layout with the BuildMed website's brand:** a custom dark title bar, a left rail of product tiles, full-bleed hero art with the logo, a big Install/Update/Play button at the bottom left, news cards under the hero, and the avatar at the top right. Colours come from `Buildmed/main-website` (`#07111f`, `#0c1c33`, `#2ad4f0`, wordmark `#4c9aff`→`#2ad4f0`), along with its `logo.svg`. |
| Signing key | **Offline on the owner's signing PC**, outside the repo and password-protected, with a backup in the owner's password manager. Releases are signed on Jedi. CI signing may come later. |
| Launcher self-update | **The player is prompted:** "Update available — Restart now / Later". |
| Offline | Installed products **always launch offline**. Update checks and downloads wait until the PC is back online. Licences, when they come, get an offline grace period. |
| Repo tooling | Adopt from medsim-unreal: git hooks and a licence gate (cargo-deny plus a generated third-party notices file), GitHub Actions CI on Windows, macOS and Linux, a review record and landing script, and the agent skills that apply. |

## 2026-12-18 (grilling round 4)

| Topic | Decision |
|---|---|
| Repo visibility | `BuildMed/hub` is **public** (the owner made it public). This lets us use GitHub's free features for public repos, such as unlimited Actions minutes on standard runners. |
| Licence | **Source-available, all rights reserved.** Anyone can read the code, but nobody may reuse or redistribute it. The licence rules for dependencies don't change. |
| Hosting split | **The launcher is hosted on this repo's GitHub Releases** (public and free): the BuildMed Hub installer and its self-updates. **Products stay private on R2** (`buildmed-hub-builds`): the test product now and MedSim later, reached only with a tester key through the Worker. Anyone can install the hub; only testers can download products. |

## 2026-12-18 (after the cross-family second opinion)

| Topic | Decision |
|---|---|
| Hard $0 cap | **The Worker streams every product download from R2 itself** and hands out no presigned links. The Worker cap alone can't guarantee $0, because storage, writes and publishing are billed separately, so `hub-publish` also enforces a budget for the whole account (ADR 0003). R2 bills once usage passes the free tier, and a reusable signed link can't be capped. The Workers Free plan stops at 100,000 requests a day instead of billing. Storage is kept under 10 GB by keeping only the builds testers need. This replaces the "short-lived signed download links" in round 3. |
| ADRs | The second opinion (Codex GPT-6.2 Sol, high) agreed with changes on all four hard-to-reverse decisions. They are recorded in `docs/adr/0001`–`0004`. |
| Codex routing | **The Codex Hub account uses only GPT-6.3 Astra; never GPT-6.2 Sol** (owner, 2026-12-18). The ADR second opinion ran on Sol before this rule, so the cross-family review of the ADR PR runs on Astra and re-checks the ADRs. |

## 2026-12-18 (tooling lane, #3; made by the agent, for the chief of staff to confirm on review)

| Topic | Decision |
|---|---|
| Build-only crates | **Build scripts, code generators and proc macros may use any free licence that allows commercial use**, under `AGENTS.md`'s rule for tools that never ship. `deny.toml` names each one as a crate exception, and `scripts/licences.py check` proves none ships: it checks the graph that ships against the strict list with no exceptions. For Tauri 2 and Leptos 0.8 these are `cssparser`, `cssparser-macros`, `dtoa-short`, `selectors` (MPL-2.0), `target-lexicon` (Apache-2.0 WITH LLVM-exception), `base16` (CC0-1.0) and `webpki-root-certs` (CDLA-Permissive-2.0). |
| Crates that ship outside the list | **Left to the owner** (#4): `option-ext` (MPL-2.0, through Tauri's `dirs`), `xxhash-rust` (BSL-1.0, through Leptos) and `webpki-roots` (CDLA-Permissive-2.0, avoidable). Ruled on the same day: see the next section. `licenses/pending-owner.toml` stays for future cases: CI warns about a listed crate and `licences.py check --release` refuses it. |
| Repo guard | Files over 5 MiB, key and secret files, and screenshots are refused at commit and in CI. Images are allowed only in the first-party art folders in `.githooks/image-paths`. Screenshots go on pull requests. |
| Direct pushes to `main` | Allowed only for `docs/**` and `*.md`. Everything else lands through a PR with `scripts/land.sh`. |
| Trivial changes | `land.sh` accepts a "trivial" review record (no separate reviewer) only for at most 10 changed lines in existing files outside CI, hooks, scripts, dependencies, licences, Tauri config and agent rules. |
| Tester key format | Proposed prefix `bmhub_tk_`, so the guard can catch a leaked key (#14 settles it). |

## 2026-12-18 (licence rulings, #4)

| Topic | Decision |
|---|---|
| `xxhash-rust` (BSL-1.0, through Leptos) | **Approved.** BSL-1.0 joins the list for code that ships (`AGENTS.md`, `deny.toml`), with its notice in the generated third-party notices. |
| `option-ext` (MPL-2.0, through Tauri's `dirs`) | **Approved as a named exception**, not a blanket MPL allowance. It ships unmodified, with its notice and a link to its source (`licenses/shipping-exceptions.toml`). Owner's reason: "if it's free to use and we wouldn't have to pay for commercial licensing, it's fine." Any other MPL crate still needs a ruling; GPL, LGPL and AGPL stay banned. |
| Build-only crates | **Approved:** proc macros, code generators and build scripts that don't ship count as developer tools, each named as an exception in `deny.toml`. |
| `webpki-roots` (CDLA-Permissive-2.0) | **Avoid it:** use the OS root store instead of rustls' bundled roots. No ruling needed. |

## 2026-12-18 (install mode change)

| Topic | Decision |
|---|---|
| Hub install | **Per-machine with admin**, to `%ProgramFiles%\BuildMed Hub`, replacing the per-user install from round 2. The owner asked whether admin install is the standard. They were told that the big launchers install per-machine but rely on code signing and a privileged service to avoid repeated prompts. They chose admin now, and **accept the "Unknown publisher" UAC prompt at setup and on every self-update** until we're signed. The hub runs unelevated day to day. |
| Product library | **`%ProgramFiles%\BuildMed\Library\<Product>`**, replacing `%LOCALAPPDATA%\BuildMed\Games`. Setup creates the folder and gives standard users write access, so products install, update and repair with no more prompts. The owner accepted that this weakens protection compared with a normal Program Files folder; integrity is checked before launch. The machine-wide index lives in `%ProgramData%\BuildMed\Hub\state\` (writable). Trust state goes in `…\trust\`, which only the elevated installer writes, plus a checkpoint for each user (ADR 0004). |
| Wording | **"Library", never "Games".** BuildMed products are simulators, not games. |
| ADR | ADR 0004 is revised to match. It went through two GPT-6.3 Astra review rounds, then three council rounds on PR #33 (Astra 7/7/7, OpenCode Opus 6/8/9, Antigravity Gemini 6/8/9). **The owner chose to merge after round 3** and track the remaining findings in issue #40, rather than keep growing the ADR. |
| Brand assets | **The BuildMed logo (`logo.svg`) and `banner-dark.svg` may be published** in this public repo under its all-rights-reserved licence. They come from the private `BuildMed/main-website`, and they ship in the public installer anyway. |
| App identifier | **`org.buildmed.hub`**: BuildMed owns `buildmed.org`. It names app-data folders and the updater identity, so it stays fixed. |

## 2026-12-18 (during issue #2, PR #39)

| Topic | Decision |
|---|---|
| Custom install folder, for now | **Only a folder of its own directly inside Program Files or Program Files (x86)** (orchestrator, 2026-12-18, until #34 lands; narrowed from "subfolders of Program Files" after council round 2 on PR #39). A folder standard users can write to would let one of them plant code that the elevated uninstaller, or other users, later run. Program Files itself is admin-only, but folders other apps create inside it may not be (Steam's folder grants Users full control). The folder picker therefore offers only those two places for now. #34's access check lifts this limit. |
| Uninstall app data | **The hub's uninstaller has no "Delete the application data" box, and ignores `/DELETEAPPDATA`** (Windows lane, 2026-12-18, accepted in council review on PR #39). The uninstaller runs elevated, possibly as another administrator whose credentials were typed at the UAC prompt, so it would clean that administrator's profile instead of the player's. Per-user cleanup comes with #23/#37. The machine-wide install-location key is still removed on uninstall. |
| Images in the repo | **First-party art folders are allowed by path; screenshots are never committed** (orchestrator, 2026-12-18). `.githooks/image-paths` lists `docs/brand/` (the logo and banner, which the owner approved publishing on 2026-12-18) and `apps/hub/src-tauri/windows/nsis/` (the installer's bitmaps). PR #39's screenshots go on the pull request, not in the repo, so its branch was rewritten without `docs/screenshots/`. |
| Settings gear | A **settings gear pinned to the bottom of the left rail** opens a placeholder Settings view (Library, Downloads, Launcher, Account, About), with Back and Esc to close it. Wiring the sections up is #36. |

## 2026-12-18 (council cap)

| Topic | Decision |
|---|---|
| Council length | **Capped at 4 rounds.** After round 4, a PR merges once at least 2 of the 3 seats score 9/10 or better and every blocker raised so far is fixed. The remaining findings go into one labelled ticket. PR #39 (installer, round 6) is the first case. Owner's choice, 2026-12-18. |

## 2026-12-19 (council cap lowered)

| Topic | Decision |
|---|---|
| Council length | **Capped at 2 rounds**, replacing the 4-round cap of 2026-12-18. After round 2, a PR merges once at least 2 of the 3 seats score 9/10 or better and every blocker raised so far is fixed. The remaining findings go into one labelled ticket. PRs already past round 2 apply the rule at their next round. Owner's choice, 2026-12-19. |
| Blocker-fix confirmation | After round 2, the seat that raised a blocker may confirm its fix and re-score, pinned to the fixed head and limited to the fix diff. That doesn't count as a new round (as on PR #47). If a seat can't run because every account for it is out of quota, it has no score, and the 2-of-3 rule then needs both remaining seats at 9/10 or better. Orchestrator, 2026-12-19. |

## 2026-12-19 (Windows test accounts and UAC)

| Topic | Decision |
|---|---|
| Standard-user test accounts | Lanes may create **two local standard Windows accounts on Jedi** (no Microsoft account) to test installs and launches as a standard user (#34, #37, #52). Their random passwords stay outside the repo and are never shown. The accounts and their profiles are deleted when the tests are done. Owner, 2026-12-19. |
| UAC clicks for tests | **Skip elevated reruns.** Lanes test elevated behaviour in CI and unelevated on Jedi, and list any missing local elevated run in the PR's follow-up ticket. They don't wait on the owner to click a UAC prompt. One-off setup that needs admin, such as creating or deleting the test accounts, is the only exception, and goes through the orchestrator. Owner, 2026-12-19. |

## 2026-12-19 (reviews while seats are out of usage)

| Topic | Decision |
|---|---|
| Opus alone for now | While Codex Hub (Astra) and every Antigravity account are out of usage, a PR merges on **Opus (OpenCode on Jedi) at 9/10 or better, every blocker fixed, CI green and the chief of staff's own check of the diff**. This waives the different-model-family rule for that time. Owner's choice, 2026-12-19. |
| Back to normal | As soon as Codex Hub or Antigravity has usage again, new reviews use the normal council. Astra (or Gemini) then re-reviews each PR merged under this rule, and anything it finds goes into one labelled ticket per PR (chief of staff, 2026-12-19). |

## 2026-12-19 (play during an update)

| Topic | Decision |
|---|---|
| Play while an update downloads | **Players can launch the installed build while an update downloads or stages.** Only activation (switching `receipt.json` and collecting old builds) excludes a launch. #20 builds it, so the per-product lock isn't held for the whole download. Raised in PR #70's council (#71). Chief of staff, 2026-12-19. |

## 2026-12-18 (download Worker, #15)

| Topic | Decision |
|---|---|
| Worker language | **Rust, with `workers-rs`** (`worker` 0.9, Apache-2.0), following the owner's "full Rust" choice (orchestrator, 2026-12-18). The fallback was TypeScript if CPU per authenticated 4 MiB request couldn't stay well under the Free plan's 10 ms. Measured locally (`worker/README.md`, "CPU time"): the Worker's own work is about 0.7 ms on top of a bare R2 stream, against about 0.6 ms for the same flow in JavaScript, and the whole local runtime, simulators included, is about 4.6 ms. So Rust stays. Re-check the deployed numbers with `wrangler tail` before testers use it. |
| Worker layout | `worker/` is a **standalone Cargo workspace** with its own lockfile, outside any root workspace (orchestrator, 2026-12-18). |
| Tester key storage | KV holds **`tk:` + the hex SHA-256 of each key**, never the key, with the value `active` or `revoked` and the label and dates as metadata. Keys are `bmhub_tk_` plus 43 base64url characters (256 random bits), so no salt or slow hash is needed. `worker/scripts/tester-keys.py` creates, revokes and lists them. Made by the Worker lane, for the chief of staff to confirm; #14 uses the same format. |
| Worker replies | Every reply from the Worker carries `buildmed-hub-worker: 1`, and it never sends 429. A 429 without that header is Cloudflare's daily quota error 1027, which the engine treats as "paused until 00:00 UTC". Range requests are served (206) for resumable downloads. Made by the Worker lane, for the chief of staff to confirm. |
| Worker deploy | **Not yet** (owner, 2026-12-18). The download Worker (PR #43) stays undeployed until the engine can download from it, for the tracer bullet (#19). Then the owner is asked again. |

## 2026-12-18 (ADR 0004 round 3 findings, #40; made by the ADR lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Reset permissions | **The default Library only.** The elevated `--reset-permissions <ProductId>` builds its one target from `FOLDERID_ProgramFiles` and the product ID, re-ACLs directories only and deletes files with the wrong ACL (Repair restores them), so a hard link can't redirect a DACL write. It is the only command exempt from the refusal to run elevated. A trusted registration for custom Libraries is #46. |
| Custom install folder | **A static DACL check over every untrusted principal** (anyone but SYSTEM, Administrators and TrustedInstaller) replaces the one-token access check, for #34. Until #34 the installer accepts only a folder directly inside Program Files (PR #39). |
| Launch authorisation | **The newest local root decides** whether an epoch and key may launch; a build's own root chain is only chain links. Roots list every epoch ever authorised, with a status that only moves forward (ADR 0003). |
| Setup and ACLs | **Setup never re-applies ACLs by name** (no `icacls`, `SetNamedSecurityInfo` or `SetSecurityInfo`): existing folders are rewritten only through their own handle. **Setup, not Reset permissions, repairs `state\`**, and the `--reset-permissions --machine-folders` mode was dropped (council round 1 on PR #47). |
| Existing install folder | **Refused unless it already gives untrusted principals at most read and execute**; only then does setup write its final descriptor through the handle (council round 2 on PR #47). PR #39's code applies this under #45. **Update 2026-12-20:** PR #125 applies this (#45), with the descriptor enforced on every install and update (ADR 0004). |

## 2026-12-19 (setup ACLs, #34; made by the setup-ACL lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| How setup makes native calls | **Through NSIS's `System::Call`, with no plugin** (#49, finding 1). `machine-folders.nsh` wraps `NtCreateFile` (relative to a parent handle, `OBJ_DONT_REPARSE`), `NtSetSecurityObject` and `FileDispositionInfoEx` in a few small functions, and the folder tests exercise each one, unelevated and elevated. A first-party Rust plugin stays an option if the installer's native code grows. |
| Custom install folders | **Still only a folder of its own directly inside Program Files** (orchestrator, 2026-12-19). #34 builds the machine-wide folders and checks the install folder by handle, but doesn't lift the limit; the parent ACL checks of ADR 0004's "Custom install folder" come with that later change. The install folder also may not be `%ProgramFiles%\BuildMed\`, inside it or above it. |
| Uninstall and `trust\` | **The uninstaller removes `trust\` on a real uninstall** (ADR 0004, "Uninstall"), non-recursively, so it only goes once it's empty; `trust\` stays empty until #8 writes the anchor. `state\`, the Library and the parents stay until #23's "Also remove installed BuildMed products". Never in update mode. |
| `state\` repair while a hub runs | **Setup checks Restart Manager for the hub's exe in any session**, after the template's running-app check, and repairs `state\index\` and `state\locks\` only if none is found. A hub started between that check and the repair can keep a file open; setup lists it and carries on (#49, finding 3, residual). |
| Creating folders | **`NtCreateFile(FILE_CREATE)` relative to the parent's handle**, with the final descriptor in `OBJECT_ATTRIBUTES`, instead of the `CreateDirectoryW` the ADR names: same descriptor-at-creation guarantee, and no path is resolved by name (council round 1 on PR #51). |
| Setup's folder handles | **Only rights Windows doesn't check sharing for** (`READ_CONTROL`, `WRITE_DAC`, `WRITE_OWNER`, `FILE_READ_ATTRIBUTES`, `SYNCHRONIZE`), so a user holding a machine folder open can't stop setup or a self-update. Such handles don't block a rename; the checked ACLs (no `DELETE` or `FILE_DELETE_CHILD` for untrusted principals on any managed folder or parent) do. Listing a protected folder can still be blocked by a no-share handle, and setup then stops and says so (council round 2 on PR #51; residual in the follow-up ticket). |

## 2026-12-19 (engine trust, #8; made by the engine trust lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Signature algorithm | **Pre-hashed Ed25519 minisign only** (`ED`). Legacy unhashed Ed25519 and SLH-DSA, the default in current minisign and rsign2, are refused. The purpose is the signed trusted comment (`buildmed-hub/<root\|key-auth\|release>/1`). ADR 0005. |
| Trust formats | Root metadata, key authorisations, evidence and the three trust state files (embedded, anchor, checkpoint) are set in **ADR 0005**, accepted by the orchestrator on 2026-12-19 after the council on PR #55 (GPT-6.3 Astra, the different-family second opinion, and Claude Opus 5.5 both 9/10; Antigravity had no quota). Root epochs bind the full release key, not only its ID. Each state source is one JSON file, so the checkpoint is replaced atomically. |
| Stricter readings | Every root a local source holds must verify, a corrupt checkpoint is an error rather than a reset, two validly signed roots for one version stop everything, and learnt roots are saved before a release or launch is judged (ADR 0005, "Stricter readings taken"). |
| `minisign-verify` | **Ships** (MIT), as ADR 0002 planned. `blake3` moves from a dev-dependency to a normal one (Apache-2.0 option). Test-only: `ed25519-compact` (MIT) and `blake2` (MIT or Apache-2.0) sign at run time from labels, so no key is stored. |

## 2026-12-19 (Hub Test App, #9; made by the test-app lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Where it lives | **`apps/hub-test-app`**, a workspace member under `apps/`, because the licence gate checks every member there (`docs/dependencies.md`). It ships to testers on its own, so it names its product in `[package.metadata.buildmed]`, and `scripts/licences.py` writes `apps/hub-test-app/THIRD-PARTY-NOTICES.txt` beside the launcher's. The launcher's executable can't opt out, and a product notices file no member produces fails the check. |
| What it is | **A std-only Rust executable** with no third-party crates. On Windows it shows its version, its greeting and its `data\` file list in a `MessageBoxW` (user32, called directly), with no console; elsewhere it prints them. A missing or malformed file, or a box that can't be shown, exits with code 1. It links the VC runtime statically through the build-only `static_vcruntime`, as the launcher does through `tauri-build`, so it runs on a clean Windows PC (council round 1 on PR #57). |
| Two versions | **The executable is the same in both**; the versions differ in the data beside it, from `apps/hub-test-app/builds/v1` and `v2`: `version.txt` and `data/greeting.txt` change, `data/unchanged.txt` stays, `data/removed-in-v2.txt` is dropped and `data/added-in-v2.txt` is added. `scripts/stage-test-app.sh` assembles a build folder (the executable, one version's files and the notices) for the publish tool (#16). Git keeps these files' bytes exact (`.gitattributes`). |
| Launch path (#50) | **The stricter reading:** the executable sits at the build root, takes no arguments, and finds its files next to its own executable rather than through the working directory. So it works whether the descriptor names the build root as the working directory (ADR 0004) or names none. No `size-only` file: ADR 0002 limits the flag to media and IoStore files, which the test app doesn't need. |

## 2026-12-19 (Run the hub unelevated, #37)

| Topic | Decision |
|---|---|
| Hub relaunch after setup | **Setup starts the hub with a first-party launch, not `nsis_tauri_utils::RunAsUser`** (Windows lane, 2026-12-19, from the council on PR #58: GPT-6.3 Astra's blocker, also raised by Claude Opus 5.5). The plugin (0.6.1) retries through `ShellExecuteW`, elevated, when `CreateProcessWithTokenW` fails with `ERROR_ELEVATION_REQUIRED`, and treats a failed query of setup's own token as unelevated, so setup couldn't promise never to start the hub elevated. `run-as-user.nsh` uses the sequence ADR 0004 already gave the uninstall cleanup, through NSIS's `System` plugin (zlib), so nothing new ships; any failed step shows the Start-menu message. ADR 0004's "The hub runs unelevated" is amended to match. |

## 2026-12-19 (engine download, #11; made by the engine download lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Object keys | **`descriptors/<BLAKE3>`** for build descriptors and **`chunks/<BLAKE3>`** for chunks, each the lowercase hex of the stored object's digest (for a chunk, its decoded digest, as ADR 0002 keys them). No fan-out prefix: R2 doesn't need one. The publisher (#10, #16) writes these keys, and a local source folder uses the same layout. Evidence keys (release records, roots) are left to #10 and #19; `ObjectKey::parse` takes any key in the Worker's format. |
| Staging layout | **`<staging>\<descriptor BLAKE3>\`** holds `descriptor.json`, `objects\` (partly fetched objects, to resume with a range), `parts\<n>` (file *n* while it is assembled) and `build\` (finished files at their paths). It is keyed by the descriptor's digest rather than the build ID, so two descriptors can never share a folder. The files on disk are the resume journal: every run re-hashes what is there and keeps only what matches, since the Library is writable by any local user. |
| Stricter readings | **Window bound:** a zstd frame whose header asks for more than a 4 MiB window (the largest chunk) is refused before decoding, even though one-shot decoding wouldn't use it. Only one frame per chunk and no dictionary; if the frame declares a content size it must equal the signed length, and a frame that declares none is still bounded by an output buffer of exactly the signed length. **An object longer than signed** counts as a bad object (refetched, then `Corrupt`), not as an outage. **Links:** a link or reparse point at the staging folders is refused; one inside `build\` is removed, never written through. **Unmarked replies:** any reply without `buildmed-hub-worker: 1` is never used (the bytes already held are kept); **plain HTTP** only to a literal loopback IP, never a name like `localhost`; a 429 with the marker is retried, not treated as the quota. |
| Nothing written through | **Staging never writes to a file an earlier run left:** any of them may be a hard link to an installed build's file. Each unfinished file is assembled in a new part file; verified pieces of the old part (or of a finished file that no longer checks out, by content or Unix mode) are copied in, then the old name is removed. |
| Cancelling | **A `Cancel` token in `Options`:** fetches and backoff waits stop at once, file work in progress finishes, and `stage` returns `Cancelled` only when nothing is left writing to staging; a failing job stops the others the same way. Dropping the future may leave one blocking file operation finishing, so #12's per-product lock should be released only after `stage` returns. |
| Daily quota | **Ends the run** with `DownloadError::DailyQuota { resume_at }` (and an `Event::Paused`) rather than sleeping until midnight inside the engine; the caller runs `stage` again after `resume_at`, and the download resumes from staging. `resume_at` is 00:01 UTC: the next one, or today's when the 429 comes in the first minute after midnight (the reset lagging). |
| TLS | **rustls on the `ring` provider with `rustls-platform-verifier`** (the OS certificate store), through reqwest 0.13 with `rustls-no-provider`; no `webpki-roots`, no aws-lc. rustls 0.23.48 deprecates ring's provider for lacking post-quantum key exchange. aws-lc-rs has it and its licences are now all on the list, but it is a large C build; moving to it is a follow-up. Integrity never rests on TLS (ADR 0003). The HTTP crates aren't built for wasm, so `webpki-root-certs` (CDLA) stays out of every graph that ships. |
| Dependencies | **Ship:** `reqwest` (MIT or Apache-2.0), `rustls` (Apache-2.0, ISC or MIT), `rustls-platform-verifier` (MIT or Apache-2.0), `ring` (Apache-2.0 and ISC), `tokio` (MIT), `url` (MIT or Apache-2.0), `zstd` / `zstd-safe` (BSD-3-Clause) and `zstd-sys` (BSD-3-Clause and BSD-2-Clause), as ADR 0002 planned; zstd without its legacy formats. Their notices join `licenses/THIRD-PARTY-NOTICES.txt` when the launcher links the engine (#18). |

## 2026-12-19 (hub-publish, #10; made by the publish lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Where it lives | **`tools/hub-publish`**, a workspace member that never ships (`docs/dependencies.md`). It still keeps to the shipping licence list: `fastcdc`, `minisign`, `ed25519-compact` and `ct-codecs` (MIT), `blake2`, `zeroize` and minisign's `scrypt` family (MIT or Apache-2.0), `rpassword` (Apache-2.0), and `zstd` (BSD-3-Clause; `zstd-sys` also BSD-2-Clause). It reuses the engine's parsers and signature check, so it writes nothing the engine would refuse. |
| Output folder | **The engine's object keys**, so a folder can serve as a download source as it is: `chunks/<decoded BLAKE3>`, `descriptors/<BLAKE3>`, and the evidence keys left to #10: `releases/<product>/<channel>/<os>-<arch>/release.json` and `release.sig`, the names a build's `.hub\` uses (ADR 0004), plus every record published under `history/<epoch>-<sequence>.json` and `.sig`. Chunks, descriptors and history files are written to a temporary file and linked into place, never overwritten; a chunk already stored keeps its encoding once the engine's own staging check (`download::decode_chunk`, made public for this) accepts it (ADR 0002). The current record and signature are the only files replaced, by one publisher per track at a time (a `.publish.lock` file). Positions come from `history/`, so a new record needs a higher (epoch, sequence) than any ever published there, and a position already taken accepts only the same record again. A pair left half-replaced is repaired forward, to the higher of the two releases it mixes, never back. The key file may not be inside the build or the output, nor copied or linked into the build (checked by its bytes); the output may not overlap the build, be inside a Git working tree, or have linked object folders (council rounds 1 and 2). Objects are linked into place, so the output folder needs a file system with hard links (NTFS, APFS, ext4; not FAT or exFAT). Roots and key authorisations are published with the keys (#17). |
| Deterministic signatures | **Ed25519 as RFC 8032 defines it, with no added noise.** `minisign` 0.11's signer mixes random noise into each signature, so two publishes would differ in `release.sig` and the "identical output" criterion couldn't hold. `minisign` only reads and decrypts the password-protected key file; `ed25519-compact` signs the pre-hashed (`ED`) block, and minisign and the engine both verify it in the tests. |
| Release key handling | **A password-protected minisign Ed25519 key file, outside any Git working tree** (the tool refuses a key file with a `.git` folder above it, an empty password, and unencrypted or SLH-DSA keys). The password is asked for on the terminal; neither it nor the key is printed, logged or put in an error. Tests make throwaway keys at run time. The real key is #17's, with the owner. |
| When compression is worth it | **zstd only if it saves at least 1/32 of the chunk** (about 3%, rounded up); otherwise raw. One frame, level 3, window at most 4 MiB, content size declared, no dictionary or checksum. |
| Reproducibility | **The issue time is an input** (`--issued-at`, defaulting to now), files are listed in byte order of their descriptor paths, and only the entry point is marked executable, so the output doesn't depend on the clock, the OS's folder order or its file modes. |
| End-to-end test | **On the engine's own staging** (PR #60 landed during review): the test publishes both test-app versions, `Trust::accept` takes each record (#8), and `download::stage(FolderSource::new(out), …)` stages each from the output folder; the staged files match the input byte for byte. |

## 2026-12-19 (engine activation and the Hub index, #12; made by the engine activation lane, confirmed by the chief of staff, 2026-12-19)

| Topic | Decision |
|---|---|
| File access | **One seam, `install::fs::Fs`, for every Library and `state\` operation,** each naming its target by an open folder handle and one name. On Windows: the volume root by name (local disk volumes only: `QueryDosDeviceW` must give `\Device\HarddiskVolume…`, so UNC, `subst` and RAM drives are refused), then `NtCreateFile` relative to the parent with `OBJ_DONT_REPARSE` and `FILE_OPEN_REPARSE_POINT`, and the handle's attributes checked; links through `FileLinkInformation`, renames through `FileRenameInfoEx` (replace, POSIX semantics), deletion through `FileDispositionInfoEx` (POSIX semantics), all on handles. On Unix (development only): `openat` with `O_NOFOLLOW`. Tests wrap the real one to inject failures. #11's staging still works by path; moving it onto the seam is a follow-up. |
| Activation | **`builds\~<buildId>\` is filled, renamed to `builds\<buildId>\`, then `receipt.json` is replaced by renaming a flushed new file over it**; that rename is the commit. `~` is outside the build ID alphabet, so a pending folder never names a build. Each file comes from the first source that works: a hard link to the previous build's file (hashed before it is linked, so a wrong link to a file a running product holds never has to be removed), a hard link to the staged file, a move of the staged file, then a copy from either. Every placed file is hashed again where it lands, and a copy is hashed as it is written. A failure before the commit removes the pending folder and leaves the old build active. Re-activating the active build is refused (repair is #21). |
| Stricter readings | **Staging is re-hashed, not trusted** (#11's `StagedBuild` says the activator checks again; the Library is user-writable). **The space check** runs before anything is written (the evidence and receipt) and again before every copy, each time keeping 64 MiB free. **A link in a source** (the previous build or staging) means that source isn't used; **a link where the engine writes** (the Library path, the product folder, `builds\`) refuses the operation. **The engine never creates `state\`, `state\index\` or `state\locks\`**: setup makes them with their ACLs, and a missing one says to run setup again. **A lock file with more than one hard link** is refused. **Collecting old builds needs a readable receipt**, so the active build is never removed by mistake, and names are compared without case, as NTFS does. |
| Old builds | **Kept while the product runs from them; removed after the commit otherwise.** Which builds are running is an input (`running: &[BuildId]`), which #13 provides; `collect_old_builds` runs again when the product exits. If Windows refuses to delete a file in use, removal stops there and the rest of that build stays (`KeptBecause::Failed`) until the next collection; what was removed before it stays removed, so the running input from #13 is what keeps a running build whole. |
| Locks | **`state\locks\product-<id>.lock`** per product, taken with `File::try_lock` (`LockFileEx` on Windows, `flock` on Unix) and held from before `stage` until activation returns (#11's advice); a held lock is `Busy` at once. **`state\locks\index.lock`** guards the index, waited on for up to 10 s. Lock files are never deleted. |
| Receipt | **`receipt.json`, schema 1:** `product`, `path` (the product folder's path from `GetFinalPathNameByHandleW`), `volume` (the NTFS volume serial number, 16 hex digits), `build` and `descriptor` (BLAKE3). Unknown fields are refused. It stays untrusted: launching checks the build's `.hub\` evidence. |
| Hub index | **`state\index\index.json`, schema 1:** `libraries` (canonical paths) and `products` (`product`, `library`, `build`, `volume`), one entry per product. Missing, a link, too large or unparseable means lost (a read error is reported, not taken as a loss): it is rebuilt from the receipts in the known Libraries (the ones the hub passes in, plus any the old index listed), skipping, and reporting, links, folders without a valid receipt, receipts for another product, and receipts whose path or volume isn't where they were found. |
| Dependencies | **No new crates.** `libc` (MIT or Apache-2.0) on Unix and `windows-sys` 0.61.2 (MIT or Apache-2.0) on Windows become direct dependencies of `hub-engine`; both were already in `Cargo.lock` and already ship with the launcher through Tauri, so the notices don't change. |

## 2026-12-19 (tester key store, #14; made by the tester-key lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Key format | **Settled: `bmhub_tk_` plus 43 base64url characters**, the Worker's format (2026-12-18, "Tester key storage"). The guard's existing pattern (`bmhub_tk_` and 16 or more such characters) already blocks one from commits, so it is unchanged. |
| Where it lives | **A generic credential in the user's Windows Credential Manager**, named `org.buildmed.hub/tester-key`, holding the key as UTF-8, persisted `CRED_PERSIST_LOCAL_MACHINE` (this PC only, it doesn't roam). Per user by construction, and saving it needs no administrator rights. Called through `windows-sys` (`CredWriteW`, `CredReadW`, `CredDeleteW`), which already ships, so no credential crate was added. |
| The seam | **`hub_engine::tester_key::KeyStore`**, with `MemoryStore` for tests on every OS. macOS and Linux have no store yet: `os_store()` answers "unsupported" there, and the UI says so. The Keychain and the Secret Service go behind the same trait when those OSes are in scope. |
| What the webview gets | **Three commands: `tester_key_status`, `tester_key_set` (which also replaces) and `tester_key_remove`.** Each answers only whether a key is set now, or a fixed `{kind, message}` error that never holds the key. They are declared in `build.rs`'s app manifest and allowed only to the main window. |
| Paste | **The pasted text goes straight to the engine; the field never shows it**, and it is cleared after any submit. Surrounding whitespace from a copy is ignored; anything else malformed is refused with a message that says what a key looks like, and changes nothing. |
| "The webview never holds the key" | **Read as: the webview never keeps the key and never gets it back.** A paste (or a typed key, until Save) does pass through the webview once, as the clipboard event's text and the IPC call that hands it to the engine; nothing there stores it, and no command returns it (Opus review on PR #67, finding 2). The stricter reading, a native "Paste key" button whose command reads the clipboard in Rust with no typed path, was considered and not taken: typing or pasting a key needs this path, and typed input is worth keeping. Confirmed by the chief of staff, 2026-12-19. |
| Wiping | **Windows' copy of the credential is wiped before `CredFree`**, as Microsoft advises. The engine's own `String`s aren't zeroed: that would need a crate (`zeroize`), and the key sits in plain memory in the request path anyway. |
| Test seams in the API | **`MemoryStore` is public** (the launcher's tests use it), and **`TesterKey` compares with `==`** for tests. The comparison is not constant-time; no attacker can time it, since keys are checked in the Worker. |
| A damaged credential | **Reads as "damaged", never as "no key"**, and the UI offers Remove, so a stray value under the hub's name can't silently pass for an unset key. |
| Logging | **The engine logs through `log`** (already in the shipped graph): "saved" and "removed", never the key. A test captures every log line while every operation and failure runs, and fails on any 12-character run of the key. |
| The launcher links the engine | **From this PR, not #18**: the commands need it, so the engine's shipped crates (reqwest, rustls, ring and the rest, all already approved in "engine download, #11") join `licenses/THIRD-PARTY-NOTICES.txt` now. |

## 2026-12-19 (notices and test-app follow-ups, #59; made by the notices and test-app lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Rust standard library notices | **One generated file, `licenses/rust-std.txt`, copied into every notices file** by `licences.py notices`. `licences.py rust-std` writes it from the local toolchain: the in-tree files and their licences from `COPYRIGHT-library.html`; the crates std is built from, by running `cargo tree -p std` on `rust-src`'s library workspace for every `deny.toml` target with the features dist builds use (`backtrace,panic-unwind,compiler-builtins-c`), a superset of what any one target links; each third-party crate's licence files from its exact vendored source in `rust-src` (`COPYRIGHT-library.html`'s own crate list is the Windows host's and misses `addr2line`, `object`, `miniz_oxide` and `adler2`, which the macOS and Linux std use); and `compiler_builtins`' `LICENSE.txt`, which covers LLVM's compiler-rt. |
| When it goes stale | **The file names its toolchain and `deny.toml`'s targets, and carries a SHA-256 digest of itself.** `licences.py check` fails if it is missing or its digest is wrong (a hand edit, a damaged or truncated file), and warns when the toolchain or targets differ from the local ones; `check --release` refuses that and also regenerates the file and compares. CI's licences job adds `rust-src` and `rust-docs` and runs `licences.py rust-std --check`: on the toolchain the file names it must match byte for byte; on another it warns. Pinning the toolchain is left to a follow-up. |
| libm | **`compiler_builtins` compiles the libm crate's math code in by path**, so libm isn't in the graph; its `LICENSE.txt` (musl, Sun, Arm and other copyrights) goes into the `compiler_builtins` section beside compiler-builtins' own (council round 1, seats 1 and 2). |
| Machine-readable test app | **`--print-version` (the version alone) and `--print` (the box's text) write to stdout and exit 0, with no dialog**; both check the whole build first, and a broken build writes to stderr and exits 1; an unknown argument exits 2. No console is attached on Windows: callers capture stdout through a pipe or a file, which is how #19's checks run. |
| DPI awareness | **`apps/hub-test-app/app.manifest`, embedded by MSVC's linker** (`/MANIFEST:EMBED /MANIFESTINPUT`, `/MANIFESTUAC:NO`) from `build.rs`, for the app's executable (and, harmlessly, the unit-test build of `main.rs`): per-monitor V2 DPI awareness, Common Controls 6, Windows 10 and 11 compatibility and `asInvoker`. No resource compiler and no new crate. |
| Repeatable test-app builds | **`/Brepro`** keeps timestamps out of the executable, so rebuilding the same source in the same folder gives the same bytes (checked locally: two rebuilds, one SHA-256). The data files were already byte-exact (`.gitattributes`). |
| Licence script | **Each of the two `cargo metadata` calls (`--no-deps` and full) and each member's `cargo tree` run once per invocation** (cached), shared by the gate and every notices file. |

## 2026-12-19 (engine launch, #13; made by the engine launch lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Order of checks | **`Launcher::launch` reads local state only** (the receipt, the build's `.hub\` evidence, the trust store), so it never needs the network: elevation check, the product's lock, the receipt, `builds\<id>\` opened through the `Fs` seam, `.hub\` read, `Trust::authorise_launch`, the signed record checked against the receipt (product, build, descriptor) and this OS and architecture, the receipt's path and volume checked against the folder it was read from (a copied or moved product is refused, as the index rebuild does), the build tree listed, the entry executable pinned and hashed, then the process started and the build counted as running before the lock is released. |
| Working directory (#50's question) | **The descriptor's folder, or the build root when it names none**, opened and pinned folder by folder from the build's handle (no folder on the way can be renamed until `CreateProcessW` has returned; after that, ADR 0004's residual risk applies), so it resolves inside `builds\<id>\` when the product starts; ADR 0004's "DLL search" is amended to match. ADR 0004's "DLL search" wants no Library folder outside the build in the product's search path; any folder inside the build is covered by the same signed descriptor, so honouring ADR 0002's field doesn't weaken that. |
| Stricter readings | **`.hub\` holds exactly** `release.json`, `release.sig`, `descriptor.json`, `key-auth.json`, `key-auth.sig` and `roots\<n>.json`/`.sig` for `n` from 1 with no gap, each within its parser's size limit; anything else is refused. If any evidence is unreadable, the readable roots `1..k` are still learnt (`Trust::learn_roots`; a malformed later root keeps the ones before it) before the launch is refused. **The whole build tree is listed** (ADR 0004 step 2): an entry the descriptor doesn't name, a link, or a missing file blocks the launch; only folders the descriptor names are entered, and a name that isn't valid Unicode fails the listing (`Fs::list_strict`). **A build for another OS or architecture** is refused, though its record is validly signed. **On Windows the entry point must be an `.exe`**: `CreateProcessW` runs `.bat` and `.cmd` through `cmd.exe`, which parses arguments by other rules. **Root on macOS and Linux** reads as elevated. |
| Integrity before launch | **#13 hashes the entry executable only**, through a pinned handle (`Fs::open_pinned`: shares read only, so nobody can write, rename or delete it, nor rename a folder above it, until the process has started). Hashing every other file (ADR 0004 step 3) is #35's, in `launch::verify_files`. |
| Elevation | **The engine checks the token itself** with ADR 0004's table (`hub_engine::elevation`, the same table as #37's startup check): `Full` or a failed query refuses; `Default` (UAC off, the built-in Administrator) launches, as the hub carries on there. The hub links the engine since #14, so its startup check can move onto this copy (follow-up). |
| Starting the process (Windows) | **`CreateProcessW` directly**: the pinned executable's absolute path as the application name, the command line quoted by `CommandLineToArgvW`'s rules, the working directory, the hub's environment with `PATH` cleaned (every Library, from `Machine::libraries` and the index, dropped; if the index can't be read, the product gets no `PATH` at all; and so is any entry whose spelling could hide where it leads: relative, `.` or `..`, not a plain `C:\…` path, an 8.3 `~` name, or a name ending in a dot or space), no inherited handles. Paths go in their plain `C:\…` form within `MAX_PATH`, and one with any component ending in a dot or space is refused, since Win32 would drop it. Unreal parses its command line itself (`\"` isn't an escape there), so MedSim's arguments should hold no `"` and end in no `\`. The process starts **suspended, joins a job object of its own, then resumes**, so everything it starts (an Unreal stub's real game, a crash reporter) is counted; no breakaway is allowed, and the job doesn't kill the product when the hub exits. |
| Running builds | **`RunningBuilds`, in the hub's memory**: a build counts as running while its job (on Unix, its process group) has a process. Callers pass `RunningBuilds::builds(&lock)`, read under the product's lock, to `activate` and `collect_old_builds`; a build stops counting only once its exit is confirmed (a dropped `Launched` hands the wait to a thread, and a failed wait keeps it counted); `Launcher::collect_after_exit` collects once the product has exited. Launching holds the product's lock while it checks, so **Play during an update or repair is `Busy`**. A product another Windows user started, or one started before the hub restarted, isn't known yet (#69). |
| Dependencies | **No new crates.** `windows-sys` gains the `Win32_System_JobObjects` and `Win32_System_Threading` features. |

## 2026-12-19 (install, progress and Play, #18; made by the UI lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Where products come from | **A configured source.** Release builds have none yet: the real keys are #17, the Windows trust store #54 and the Worker address #19, so the UI says "Product downloads aren't set up in this build of BuildMed Hub yet" and nothing installs. **Debug builds** read a development config (`--dev-config <file>` or `BUILDMED_HUB_DEV_CONFIG`) naming the source (a folder of `hub-publish` output, or a Worker origin), the embedded trust values, a trust folder, and optionally a test Library and `state\`. Release builds ignore it, so no one can point a shipped hub at a self-signed source. Its paths must be full paths and are used as given, never resolved; missing folders are created one at a time through the engine's `Fs` seam, so a junction on the way is refused (council round 2). **Update 2026-12-20:** #17, #54 (PR #124) and #19 are done; release builds now name the Worker through `BUILDMED_HUB_WORKER_URL`. |
| Evidence object keys | **`roots/<n>.json`/`.sig` and `releases/<product>/<channel>/<os>-<arch>/key-auth.json`/`.sig`**, beside `hub-publish`'s `release.json`/`.sig`, mirroring a build's `.hub\` folder (`hub_engine::download::fetch_evidence`). Provisional until #16 and #17 settle where the real roots and authorisations are uploaded. `hub_publish::dev` (and `cargo run -p hub-publish --example dev-source`) writes them with throwaway keys made in memory and never saved. |
| The webview's share | **The webview gets state, never work or secrets.** Tauri commands (`library_products`, `install_offer`, `install_start`, `install_pause`, `install_cancel`, `product_play`) drive the engine; every change goes out as one `ProductView` on the `hub://product` event, with progress from the engine's coalesced events (at most every 250 ms). A Worker source reads the tester key from Credential Manager in Rust; a test checks no view or offer carries it. |
| "Install to" | **The dialog shows the product folder, the download size (each distinct chunk once, as stored), the installed size, free space, the version and the auto-update choice**, after the release's evidence passed `Trust::accept` and the descriptor matched the record. Opening the dialog therefore raises the user's floor to that release, as installing it would; Install checks the release again rather than reusing the dialog's copy. Install is disabled when free space doesn't cover the installed size, the download and the engine's 64 MiB reserve. **Change** takes a typed Library path, checked as text and never resolved (a full path on a drive, no `.` or `..` components, not inside the hub's own `state\` or trust folder, a product folder or another Library, compared without case); its nearest existing folder is opened through the engine's `Fs` seam from the volume root, so a junction anywhere on the way is refused before anything is fetched, and missing folders are created one at a time relative to their parent's handle. A folder picker would need a new crate (`tauri-plugin-dialog`), left for #36. Custom Libraries are remembered in the per-user `settings.json` and passed to `Machine` as known Libraries. |
| Auto-update choice | **Stored per product in `%LOCALAPPDATA%\org.buildmed.hub\settings.json`**, on by default; #20 acts on it. |
| Pause and Cancel | **Pause cancels the engine's download and keeps staging**; Resume stages again and keeps what matches. **Cancel asks once more, then discards staging** through the `Fs` seam (`Machine::discard_staging`, new), so nothing is deleted by path in the user-writable Library; a stopped download's Library and staging folders are remembered until Cancel discards them (the Library even before any staging exists, so Resume and the quota timer go back to the player's choice), and a failed discard says so and can be retried. **A stop that arrives while staging finishes still wins**: the hub checks it under its lock before activation, and from then on Pause and Cancel are refused (activation is short and can't stop halfway). |
| Daily quota (#42) | **A 1027 pause shows "Today's download limit is used up. The download resumes at <local time> (00:01 UTC) by itself."**, keeps Resume and Cancel, and resumes on its own at `resume_at` unless the player resumed, cancelled or restarted first. |
| Errors | **Each failure maps to a kind and a sentence** (`no_key`, `key_revoked`, `offline`, `quota` (with its resume time), `disk_full`, `verification`, `not_found`, `busy`, `folder`, `setup`, `unavailable`, `other`), with the engine's own text under "Details". `no_key` and `key_revoked` offer "Open Settings", which opens Account. The Worker's 502 `storage_unavailable` and an unreachable source read as offline once the retries are spent. |
| Dependencies | **No new shipped crates.** The launcher now depends directly on `serde_json` and `tokio` (both already shipped through the engine); `windows-sys` gains `Win32_UI_Shell` and `Win32_System_Com` for `SHGetKnownFolderPath`; `web-sys` gains `History`, `Location` and `UrlSearchParams`. `hub-publish` is a dev-dependency of the launcher's tests only. |
| Demo data | **In a plain browser (`trunk serve`) the page shows fixtures** behind a "Demo data / Worst case" switcher with every state (`?data=worst&state=quota`), for break-ui and screenshots. It never renders inside the app. |
| Trust state | **Evidence that can't all be fetched still teaches its roots** (`fetch_evidence` returns them with the error and the hub calls `Trust::learn_roots`), so a downloaded revocation isn't forgotten; a root whose JSON exists without its signature is an error, not the end of the history. The hub serialises its own trust-state writes; the dev store writes each checkpoint through a temporary file of its own. |
| Concurrency | **An install run keeps the product until its outcome is published**, and publishes only if it still owns the product (a generation number); a quota timer claims its resume under the same lock that checks the pause is still its own. **Play refuses while a launch or run is under way**, and Running ends only once the engine no longer counts the build as running. |

## 2026-12-19 (launch integrity, #35; made by the launch-integrity lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| What is hashed | **ADR 0004 wins over #35's body**, which predates PR #47: before every launch, **every file the descriptor lists** has its length and Unix mode checked and is fully hashed (BLAKE3), except files marked `size-only`, which get the length and mode check only. The issue's "loadable files hashed, content size-checked" split no longer applies. The descriptor's parser already enforces ADR 0002's closed `size-only` list. |
| Pins | **Corrected 2026-12-20 (#127):** on Windows, checked files stay pinned through process startup, including `ResumeThread`, so a conflicting open during startup can still fail; once spawn returns, file pins are released. The build root and every descriptor subfolder stay pinned (sharing read and write, not delete) until the whole job exits. If the background waiter can't confirm exit, the hub keeps the pins and the running count until it exits. On Unix a pin holds nothing: each file is closed once checked, so a build of thousands of files stays inside the descriptor limit (256 for macOS apps). |
| A file planted while hashing | **Corrected 2026-12-20 (#127):** after hashing, the engine lists the build tree again, including the names and entry types in `.hub\` and `.hub\roots\`, and refuses missing or unexpected entries, without reading the evidence contents again. A file added after the second listing is ADR 0004's residual risk. |
| Which error | **Among the file checks (after evidence, authorisation and the first tree listing), the entry executable is checked first, then the first failure among the other files in the descriptor's order** is reported: after a failure, files after it in that order are skipped (a read in progress stops at its next 1 MiB), files before it are still checked. |
| Unix mode | **A non-executable file must be exactly `0o644`** and an executable one `0o755`, the modes install writes, as #13 already required of the entry executable. |
| Parallel hashing | **Up to 8 readers** (`std::thread::scope`, no new crate), largest files first, each reading 1 MiB at a time; a reader thread the OS can't start means fewer readers, not a failure. On the Linux PC (8 cores, VM disk), a synthetic 4.07 GiB build of 4,037 files, page cache dropped: 3.90 s with 1 reader, 1.15 s with 8 (3.53 GiB/s). The whole launch path (entry, parallel pass, both listings) took 0.93 s cold and 0.34 s warm. A first run gave different cold numbers (0.72 s with 8 readers), so treat them as rough; the VM's host may cache the disk. A single multi-GB file is hashed by one reader, Windows (NTFS and Defender) isn't measured, and 8 readers may thrash a hard disk: follow-ups. |
| "Needs repair" | **`LaunchError::needs_repair()`** tells the UI to offer Repair rather than Play: a changed, missing or extra file, a link inside the build, damaged evidence or evidence the trust rules refuse (a revoked epoch included), a damaged or mismatched receipt, or a moved product. It is false when the build isn't at fault: elevation, `Busy`, the hub's own trust state (`TrustError::Store`, `CheckpointLimit`, a root conflict, or a document from the embedded roots, anchor or checkpoint), `state\`, a link at the Library, the product folder or `receipt.json`, or a Library or product folder that can't be opened (new `LaunchError::Unreachable`; a Library already missing, such as an unplugged drive, fails reading the receipt as `LaunchError::Install`, also not repairable), another platform, and I/O or start failures. **Corrected 2026-12-20 (#127):** an already missing Library or a disconnected drive now returns `LaunchError::LibraryMissing` before the receipt is read; other unsafe or unreachable Library and product paths return `Unreachable`; a sharing conflict in the build returns `InUse`. None of them asks for Repair. |
| Product lock on Unix | **`Machine::lock` retries for up to 500 ms on Unix** before `Busy`. A process another thread is starting holds a copy of every open lock file between `fork` and `exec`, so a lock just released could look held: this made two #13 launch tests fail about once in 20 runs (they got `Busy`). Windows starts processes without inheriting handles, so it still fails at once. |
| DLL search | **No change to the child's environment beyond #13's.** ADR 0004 asks the hub to load no DLL from the Library and the product to call `SetDefaultDllDirectories` itself (MedSim's launch contract); it asks nothing of the child's creation flags. A loader mitigation such as `PreferSystem32` could break products that ship their own copy of a system DLL, so it isn't set. Every folder the child searches by default (the build, its working directory) is covered by the signed descriptor, the extra-file rule and the pins, and `PATH` has no Library folder. |
| Weekly verify | **Not built here.** ADR 0004 hashes `size-only` files in full on repair (#21), after updates (#20) and in a weekly background verify, which had no ticket: #78. |
| Dependencies | **No new crates.** |

## 2026-12-19 (toolchain runtime code that ships, #59; the owner's decisions on PR #72's proposal)

| Topic | Decision |
|---|---|
| The Rust standard library | **Approved to ship** (proposal part B): the standard library and its built-in crates as the Rust toolchain ships them, including LLVM compiler-rt under Apache-2.0 WITH LLVM-exception in `compiler_builtins`, which isn't on the general list but no Rust toolchain avoids. Their notices come from `licenses/rust-std.txt`. Added to `AGENTS.md` ("Licences") and `docs/dependencies.md`. |
| Microsoft's static VC runtime | **Accepted, keeping static linking and Visual Studio Community** (proposal part A). `libcmt` and `libvcruntime` ship as linker output under the Visual Studio Community licence's Distribution Requirements: significant primary functionality, end-user terms that protect Microsoft's code, and indemnifying Microsoft. No notice is required. A VC runtime security fix means a rebuild and a new release. The static `.lib` files aren't named on Microsoft's Distributable Code list; the owner accepted the rule on Microsoft's deployment and licensing guidance. Added to `AGENTS.md` and `docs/dependencies.md`. |
| End-user terms | **Ticket #73**: a minimal tester-stage EULA in setup, carrying Microsoft's protection clause, with text the owner approves, done before builds go to testers (#19). The full terms wait for the sales model. |
| Release builds | **On GitHub-hosted `windows-latest` runners** (the owner's choice), knowing that the Visual Studio licence's build-device clause (devices you own, hosted on Azure for you, or run by an outsourcer solely for you) may not clearly cover GitHub's shared image with Visual Studio preinstalled. |

## 2026-12-19 (PR review; the owner)

| Topic | Decision |
|---|---|
| Council | **Dropped as the default review** (owner: "You don't need to keep on doing these reviews"; asked which, "The council review"). It runs only when the owner asks. It replaces the 2026-12-18 council rule, the 2-round cap's 2-of-3 rule and "Opus alone for now". |
| PR review | **One read-only reviewer from a different model family than the writer, at high effort**, the rule `AGENTS.md` already gave smaller changes (chief of staff on the details): Astra on Codex Hub; Gemini on Antigravity when Codex Hub is out of usage; when both are out, Opus through OpenCode on Jedi plus the chief of staff's check of the diff, with Astra re-reviewing later. The PR merges at 9/10 or better, or after round 2 once every blocker is fixed and the reviewer has confirmed the fixes; CI green; leftovers in one labelled ticket. |
| Unchanged | Hard-to-reverse decisions (ADRs on the stack, formats, install layout, update signing) still get a second opinion from a different model family before they're recorded. |

## 2026-12-19 (the owner's end goal and the documentation repo)

| Topic | Decision |
|---|---|
| End goal | **Accounts and licences replace pasted tester keys after #19**, and a sign-in is required to open the launcher. The plan (licence model, sign-in, hosting, admin dashboard) is in the private `BuildMed/documentation` repo, `platform/` and records 0020–0039, because this repo is public. Order: finish #19, then the launcher features, then the account pieces built provider-neutral. |
| Documentation | **Big decisions also get a record in the private `BuildMed/documentation` repo**, which explains what was chosen and why. See `AGENTS.md` ("Documentation"). |
| Parallel work | **Up to five code lanes at once, across this repo and `BuildMed/company-portal`** (owner, 2026-12-19: "We need to work on other stuff", asking for the portal to start now alongside Milestone 1, then "feel free to use another codex"). Lanes run on the Linux PC, Jedi or Andor. Writers may be GPT-6.3 Astra or Claude Opus 5.5, and each is reviewed by the other family. The portal is built against local Supabase; nothing real is created until the owner says so. |

## 2026-12-19 (tester end-user licence, #73; the owner)

| Topic | Decision |
|---|---|
| Text | **Approved**: `docs/legal/tester-eula.md`, version `tester-1`, as drafted in PR #86 with the owner's edits below. Any later change to the text needs the owner's approval and a new version, which setup shows again before an update installs. |
| Grantor | **"BuildMed"** (section 1). |
| Governing law | **Left out for now**: no governing-law or courts sentence. A governing-law clause comes with the full sales terms. |
| Contact | **https://github.com/BuildMed/hub/issues**. |
| Liability cap | **USD 5** for direct damages, as Microsoft's terms set. |
| Confidentiality and feedback | **Kept** (sections 6 and 7). |
| Scope | The Hub and pre-release builds installed through it (the Hub Test App now, MedSim later). Prices, sales and accounts wait for the sales model. |
| Silent installs | **A silent setup (`/S`) without the current accepted version stops with exit code 2 before writing anything**, because it can't show the licence (chief of staff's call, approved for the owner on 2026-12-19). Passive setups (`/P`, the updater's) still show the page when the version changed; a silent setup with the current version stored installs as before. |
| Reviews paused | **Reviews are paused for now** (owner, 2026-12-19: "Just keep on doing the work. Don't worry about reviews right now", with Codex Hub out of usage). A PR merges once CI is green and the chief of staff has checked the diff, recorded as `opus-5.5` with a note that it's the chief of staff's check. Each PR merged this way gets a cross-family review later (Astra once Codex Hub is back), with any findings in a ticket. Antigravity isn't used for now (owner: "Don't run anti-gravity"). |

## 2026-12-19 (engine records follow-ups, #50; made by the engine records lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Working directory | **Settled as #13 built it:** the descriptor's `entry.working_directory` if it names one, otherwise the build root, and ADR 0004's "DLL search" is amended to match (engine launch, #13). The folder must be one the descriptor's files imply, spelled exactly as they spell it, so the pinned folder handles #35 opens are the folders the hash check covers. Nothing changes in the code. |
| Empty launch arguments | **Allowed.** `entry.arguments` items may be `""`; they keep the length cap and still refuse control and invisible characters. #13's Windows command line already quotes an empty argument as `""`, which `CommandLineToArgvW` gives back as an empty argument, and on Unix `exec` passes it as it is. Other text fields (the version) still must not be empty. |
| Symlinks | **Not supported until after the beta.** Descriptor schema 1 has no way to carry a link: every entry is a regular file, the publisher refuses a link in the build and the launch check refuses one in the build tree; staging never writes through one, but removes a link it finds inside `build\` and rebuilds that file (engine download, #11). macOS `.app` bundles with versioned frameworks (`Versions/Current`) need them; when macOS is in scope, links come as a new entry kind in a new descriptor schema, with their own path rules (a target inside the build, never through `.hub`). |
| Wire shape | **Pinned for every document the engine reads**: an object is a JSON object and an enum a JSON string. serde's derive would also take a struct from an array of its fields and a unit variant from a map (`{"zstd": null}`), which another implementation wouldn't. The engine reads through a strict wrapper around serde_json's streaming deserializer (`hub_engine::strict`, first-party), so a document is still read in one pass with the derive's unknown and duplicate field checks; no new crate. |
| One parse | **A document is parsed once.** The schema version is checked on the parsed document; only when the full shape fails is the schema read on its own, so a newer document still reads as a newer schema rather than as malformed. |
| `..namedfork` | **Refused as a path segment** in any case (`PathError::NamedFork`): on HFS+ and APFS `file/..namedfork/rsrc` opens a file's resource fork. |
| ID errors | **`IdError` is its own type** (`Path(PathError)`, `Character`, `TooLong`), and documents report it as `Problem::Id`, so code that matches errors (#9, #34) can tell a bad ID from a bad path. `PathError::IdCharacter` is gone. |
| Publisher slips | **The descriptor parser refuses** an empty file whose digest isn't BLAKE3 of no bytes, and a one-chunk file whose digest isn't its chunk's. Staging's hashing (#11) would catch both later; this catches them when the descriptor is read, and in `hub-publish` before it is written. |
| Empty launch file | **Refused** (`Problem::EmptyFile` at `entry.executable`). |
| Unicode tables | **Documented, and the normalisation tables pinned by a test.** `fold` uses std's case tables (Unicode 17.0.0 on Rust 1.97.1) and `unicode-normalization` 0.1.26's tables (Unicode 18.0.0). They need not match: two names collide in the engine if they fold to the same key, and the difference can only touch code points one table knows and the other doesn't. The risk is two hub builds disagreeing on a name made of the newest code points. Most often that makes one refuse a descriptor the other accepts. It can also mean the engine's folding treats two names as distinct while a file system's own rules (NTFS's upcase table, APFS's normalisation) hold them as one; that residual risk is not ruled out by the parser. It is caught later, not prevented: activation hashes every placed file where it lands (#12), and the launch check lists the build tree and fully hashes every file against the descriptor (#13, #35), so two names sharing one file fail one of those hashes or the listing. `Cargo.lock` pins `unicode-normalization`; a test fails when its Unicode version changes, so an upgrade is read before it lands. std's tables move with the toolchain, which isn't pinned (the notices follow-up from #59). |
| HFS+ name length | **Checked**: a segment is also capped at 255 UTF-16 units in NFD, since HFS+ stores names decomposed. HFS+ decomposes by its own frozen tables (close to Unicode 3.2's), so this is the current NFD's count, an approximation that can only be stricter for characters added since. |
| Small zstd chunks | **Two rules, both already in place.** The engine accepts a `zstd` chunk only if its encoded length is from 1 to its decoded length (equal is allowed). `hub-publish` (#10) is stricter for new encodings: it stores a chunk as zstd only if that saves at least 1/32 of it, and raw otherwise. The publisher's README now states both. |

## 2026-12-19 (activation fixes from Astra's re-review of #64, #77; made by the activation-fix lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Lock files | **Lock handles don't share delete** (`Fs::open_lock_file`): while any hub has a lock file open, nobody can rename, delete or replace it, so a lock can't be sidestepped by moving the file aside. Hubs still share read and write, so every hub can open it and `LockFileEx` decides who holds it. Setup's repair of `state\locks\` runs when no hub does, so it is unaffected. Unix (development only) has no such sharing modes. |
| Renames by handle | **The filled build folder and the new receipt are renamed through the handles that made them**, never found again by name. `Fs::create_dir_pinned` makes `builds\~<buildId>\` without sharing delete and `Fs::rename_open_dir` renames that handle; `Fs::create_new` now shares read only and opens with `DELETE`, and `Fs::commit_file` renames that handle over `receipt.json`. Both stay open, so nobody else can move or replace them, until the receipt has switched. On Unix the name is renamed after checking it is still the open object. |
| Durability | **A rename whose flush fails is `Durability::Uncertain`, not an error and not ignored.** The switch has happened, so activation succeeds, with `Activated::durability` uncertain, a warning, and the previous build kept (`KeptBecause::DurabilityUncertain`) rather than collected. A later `collect_old_builds` (at product exit) first flushes `receipt.json` (`Fs::sync_file`) and removes it only if that works; if the flush fails again, every old build stays (Astra, round 1). Activating that kept build again (a republished build ID) flushes the receipt before its folder is replaced, and stops if it can't (round 2). A failed flush of `builds\` after the folder rename (Unix) stops before the switch. The index ignores it, since the index is rebuilt or put right from the receipts. |
| Stale index | **Reading the index puts it right from the receipts** (`Machine::index`): each entry is checked against its receipt when the receipt is valid and names the folder and volume it is in, and a product missing from the index (a first install whose index write failed) is added from the known Libraries, within the reader's limits. The corrected index is written back (a failed write is retried at the next read). |
| Copy space | **Each copy's space check includes the evidence and receipt still to be written**, as the first check does. |
| Evidence | **`Machine::activate` takes the `AcceptedRelease`** that `Trust::accept` returned, which now carries the exact evidence it checked; the `.hub\` folder gets that evidence, so it can't differ from what was accepted. The launcher passes it through. |
| Index size | **An index the reader would refuse is never written**: the serialised replacement is parsed with the reader's limits (4 MiB, 4,096 entries) first, and an update that would break them is a warning instead. |
| NTFS | **Only NTFS volumes are used**, as ADR 0004 says ("Drives"): `Fs::open_path` asks the volume through the root's handle (`GetVolumeInformationByHandleW`) and refuses anything else with `FsError::Unsupported`. A ReFS Dev Drive, exFAT or FAT32 Library is refused; the launcher says "BuildMed Hub installs only on NTFS drives". The tests' temp folder falls back to `%LOCALAPPDATA%\Temp` when `TEMP` isn't NTFS (Jedi's cargo config points it at a ReFS drive). |
| Undo | **Undoing an activation removes the unfinished build folder and the new receipt through their own handles** (`Fs::remove_open_dir`, `Fs::remove_open_file`), so whatever else has come to be at their names is never deleted. On Unix the name is removed only while it is still the open object, and a folder is renamed with `renameat2(RENAME_NOREPLACE)` on Linux and `renameatx_np(RENAME_EXCL)` on macOS. |
| Residual risk | **Files inside the pinned build folder can still be changed by another Library writer between their check and the receipt switch** (the folder's identity is pinned, its contents aren't). Launch verification refuses such a build, and Repair restores it from the signed descriptor. Re-checking the tree before the switch, or keeping a recovery build, is #91. |
| Tests | **A killed hub is simulated by a panic at the rename** (no undo runs), then a fresh `Machine` activates again. The one-letter test checks the files were linked, not moved; the copy test reaches the copy's own space check; the reader test checks the old handle still reads v1. |
| Dependencies | **No new crates.** |

## 2026-12-19 (key ceremony, #17; the owner's "one script I run", details by the keys lane for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Shape | **One command the owner runs once on their Windows PC** (owner): `hub-keys generate`, a first-party developer tool in `tools/hub-keys`, makes all three key pairs and writes `private-keys` (USB stick and password manager) and `public-keys` (the repo's `keys/`). `hub-keys verify-restore` is the restore test. Procedure and runbooks: `docs/keys.md`. |
| Password | **One password for all three keys**, at least 12 characters, asked twice and never shown, saved or logged. The owner's password manager makes and holds it. Separate passwords would add hassle without much gain: all three backups sit in the same password manager entry. |
| Formats | **Ed25519 explicitly** (ADR 0003, 0005). The root and release keys are encrypted minisign secret keys, as `hub-publish` reads them; the Tauri key is written exactly as `tauri signer generate` writes it (base64 of the minisign box), so Tauri's signer reads it unchanged. No plain secret key reaches the disk. |
| First epoch | **The ceremony also signs root version 1** (root key, epoch 1 = the release key, `authorised`), **the release key's first authorisation**, and `embedded.json`, because the root key is only out during a ceremony. |
| Scope and validity | **Products `hub-test-app` and `medsim`, channel `stable`, valid 730 days** by default, so MedSim needs no second ceremony. Renewal, new epochs and root rotation need root-signing commands: #97. |
| Files | **The private folder is owner-only** (Unix `0700`/`0600`; Windows `icacls` for the current user; a FAT or exFAT stick keeps no permissions and the tool says so). The tool never writes over an existing folder or inside a Git clone. |
| Dependencies | **No new crates**; `scrypt` and `salsa20` build optimised in the dev profile so key tests stay fast. |

## 2026-12-19 (the owner's calls during Milestone 1's last lanes)

| Topic | Decision |
|---|---|
| Reviews paused | **No reviewer runs for now** (owner: "Don't worry about reviews right now"; then "Don't run anti-gravity"). Codex Hub is out of usage and Antigravity isn't used. A PR merges on green CI plus the chief of staff's own check of the diff, posted with `review-record.sh` as `opus-5.5 claude-hub` with a note. Astra re-reviews each of these PRs when Codex Hub has usage again, and its findings go into one labelled ticket per PR. |
| Lanes | **No new lanes until the running ones finish** (owner), which replaces "up to five code lanes". After #98 landed the owner allowed the next lanes one at a time: #16, then #19. |
| No GUI on Jedi | **No agent controls Jedi's desktop**: no app windows, UI Automation, screenshots or agent-desktop there (owner: "stop controlling Jedi PC right now"). Jedi lanes build, test and use git only. Windows click-through tests run on Andor, with agent-desktop (Apache-2.0, a developer tool that never ships), at the owner's suggestion. |
| Key ceremony | **#17 is one script** (owner: "Yes, one script I run"), merged as PR #98. |
| Who holds the keys | **The chief of staff ran `hub-keys generate` on the Linux build PC** at the owner's request, instead of the owner running it offline on their own PC (owner: "store it in the .env file and then make sure it's gitignored"; then "Keys outside repo, password in .env"). The encrypted key files are in a folder outside every repo, readable only by that user; the random password is in the hub clone's gitignored `.env` (mode 0600), never shown in chat or logs. The owner accepted the risks they were told about: anyone or any agent on that PC can sign a launcher update, and the PC is a single copy until the owner backs the private folder up to a USB stick and their password manager. `docs/keys.md`'s offline procedure stays the target for a future rotation. |
| #97 | **Raised to P1** (owner): renewal and rotation need the root-signing commands before a real release depends on the keys. |
| Cloudflare | **#16 and #19 may use the owner's Cloudflare account through Executor** (owner: "Yes, both"): upload the test build to the private R2 bucket and deploy the free Worker. Tokens stay in Executor; nothing about the account is committed. |

## 2026-12-19 (R2 upload, #16; made by the R2 upload lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Shape | **`--upload` on the publish command, plus `hub-publish upload` and `hub-publish prune`.** Publishing and uploading stay separate steps (signing needs no network credentials, and an upload that stopped can be finished alone). `--upload` does both in one run for the usual case. |
| Adopting R2's encoding | **With `--upload`, the publisher reads R2's copy of each chunk the local folder lacks before encoding it,** checks it with the engine's `decode_chunk`, and stores it locally, so the descriptor names R2's codec and encoded length (ADR 0002). When the local folder already holds a different encoding, the run stops and says to delete the local copy. The upload refuses any R2 chunk that doesn't decode with the descriptor's codec and length. |
| Order | **Chunks, then the descriptor, the roots and the history pair (each created with `If-None-Match: *` and read back), then the key authorisation, `release.sig` and `release.json` (`If-Match` on the ETag seen when planning).** A 412 is read and compared, so a retried PUT whose first answer was lost is safe. A failure before the last step leaves R2's current record as it was. |
| Verification | **Every object is fully read back (GET) before the record goes up**, and chunks pass through the engine's own staging check. This costs one Class B read per object (R2 egress is free). |
| Anti-rollback | **R2's current record at a higher position, or at the same position with other bytes, is refused,** and so is a newer key authorisation in R2. This holds across publishing PCs, not only within one output folder. |
| Bucket lock | **`locks/hub-publish.lock`, created with `If-None-Match: *`,** held by `upload` and `prune --apply` and deleted when they finish. A killed run leaves it behind, and the error says how to delete it. |
| Evidence keys | **Settles #18's provisional keys:** `roots/<n>.json`/`.sig` and `releases/<product>/<channel>/<os>-<arch>/key-auth.json`/`.sig`, uploaded from `hub-keys`'s public folder (`--evidence`) or from the output folder. The upload checks the roots, the authorisation and the record's signature before touching the bucket. |
| Budget | **ADR 0003's limits, plus Class B under 9,000,000 a month and KV reads under 80,000 today,** checked against the account's usage plus this upload's writes, counted at two attempts each. The usage comes from a file, either a hand-written usage JSON or the raw answer to the README's GraphQL query, so the tool holds no Cloudflare token. A reading more than 6 hours old is refused. Unknown R2 action types count as Class A. |
| Retention | **Pruning is a dry-run plan first** (`prune --plan-out`), because deleting is the one irreversible step. `prune --apply` plans again under the lock and deletes only what both plans list. It keeps, per track: the current record, the newest 2 records, and every record within its expiry plus 14 days (covering downloads in progress). It also keeps objects younger than 2 days, and everything outside `chunks/` and `descriptors/`. The chief of staff reviews each plan before applying it. |
| Credentials | **Environment variables `HUB_R2_ENDPOINT`, `HUB_R2_ACCESS_KEY_ID` and `HUB_R2_SECRET_ACCESS_KEY` (optionally `HUB_R2_BUCKET`), or a `NAME=value` file outside every Git tree, mode 600 on Unix.** Never an argument, never logged. Only `https` endpoints are accepted (plain `http` only on loopback, for tests). |
| SigV4 | **By hand** (`src/sigv4.rs`), with `hmac` 0.13 and `sha2` 0.11, which were already in `Cargo.lock` through minisign. It is pinned to AWS's published S3 examples. The HTTP client is reqwest with rustls and ring, configured as the engine's. |
| Dependencies | **No new crate in `Cargo.lock`.** `hub-publish` (a developer tool) now names `hmac`, `sha2`, `reqwest`, `rustls`, `rustls-platform-verifier`, `tokio` and `url` directly, all MIT or Apache-2.0 and all already locked. |

## 2026-12-19 (tracer bullet, #19; made by the tracer-bullet lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Public keys | **The ceremony's public files are committed in `keys/` unchanged** (root `A9C398DB31258AE3`, release epoch 1 `1B0A4632210D60F5`, updater `B93A72B2D0E77992`). `crates/hub-engine/tests/real_keys.rs` checks that `embedded.json` is root 1 byte for byte, that root 1 and the key authorisation verify with the root key, and that `tauri.conf.json` carries the updater key. Every other test still signs with throwaway keys made at run time. |
| Embedded root | **`keys/embedded.json` is compiled into the hub** (`include_bytes!`, `config::EMBEDDED`), in debug and release builds alike. A debug build with a development config still uses that config's trust values instead. |
| Worker address | **A build-time variable, `BUILDMED_HUB_WORKER_URL`** (`option_env!`), set when the installer is built, so the address the Worker gets at deploy time goes in without a code change. Not a runtime setting: the address isn't secret, but a setting would be one more thing a tester could be talked into changing, and each deploy gets its own installer anyway. A build without it says downloads aren't set up; a malformed one (not `https`, or with a path) is refused when the hub starts, with its own message. |
| Trust store until #54 | **The built-in setup keeps this user's checkpoint in `%LOCALAPPDATA%\org.buildmed.hub\trust\` (ADR 0005's path) through the existing plain-file store, and reads no machine anchor.** The anchor's safety rests on #54's owner check (Administrators or SYSTEM), which isn't built, and a planted anchor could otherwise raise floors or name roots. Without it, rollback protection is per user rather than per machine: enough for testers, not for release. #54 stays open and P1. **Superseded 2026-12-20:** PR #124 adds `WindowsTrustStore`, which reads the machine anchor after checking its owner and DACL (ADR 0005). |
| Updater key | **`plugins.updater.pubkey` is in `tauri.conf.json` now**, though the updater plugin comes with #24. Tauri passes plugin config only to plugins that are registered, so it is inert until then; the test above pins it to `keys/tauri-updater.pub`. |
| Address shape | **`workers.dev` only** (`buildmed-hub-worker.<account subdomain>.workers.dev`), as ADR 0003 and `wrangler.toml` already say: no route or custom domain on buildmed.org. A custom hostname would be a public name for the owner to choose later. |
| Deploying | **Through the Cloudflare API** (`worker/DEPLOY.md`), since the chief of staff reaches Cloudflare through Executor: the dry-run bundle uploaded as a multipart script with its R2 and KV bindings, then the `workers.dev` address turned on. No secrets or variables: KV holds only key hashes. The KV namespace is titled `buildmed-hub-tester-keys`; its ID goes into `wrangler.toml` by PR once it exists. |
| Tester keys | **`tester-keys.py --api create`** writes the key to a new file and prints the KV entry (hash, value, metadata) for the API's bulk write; it calls nothing. Revoking writes `revoked` with the same metadata; entries are never deleted, so the hub can say "revoked" rather than "unknown". |
| Tamper tests | **Run before the clean install, by overwriting one object in R2 directly and restoring it from the publish folder** (`docs/tracer-bullet.md`, part E): a record with one changed byte and its old signature, then a chunk with one flipped bit. `hub-publish upload` run again afterwards is the check that R2 is whole, since it reads back and compares every object. |
| Record expiry | **`--expires-in-days 30` for the tracer bullet's record** rather than the default 7, so a re-run within the month needs no new publish. |

## 2026-12-19 (Settings, #36; made by the Settings lane, for the chief of staff to confirm)

| Topic | Decision |
|---|---|
| Library list | **Settings lists every Library the Hub index knows**, plus the default and the player's own (`settings.json`), each once: so a Library another Windows user added shows too. The index is user-writable, so each path is opened from the volume root through the engine's `Fs` seam (links refused) before its free space is read, its size counted or File Explorer is shown it. Unreachable ones show as "Unavailable". |
| Used space | **The active builds of the products the index places in that Library**, counted through the `Fs` seam (`Machine::build_size`): links and reparse points are skipped, never followed, and the walk stops at 200,000 entries. Staging and old builds aren't counted. |
| Add a Library | **A typed full path**, checked as text like "Install to"'s folder (`check_library`: no `..`, not the hub's own folders, not inside or around another Library), created through the `Fs` seam, then registered in the Hub index by its canonical path (`Machine::add_library`) and in `settings.json`. No folder-picker plugin, so no new crate. |
| Default Library | **Per player**, in `settings.json`. "Install to" and a resumed install use it; it falls back to `%ProgramFiles%\BuildMed\Library` if the chosen one is no longer listed. The machine default (ADR 0004) is unchanged. |
| Open folder | **The shell's `explore` verb** (`ShellExecuteW`), which opens folders only, on the canonical path of a listed Library. |
| Auto-update default | **A per-player default for new installs** (on unless turned off); a product's own choice in "Install to" wins. |
| Download speed limit | **Paced in the hub, not the engine**: a `Source` wrapper books each fetched object's share of time at the limit on one shared clock and returns when its slot comes. The limit is read at every object, so a change applies to a running download at once. Idle time isn't saved up. Accepted range 64 KB/s to 10 GB/s, shown in MB/s. |
| Start with Windows | **Off by default; a `Run` value under the player's own HKCU** (`BuildMed Hub`, the running exe quoted). Per user and needs no admin. Needs the `Win32_System_Registry` feature of `windows-sys`, which already ships; no new crate. |
| Stubs | **Check for updates** waits for #24; **sign-in** for #87 (the tester key field stays in Account); **third-party notices** for #26. Each is shown as disabled or as a dashed "arrives in a later version" box. |

## 2026-12-20 (the download Worker goes live, #19; the owner and the chief of staff)

| Topic | Decision |
|---|---|
| Address | **`https://dl.buildmed.org`, a custom domain on the owner's zone** (owner), not `buildmed-hub-worker.<subdomain>.workers.dev`, which would have put a personal name in every hub build. `workers.dev` and preview URLs are off. The address is compiled into the hub (`BUILDMED_HUB_WORKER_URL`); moving the Worker behind it needs no rebuild. |
| Bot Fight Mode | **Off on buildmed.org** (owner). Its JavaScript challenge blocked the hub, which isn't a browser, and on the Free plan it can't be skipped per hostname. Nothing else is on the zone. Tester keys (KV) and the Worker's daily request cap remain the protection; integrity still comes from signatures. |
| Deploy route | **Through Executor's Cloudflare API**, no wrangler token on any PC: the bundle was built with `wrangler deploy --dry-run`, staged in the bucket, uploaded as a multipart script with the R2 and KV bindings, then the staging objects were deleted. `worker/DEPLOY.md` records the steps, and `wrangler.toml` now holds the real namespace ID and the custom-domain route. |
| Tester keys | **Each test PC makes its own key** (`tester-keys.py --api create` on that PC), and only its hash is written to KV, so no key crosses machines. Keys used for one test are revoked afterwards, not deleted. |
| Building the installer | **`cargo tauri build` runs from `apps\hub`.** From the repo root, the Tauri CLI takes `worker/package.json` as the frontend folder. |
| UAC check | **Both of the owner's Windows PCs elevate silently**, so #19 proved "elevates once, then runs unelevated" but not the visible prompt; that's #109, on a PC with default UAC settings. |

## 2026-12-20 (overnight run; the owner, with the chief of staff on the details)

| Topic | Decision |
|---|---|
| Go-ahead | **The chief of staff runs the lanes on its own until 7 a.m. Eastern** (owner: "start getting out like other milestones… you're gonna have to handle and take care of everything as the orchestrator"), on the hub and both websites (owner, asked): `BuildMed/company-portal` (the account and admin sites, Milestone 2) and `BuildMed/main-website` (a polish pass, Hub and MedSim pages, and getting it ready for Cloudflare Pages without publishing). Six lanes for tonight instead of five (owner). Calls reserved for the owner still wait. |
| Who writes what | **GPT-6.3 Astra on Codex Hub writes the work that isn't UI; Claude Opus 5.5 on Claude Hub writes the UI** (owner: "you can have Codex Hub work on the other stuff that isn't relating to the UI"). |
| Hub look | **A calmer, cleaner launcher: less blue, no AI-template look** (owner: "a better and cleaner look and less blue everywhere and less AI generated UI design"), following the Emil Kowalski design skills the owner named (`emil-design-eng`, `animate`, `find-animation-opportunities`). The React libraries those skills pick (Sonner, Base UI, Motion) don't run in the Leptos launcher, so their behaviour is rebuilt in CSS and Leptos, with no new JavaScript. |
| Gemini lanes | **Gemini 4 Neon on Antigravity-Alt, high effort, may write up to two lanes of work that isn't UI** (owner: "so we don't have Claude doing the heavy lifting"; this lifts "Don't run anti-gravity" for writing). Tonight: #21 and #22 (repair and uninstall, engine side) and #69 (a build in use across restarts and users). The chief of staff (Opus) reviews what Gemini writes. |
| Hydrogen helpers | **Gemini 4 Hydrogen on Antigravity-blue, up to three at a time, for research, searching and pattern-finding in files or code, and simple tasks** (owner). |
| Reviews | **Back to one cross-family reviewer per PR**, now that Codex Hub has usage: Astra reviews what Opus writes; the chief of staff (Opus 5.5) reviews what Astra writes. Merge at 9/10, or after round 2 once every blocker is fixed; CI green. Antigravity stays unused. |
| Accent colour | **The designer picks one soft accent from the logo**; everything else is neutral greys (owner). |
| Email sender | **Decided at go-live** (owner): the account pages are built and tested against the local test inbox; nothing real is sent. |
| Key backup | **1Password, through the `op` CLI on the Linux PC** (owner): the three encrypted private keys and their password, plus the R2 upload key, are in the agent account's vault; a restore was checked byte for byte. |
| Lane decisions | **Lanes put their decisions in the PR description**, and the chief of staff copies them here after merging, so open PRs don't conflict on this file. |

## 2026-12-20 (overnight landings; the owner's late calls, and the chief of staff's on the PRs)

| Topic | Decision |
|---|---|
| Reviews in batches | **No reviewer after every task** (owner: "try not to spam reviews constantly, only doing them in big batches"). This replaces the "Reviews" row above. Small PRs: the chief of staff reads the diff and lands on green CI. Big, security-critical or Claude-written work: one batch through the `code-review` skill (a Standards and a Spec reviewer side by side), cross-family: Astra reviews Claude's work, Claude Opus reviews Astra's and Gemini's. A batch's fixes are confirmed by the chief of staff as round 2. |
| Gemini lanes | **One Gemini 4 Neon lane on Antigravity and one on Antigravity-Alt, high effort**, for work that isn't UI (owner: "1 lane each"). This replaces "up to two lanes" on Antigravity-Alt above. |
| Offloading | **Lanes run on Jedi and Andor when the Linux PC is busy** (owner, for RAM and CPU), from the command line only; no lane drives Jedi's screen. A rescue check runs every 25 minutes to restart lanes that rate limits or stuck starts have stopped. |
| Revoked epochs (#119) | **Accepted only for uninstall** (deleting descriptor-listed files by handle), never for repair or launch, through a separate `VerifiedManaged` type that repair and launch can't take. A player must always be able to remove a build signed with a key that was later revoked; they must never be able to run or repair one. |
| Per-app licence targets (#123) | **Accepted.** The licence gate checks each app on the targets and features it actually ships with, declared in `[package.metadata.buildmed]` and cross-checked against `tauri.conf.json` and `index.html`: the launcher natively, its UI as `wasm32-unknown-unknown`. The shipped crate set is unchanged (306 crates). |
| Licence pass at the Worker (#121) | **The Worker checks the portal's v1 pass on every request**: pinned Ed25519 keys (`LICENCE_PASS_KEYS`), a lifetime of 1 to 300 seconds with no grace, and the exact product and track. **Chunks are allowed through a per-track membership index** that only the publisher writes to private R2, scoped by product, track, kind and first digest byte, with each shard bound to its full key and each row carrying an expiry. Shards are capped at 256 KiB and cached for 30 seconds per isolate (4 MiB, 256 shards); no pass decision is cached. The launcher's own signature and hash checks stay. ADR 0003 records it. |
| Windows trust store (#124) | **`WindowsTrustStore` reads the machine anchor in `%ProgramData%\BuildMed\Hub\trust\` only after checking each folder's and the file's owner (Administrators or SYSTEM) and DACL**, with generic rights mapped before the check, and opens it so setup can replace it. Each user's checkpoint lock waits at most 10 seconds, then says another hub is busy. ADR 0005 records it. |
| Installer folder rules (#125) | **Setup enforces one protected install-folder descriptor on every install, reinstall and update**, before copying files: `O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)`. It walks from the volume root by handle, refuses reparse points, refuses an install folder that is the same directory as `%ProgramFiles%\BuildMed` (compared by volume serial and file ID), retries a listing blocked by a sharing violation up to five times, and stops at 32 levels. The WebView2 check after an upgrade stays a manual test on Andor. ADR 0004 records it. |
| Launch follow-ups (#127) | **Folder pins last the whole run; file pins end when spawn returns.** The wait for a job to empty re-checks every 2 seconds, because Windows may drop `JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO`. A sharing violation is `InUse` (try again), a missing Library is `LibraryMissing` (check the drive), and breakaway from the job stays off. Windows NTFS hashing measured 4.07 GiB in 0.43 s cached with 8 readers, 1.42 s unbuffered. Single-file parallel hashing and hard-disk throttling wait for real MedSim builds (#81). |
| Hub look (#115) | **One soft teal accent from the logo, `#2aa7c2`, on slightly warm greys**; product art recoloured, not redrawn; no toasts (each message stays next to its control); two presses to confirm, not hold-to-confirm, so UI Automation and screen readers can use it; press scale on pointer presses only. |

## 2026-12-20 (crash reports through Sentry; the owner approved Sentry, details by the Sentry lane)

| Topic | Decision |
|---|---|
| Crash reports | **The official `sentry` crate (MIT) in the Tauri process**, not `tauri-plugin-sentry` (experimental, injects the browser SDK, native minidump reporter by default). Default features off: no native-tls, no release-health sessions, no metrics. Reports go through the engine's rustls client. `docs/crash-reports.md` has the details. |
| Off by default | **Only builds with `BUILDMED_HUB_SENTRY_DSN` report** (`option_env!`), so development builds, CI and forks send nothing. Release `buildmed-hub@<version>`, environment `production` or `development` (or `BUILDMED_HUB_SENTRY_ENVIRONMENT`); trace sample rate 1.0 in debug and 0.1 in release. |
| Privacy | **No default PII, no hostname, no user, and every path scrubbed** of the user's home folder and any user name before sending; an event that can't be scrubbed is dropped. Waiting for the owner: Sentry's "Prevent Storing of IP Addresses" setting (it derives country and city from the IP), and a line in the tester licence about crash reports before reporting installers go to testers. **Update 2026-12-21:** scrubbing is replaced by sending no run-time text; see below. |
| Debug symbols | **Not wired yet.** Release builds need `debug = "line-tables-only"` with `split-debuginfo = "packed"` and a `sentry debug-files upload` after the build; to be checked on the Windows build machine first. |
| The webview | **Not covered yet**; the follow-up is a Tauri command the UI's panic hook calls, reported through the same client. |

## 2026-12-21 (crash reports without free text, after the reviews of PRs #137 and #138; the captain's direction, details by the Sentry lane)

| Topic | Decision |
|---|---|
| No free text | **Reports hold no text made at run time.** The hub builds each one from typed compile-time facts (source file and line, function names, the version), never sends a panic's message, and withholds any log message with run-time arguments. Redacting free text was tried first; two reviews in a row found paths and credentials it missed, and it could damage protocol fields. The cost is context: `docs/crash-reports.md` says what is lost. |
| No SDK client | **Only the `sentry` crate's protocol types and transport are used**, with no client bound to its hub. Scopes and integrations can't add data, and the panic hook can't wait on the hub's lock. This also means no traces for now; the hub had none. |
| Log targets | **Only `buildmed_hub` and `hub_engine` records are reported**, so the crates that carry reports can't report their own failures in a loop. |
| Deadlines | **Reporting a panic waits at most two seconds**: a helper thread does everything but the stack walk, which takes no lock of ours or the SDK's, and the previous hook runs either way. |
| DSN | **Only `https` DSNs** turn reports on; the report client is HTTPS-only. |

## 2026-12-21 (tester licence `tester-2`, crash reports; the owner, with the captain on the wording)

| Topic | Decision |
|---|---|
| Crash-report clause | **The owner approved the final text of `tester-2` on 2026-12-21**, shown the full clause as it stands. How it got there: **the owner approved adding a crash-report clause to the tester licence and left the wording to the BuildMed captain**, who wrote it. A first draft and a revised text were both shown to the owner that day; after that, review changed "A report says" to "A report may include", since not every report holds every item. The captain had revised the draft, after a check against the code and Sentry, to add when a problem happened, technical details of the running program, warnings, the fixed notes, the tester key and the location. It is section 12 of version `tester-2`; GENERAL is now section 13, and section 10's list follows. Setup shows the licence again to anyone who accepted `tester-1`. |
| IP address and location | **Sentry stores neither for the `hub` project.** "Prevent Storing of IP Addresses" was already on, but Sentry still stored a country and city worked out from the address, so a data-scrubbing rule now removes `$user.geo`, as company-portal's project does. Checked with a test report. |
| Turning reports on | **Separate, and not done.** `BUILDMED_HUB_SENTRY_DSN` stays unset in every build until it is decided. **Update, later on 2026-12-21:** decided for building a tester installer; see below. |

## 2026-12-21 (review effort and models; the owner)

| Topic | Decision |
|---|---|
| Review effort | **The orchestrator picks it by how hard the change is, not its size.** None for trivial changes (one-line fixes, typos, config values, renames, docs); low by default; medium for hard but well-understood work (new subsystems, concurrency, migrations, the update and patch format); high only for extremely hard work, such as the real-time deterministic XPBD solver or extensive engine work. Security and privacy changes always get at least a low review. This replaces "at high effort"; the reviewer still comes from a different model family, and the bar stays 9/10. |
| Models | **Claude Opus 5.6 replaces Opus 5.5 on Claude Hub, and Gemini Helium (`gemini-helium`) replaces Gemini 4 Hydrogen on Antigravity Blue.** Review records accept the new names, and still read the old ones. |

## 2026-12-21 (a tester installer with crash reports; the owner)

| Topic | Decision |
|---|---|
| Building it | **The owner approved building a tester installer with crash reporting on** ("do it on a Windows PC whenever you're ready"). It sets `BUILDMED_HUB_SENTRY_DSN` for that build only, with `BUILDMED_HUB_SENTRY_ENVIRONMENT=tester`; other builds stay without a DSN. |
| Sending it to testers | **Separate, and not decided.** The installer isn't published or sent to anyone until the owner says so. |

## 2026-12-21 (UI panic reports, #139; the owner asked for the leftovers, details by the Sentry lane)

| Topic | Decision |
|---|---|
| What the webview may send | **Two small numbers or nothing**: a file's position in a fixed list of the UI's sources, and a line. The Tauri process accepts them only if this build has that line. No text crosses, so a hostile page can only claim a panic at a real line of ours. |
| Limit | **Each place once and five places at most in one run of the hub**, instead of a rate over time: a UI that panics is already broken, and later panics mostly repeat the first. |
| No stack trace | **UI reports hold the place only.** WebAssembly frames would be text from the webview, or offsets nothing can name yet. |

## 2026-12-21 (tester licence `tester-3`, MedSim's crash reports; the owner, with the captain on the wording)

| Topic | Decision |
|---|---|
| MedSim's crash reports | **The owner approved the final text of `tester-3` on 2026-12-21**, shown the whole of section 12 as it stands, with the note that nothing else in the licence changes apart from the version line. How it got there: MedSim now sends its own crash reports, and testers install it under this licence, whose section 12 described only BuildMed Hub's. The BuildMed captain wrote the wording, with corrections from a check against the facts and from review. The owner had seen two earlier drafts of the MedSim paragraph the same evening; after each, review changed it: the sentence on software that isn't part of MedSim, when a report is sent, the type of build and how the choice is saved. |
| What changed from `tester-2` | Section 12 gains a paragraph on MedSim's reports and on turning them off in its Settings. The hub's paragraph is unchanged, except that its last three sentences (what reports are for, and the IP address and location) move to a closing paragraph that covers both products, where "We use them only" becomes "We use these reports only". Setup shows the licence again to anyone who accepted `tester-2`. |
| MedSim builds for testers | **A MedSim build that reports crashes may go to testers under `tester-3` only if it includes the switch in its Settings that turns them off**, because the licence promises it. |

## 2026-12-22 (a temporary macOS runner for CI)

| Topic | Decision |
|---|---|
| macOS runner shortages | **The owner chose to use their MacBook Air as a temporary CI runner**, after GitHub cancelled the macOS job on `main` five times in one afternoon without giving it a machine, and knowing the risk of a personal computer serving a public repo. The repository variable `CI_MAC_SELF_HOSTED` switches it on; it's off by default. The rules are in `docs/ci-mac-runner.md`. |
| Protection | **Every outside contributor's workflow run now needs approval** (it was first-time contributors only). The runner takes one job, then unregisters, and is online only while needed. A fork's pull request goes to GitHub's machines even with the switch on. |

## 2026-12-30 (MedSim's Development version; the owner, with the captain on the details)

| Topic | Decision |
|---|---|
| Product | **MedSim is the first real product in the hub**, product ID `medsim`. It is now a Rust program for Windows; the Unreal version the older sections and `docs/handoff.md` describe is no longer the one that ships. |
| Versions | **Each product offers Release and Development.** Release shows "Not available yet" until one exists. Development is unfinished, and the hub says so. |
| Switching versions | **One version of a product is installed at a time**, and switching replaces it in the same folder. The hub keeps the version you have until the other is downloaded and checked, and touches no player files. A switch, like an update, downloads only what the installed build doesn't have. A stopped switch stays on screen until it is resumed or cancelled, and the installed version can be played meanwhile. Resume continues what was stopped, a repair as a repair, and an install never takes over a stopped repair. A download the daily limit paused still goes on by itself after a play. Repair reinstalls only a version the player may have. |
| PC requirements | **The install dialog lists what MedSim needs:** 64-bit Windows, a processor with AVX2 and FMA, and a graphics card that supports Vulkan (tested on NVIDIA RTX 3070 and 5070 Ti so far). The hub checks the processor before installing and before starting; the graphics card is information only. |
| Oldest hub for a build | **The hub refuses to install, start or repair a build whose signed record asks for a newer hub**, and says to update BuildMed Hub. Uninstalling still works. `hub-publish` asks for `--min-hub-version` every time instead of assuming 0.1.0 (captain). |
| Tracks | **`development/windows-x86_64` beside `stable/windows-x86_64`** (captain). "Release" in the hub is the `stable` channel. This replaces "One track for now" (2026-12-02). Each track has its own release sequence, rollback floor and download permission; stored chunks are shared. |
| Signing keys | **The master keys leave the build PC, and every key is made afresh** (owner; ADR 0006). Root, stable and updater keys go to the owner's own 1Password vault, each with its own password. Making them is one command on the owner's PC. The keys of 2026-12-19 stay untouched until the new ones work. |
| Development key | **Development builds have a release key of their own** (captain; ADR 0006): `development` only, on the build PC for now, renewed every 90 days. It moves to a protected GitHub environment before a wider release. |
| Second copy of the keys | **1Password only for now**, a USB stick or hardware key later (owner). Until then, losing the root item means installed hubs can't be moved to new keys. |
| Best practice | **Follow established practice for secure code, authentication and nearly everything else, and check it instead of assuming** (owner). A security choice links the primary source it rests on, or says there is none. |
| Access | **An account and a licence are required, and a licence says whether it includes Development.** |
| Licence check | **Online at every start.** This replaces "always launch offline" (2026-12-18) for products that need a licence. Losing the connection during play doesn't stop a running session (captain). |
| Copied folders | **The product itself also refuses to start without a signed pass from the hub.** That stops casual copying, not someone who modifies the program. |
| Builds | **Each build and each publish happens only after the owner says yes to that one** (owner, 2026-12-30). Nothing is scheduled. The publish command is run by hand for one named version, and a bad build can be pulled back (captain). |
| Updates | **On by default and switchable per product**, applied while the product is closed. |
| How updates arrive (#20) | **The hub looks for updates when it starts, every hour, after a sign-in or a new licence, and when a product closes.** With automatic updates on, a found update installs by itself. If that fails, the installed version stays playable, no error shows, and the button offers Update; pressing it says what is wrong. An update the player cancels doesn't start again by itself until the hub restarts or a newer build comes out. |
| Unchanged parts | **Each part is taken from the installed build if it is still right.** It is checked against the new build's signed list like a downloaded one, and downloaded if it doesn't match, because other programs can write in that folder. |
| Play during a download | **Play stops the download, and it goes on when the product closes.** This is how "Play while an update downloads" (2026-12-19) is built: nothing downloads or unpacks beside a running simulator. A download the player paused stays paused. |
| Old downloads | **A check deletes stopped downloads that no current version and no stopped download on screen still needs.** If the hub can't reach the download service, it deletes nothing. |
| Player files | **MedSim keeps settings and recordings outside its install folder**, in `%LOCALAPPDATA%\BuildMed\MedSim\` (captain). The hub's refusal of extra files in a build stays as strict as it is. |
| Launch check | **MedSim starts only with a pass that the account service signs for that start.** The hub asks for it as the signed-in account, passes it on through a private pipe, and never logs or stores it. MedSim checks the signature itself. No setting turns this off: a hub build without accounts can't start MedSim. If the check fails, the hub says why and the product stays installed. Cancel stops a start that is still waiting. |
| Licences in the hub | **Settings, Account shows each product's licence, and takes a licence key.** The hub reads the list when the player signs in, every 15 minutes, after a key is entered and on request. It decides what the hub offers to install, and it isn't kept on disk; the check at each start is what counts. Access is requested on the account site, which the hub opens. |
| Downloads (#121) | **A signed-in player's licence is all they need to download a product that needs one.** The hub gets a download pass from the account service for one product and version, sends it only to the download service, keeps it in memory, renews it every four minutes while a download runs, and forgets it at sign-out. This makes outside testers independent of tester keys (captain). A tester key saved on a PC still goes first, for BuildMed's own tests, until #90 removes them; Settings folds that field away for signed-in players. |
| Repair of an older build | **If the installed build's parts are no longer offered, Repair installs the current release.** The download service offers only the current release and those just before it. |
| Account email | **The hub shows who is signed in.** It takes the address from the sign-in's ID token and keeps it beside the session in Windows Credential Manager. It is for display and decides nothing. |
| Hub 0.2.0 | **The first hub with the launch check.** MedSim builds ask for at least this version in their signed record. |
| Order | **The Hub Test App proves each step before MedSim uses it** (captain). |
| Windows certificate | **Not yet.** |
| Reviews | **While Codex Hub is out of usage, a fresh, read-only Claude Opus 5.6 reviews each PR** (owner). This waives the different-model-family rule for that time, and Gemini isn't used instead. The effort and the merge bar don't change, and each review record says Codex was out. |
