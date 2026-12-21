---
name: council
description: Run the three-seat council review on a pull request or design, scored out of 10, in rounds until every seat is satisfied. Trigger this only when the owner asks for a council. A PR's normal review is one cross-family reviewer (AGENTS.md, "PR review").
---

# Council

Adapted for BuildMed/hub from t3dotgg/tstack's `council` skill (MIT, `docs/agents/licenses/tstack-MIT.txt`). The seats below are the owner's (2026-12-18); `AGENTS.md` ("Routing, review and reports") wins if they ever differ.

Before the council, address outstanding PR comments, fix known issues, and run `bash scripts/check.sh`.

## Seats

Three read-only delegates, run in parallel, each on a different model family, all at the effort the orchestrator picks for the change (`AGENTS.md`, "Review effort"):

| Seat | Where | Model |
|---|---|---|
| 1 | Codex Hub (`codex_codex_hub`) | `gpt-6.3-astra`, `reasoningEffort` at that effort. Never GPT-6.2 Sol. |
| 2 | OpenCode on **Jedi**: `delegate_task` with `target.environmentId` and `projectId` set to Jedi's T3 environment and its hub project (`t3_environment_links` and `orchestrator_capabilities` list them) | `console-anthropic/claude-opus-5-5`, variant at that effort |
| 3 | Antigravity main (`antigravity`); Antigravity Alt (`antigravity_alt`) when main is out of usage; Antigravity Blue (`antigravity-blue`, `gemini-helium`, `thought_level` at that effort) when both are | `gemini-4-neon`, `thought_level` at that effort |

- Every seat is **read-only**: no edits, commits, pushes, comments or issues. Each reports back in its final message.
- Seat 2 works in a checkout another lane uses: tell it to read the PR **through `gh` only** (`gh pr view`, `gh pr diff`, `gh api`), never the working tree.
- Pin every seat to the same head SHA, and give each the PR URL, the issue it closes, and what to focus on.
- Ask each seat for a **score out of 10** and its findings **ranked** most severe first, each with the file and line, the input that triggers it, and whether it blocks. Tell them to flag low-value or redundant tests, and not to deduct points for missing permanent tests on narrow fixes or UI polish when proof is given.
- Report each launch to the owner as a table of account, model and effort.

## Running rounds

- Verify each seat's findings against the code as results arrive, but don't edit files until every seat has finished the round.
- Fix the real issues, push, and run a fresh round on the new head until **every seat scores 9/10 or better** (or says it is satisfied).
- **Cap: 2 rounds** (owner, 2026-12-19). After round 2, the PR merges once at least 2 of the 3 seats score 9/10 or better and every blocker raised so far is fixed. The remaining findings go into one labelled ticket. If fewer than 2 seats reach 9/10 by then, stop and ask the chief of staff.
- A seat whose model is out: tell the chief of staff which seat and model, and use the stand-in on its row; never fall back to GPT-6.2 Sol.
- Fight scope creep: don't add tests or helpers just to chase nits or higher scores. Findings that aren't blockers become one follow-up checklist issue. If the PR starts to grow meaningfully from review changes, stop and check with the chief of staff.

## Reporting

Report all results in the thread. If a PR is open, edit the PR description (don't post a comment) to put this table before the final attribution line:

```markdown
## Council review

Rounds: 2

| Seat | Round 1 | Round 2 |
| --- | --- | --- |
| GPT-6.3 Astra (Codex Hub) | 7/10 | 9/10 |
| Claude Opus 5.5 (OpenCode, Jedi) | 8/10 | 10/10 |
| Gemini 4 Neon (Antigravity) | 7/10 | 9/10 |
```

Write `no score` if a seat omits one; never invent a score. When the last round passes, record it at the head with `bash scripts/review-record.sh <pr> pass <full-sha> --model council --account council --effort <effort> --round <n>`, then land with `bash scripts/land.sh <pr>`.
