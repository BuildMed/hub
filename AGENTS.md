# Agent instructions

`BuildMed/hub` is the BuildMed launcher: it installs, updates and launches BuildMed products, MedSim first. Read `README.md`, then `docs/handoff.md`, which says where things stand and what comes next. The owner's decisions are in `docs/decisions.md`; record each new one there (or in an ADR under `docs/adr/`) with its date.

## Who decides

Duresa Kadi is the owner. The lead session is this repo's **chief of staff**: it plans, briefs, delegates, reviews, decides, commits and pushes, from one task to the next.

- **The owner is in the session** (writing to it): decisions that are theirs go through the question tool, at most four per call, with the recommended answer first.
- **The owner is away:** decide from the docs, the research and the code, record the decision and its reasons in `docs/decisions.md` or an ADR, and keep going. Calls the owner reserved wait for them, and other work goes ahead.
- **Reserved for the owner:** anything that costs money (hosting, a CDN, code-signing certificates, a domain, paid services); creating accounts on any service; making anything public; the sales model, and with it logins, licence keys and entitlement rules.
- **Hard-to-reverse decisions** (the language and UI stack, the manifest and patch format, the install layout on disk, the update-signing scheme) get a second opinion from a reviewer on a different model family before they are recorded in an ADR.

## Licences: what ships to players

The repo is public but source-available, with all rights reserved (`LICENSE`). The launcher ships to players, so everything in it is one of:
- first-party;
- code under MIT, BSD, Apache-2.0, ISC, zlib or the Boost Software Licence (BSL-1.0), or the FreeType or Unicode V3 licences;
- crates the owner approved by name in `licenses/shipping-exceptions.toml` (so far `option-ext` under MPL-2.0, shipped unmodified with its notice and a link to its source; owner, 2026-12-18);
- the Rust standard library and its built-in crates as the Rust toolchain ships them, including LLVM compiler-rt under Apache-2.0 WITH LLVM-exception in `compiler_builtins`. Their notices come from `licenses/rust-std.txt` (owner, 2026-12-19);
- the static Microsoft VC runtime (`libcmt`, `libvcruntime`), linked into a Windows executable by `tauri-build` or `static_vcruntime`, under the Visual Studio licence terms of the edition that builds the release (Visual Studio Community), meeting its Distribution Requirements: significant primary functionality; end-user terms that protect Microsoft's code at least as much as those terms (#73); and indemnifying Microsoft. Only the linker's output ships, never a `.lib`, a debug runtime (`debug_nonredist`) or a preview toolset. The Universal CRT is linked dynamically and comes with Windows. No notice is required, so the notices file doesn't list it. A security fix in the VC runtime means rebuilding and re-releasing the launcher and the products that link it (owner, 2026-12-19);
- fonts under CC0, CC-BY, SIL OFL-1.1 or Apache-2.0; art and sounds under CC0 or CC-BY;
- Unreal Engine runtime code under Epic's EULA, only if the launcher is built on Unreal (for example Epic's BuildPatchServices). Editor and Engine Tools modules, such as `BuildPatchTool.exe`, stay on build machines.

Copyleft (GPL, LGPL, AGPL, and MPL apart from the named exceptions), share-alike, non-commercial, no-derivatives and paid licences stay out. Developer tools may use any free licence that allows commercial use, as long as they never ship; build-only crates (build scripts, code generators, proc macros) count as developer tools, each named as an exception in `deny.toml` (owner, 2026-12-18). A PR that adds or upgrades a dependency names its licence and the notice it needs, and the launcher ships a generated third-party notices file. MedSim's full rules are in `BuildMed/medsim-unreal`'s `AGENTS.md` ("Licences").

## Guardrails

- Act only on this repo's GitHub. Spend nothing, and create no accounts or external services.
- `BuildMed/medsim-unreal` is a separate project with its own chief of staff. Read it freely. Ask for changes there, such as a publish step in its packaging, as an issue on that repo naming the hub work it serves; its own lanes make them.
- `main`'s history is never rewritten; force-push only a PR's own branch, with `--force-with-lease`.
- Follow established practice for secure code, authentication and nearly everything else, and **check it instead of assuming** (owner, 2026-12-30). For a choice that affects security, read the current primary source (Tauri, Rust, Microsoft Learn, Cloudflare, an RFC, the TUF specification) and link it in the PR or ADR. If there is none, say so.
- Secrets, tokens and signing keys are never shown or committed. An update-signing private key lives outside the repo.
- Every branch, worktree or file whose work isn't in `main` stays.
- The launcher's own installer and updates are public on this repo's GitHub Releases (owner, 2026-12-18). Product builds (the test product, MedSim) stay private in R2 behind tester keys until the owner says otherwise.
- The repo is public: never commit anything a stranger shouldn't read, such as tester keys, R2 or Cloudflare tokens, signing keys, or third-party screenshots.

## Documentation

Big decisions also get a short write-up in the private repo [`BuildMed/documentation`](https://github.com/BuildMed/documentation) (owner, 2026-12-19). It's BuildMed's engineering record: what we chose and **why** (the language, the frameworks, desktop app versus web app, the architecture, hosting, accounts and licences, how we work), written so an engineer joining, or the owner explaining how BuildMed was built, can follow it. It doesn't cover every line or commit. Each record goes in `decisions/NNNN-title.md`, following that repo's outline: the context, the options, the decision and the reasons. Hub records use 0001–0019 and the accounts platform uses 0020–0039; take the next free number after those. This repo's `docs/decisions.md` and ADRs stay the working record; the documentation repo explains them. When a big decision is made, the chief of staff writes its record or delegates it (for example to Astra on Codex Hub). The accounts and licence plan is kept there, not here, because this repo is public. That repo is private, but it still never holds secrets, keys or personal data.

## Tooling

- **Hooks:** run `bash scripts/install-hooks.sh` once per clone. The pre-commit hook refuses secrets, key files, files over 5 MiB and screenshots, and checks `cargo fmt` against an index snapshot so partly staged Rust files are judged as committed. The pre-push hook keeps `main` from being deleted or rewritten, and lets a direct push to `main` change only `docs/**` and `*.md`. CI runs the same guard on every pull request and every branch push (including `main`), but hooks still catch secrets before they leave your machine, so install them. Tests that need a fake secret (a token, a `bmhub_tk_` key) assemble it at run time from pieces, as `scripts/test-hooks.sh` does, so no file holds a whole one.
- **Before review:** `bash scripts/check.sh` runs CI's checks locally.
- **Dependencies:** follow [`docs/dependencies.md`](docs/dependencies.md). The licence gate checks what ships against the list above, and `licenses/THIRD-PARTY-NOTICES.txt` is generated.
- **Review record:** the PR template's "Review record" section lists the reviewer, the findings and the fixes. After the last round, post the verdict at the head with `bash scripts/review-record.sh`.
- **Landing:** `bash scripts/land.sh <pr>` merges with a merge commit once the checks are green and the review record passes at the head. It then deletes the branch.
- **Skills and issues:** [`docs/agents/skills.md`](docs/agents/skills.md) maps the tracked skills; [`docs/agents/issue-tracker.md`](docs/agents/issue-tracker.md) gives the labels and conventions.

## Routing, review and reports

Model routing, effort, review tiers and account caps follow `BuildMed/medsim-unreal`'s `AGENTS.md` ("Model selection", "Sub-agents, review and worktrees") together with the owner's latest routing calls in the MedSim memory index (the `E--medsim-unreal` project's `memory/MEMORY.md` under the owner's `.claude` folder), which are newer than that file. Until the owner sets hub-specific rules:

- **PR review** (owner, 2026-12-19, with effort set on 2026-12-21; replaces the three-seat council of 2026-12-18): each PR gets one read-only reviewer from a different model family than the writer, at the effort below, except a change in the "none" tier, which needs no reviewer within what `scripts/land.sh` allows: GPT-6.3 Astra on Codex Hub; Gemini 4 Neon on Antigravity when Codex Hub is out of usage; when both are out, Claude Opus 5.5 through OpenCode on Jedi plus the chief of staff's own check of the diff, with Astra re-reviewing afterwards. **For now** (owner, 2026-12-30): while Codex Hub is out of usage, a fresh, read-only Claude Opus 5.6 on Claude Hub reviews instead, also for work Claude wrote, and Gemini isn't used; the record says Codex was out. The captain says when this ends. The PR merges when the reviewer scores it 9/10 or better, or after round 2 (the cap) once every blocker it raised is fixed and it has confirmed the fixes; CI must be green, and the remaining findings go into one labelled ticket. The council skill (`.claude/skills/council/SKILL.md`) runs only when the owner asks for it.
- **Review effort** (owner, 2026-12-21): the orchestrator picks it by how hard the change is, not by its size. Security and privacy changes always get at least a low review.
  - **None:** trivial changes (one-line fixes, typos, config values, renames, docs). `scripts/land.sh` accepts a `trivial` record only for up to 10 changed lines in existing `.md`, `.rs`, `.css`, `.html` or `.txt` files, and never for agent rules, scripts, CI, hooks or licences.
  - **Low:** the default, for ordinary features, fixes and integrations.
  - **Medium:** hard but well-understood work, such as a new subsystem, concurrency, a migration, or the update and patch format.
  - **High:** only extremely hard work, such as the real-time deterministic XPBD solver or extensive engine work.
- **Sub-agents** (owner, 2026-12-18): a lane may spawn sub-agents to get more done in parallel: native Claude sub-agents, or `delegate_task` on Claude Hub. Keep each one's scope narrow.
- On the Codex Hub account, use only GPT-6.3 Astra (`gpt-6.3-astra`). Never use GPT-6.2 Sol (owner, 2026-12-18).
- On Claude Hub, the Opus model is Claude Opus 5.6 (`claude-opus-5-6`), which replaces Opus 5.5 there (owner, 2026-12-21).
- Research runs as three Gemini Helium (`gemini-helium`, which replaces Gemini 4 Hydrogen; owner, 2026-12-21) `high` sessions in parallel on Antigravity Blue; check their citations before using them.
- Each launch, review or reroute is reported to the owner in chat as a table of account, model and effort.
- Reports to the owner are plain tables. Progress is given as steps done out of total per lane, plus what each step waits on, never as dates or durations.
- Open work lives in GitHub Issues on `BuildMed/hub`. Label each issue when you file it, with a priority and an area.
