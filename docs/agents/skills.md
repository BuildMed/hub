# Agent skills

The skills in `.claude/skills/` are tracked, so every clone and worktree has them. They were copied on 2026-12-18 from `BuildMed/medsim-unreal`, whose copies are the upstream skills with model invocation turned on. Any other folder in `.claude/skills/` is a local copy and stays ignored (`.gitignore`). These are developer tools, not product dependencies; their licence notices are in [`licenses/`](licenses/).

The repo's own rules live in `AGENTS.md`, never in a skill file, because an update overwrites the skill files. The exception is `council`, which is the hub's own adaptation and carries the owner's seats; re-apply them if it's ever updated from tstack. Where a skill and `AGENTS.md` disagree, `AGENTS.md` wins.

| Use it for | Skills | Source (MIT) |
|---|---|---|
| Planning and tickets | `to-tickets`, `grilling`, `wizard`, `handoff` | mattpocock/skills |
| Design and code | `architect`, `codebase-design`, `domain-modeling`, `prototype`, `tdd`, `diagnosing-bugs`, `principle-*` (4) | mattpocock/skills, pstack |
| Understanding code | `how`, `why`, `research` | pstack, mattpocock/skills |
| Review | `council` (the three-seat review, run only when the owner asks; adapted for the hub), `code-review` (standards and spec, side by side) | tstack, mattpocock/skills |
| Writing | `writing-for-agents`, `unslop` | mattpocock/skills, pstack |
| UI and motion | `emil-design-eng` first, then `animate`, `choreograph`, `break-ui`, `apple-design`, `review-animations`, `animation-performance`, `animation-vocabulary`, `find-animation-opportunities`, `improve-animations`, `remove-animations` | emilkowalski/skills |

- **UI work** (the Leptos UI is HTML and CSS in a webview, so these web skills apply directly): the writer reads `emil-design-eng` first, adds `animate` or `choreograph` for motion, and runs `break-ui` on screens that show data (long product names, empty libraries, huge download sizes). The UI reviewer applies `review-animations`. Every PR that changes the UI posts screenshots on the PR.
- **Missing references:** `animate` and some other UI skills point at `pick-ui-library`, which isn't installed here. The hub's UI is Leptos with hand-written HTML and CSS, so build modals, dropdowns and drawers as Leptos components and ignore that pointer.
- **Tickets:** `to-tickets` files issues following [`issue-tracker.md`](issue-tracker.md).

## Left out, and why

- **medsim-only:** the Unreal, Blender, Baku and MedSim verification skills.
- **Wrong platform:** `animate-expo`, `write-swift`, `mobile-native`, `gestures`, `ask-sonner`, `pick-ui-library`.
- **Their workflow is MedSim's, not the hub's yet:** the rest of tstack (`sol-loop`, `file-pr`, `full-send`, `babysit-pr`, `takeover`), `triage` (the hub has no triage labels yet), `implement`, `to-spec`, `retro`, `teach`.
- Add any of them later with an entry here and its licence notice.
