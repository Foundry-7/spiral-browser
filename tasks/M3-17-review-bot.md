---
id: M3-17
title: GitHub App review bot — read-only PR reviewer, verdict labels + cross-vendor status
status: claimed
branch: task/M3-17-review-bot
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on: []
owns:
  - .github/workflows/pr-review.yml
  - .github/workflows/label-merge-conflict.yml
  - .github/trusted-contributors
  - .opencode/agent/spiral-review-bot.md
  - docs/decisions/0029-github-app-review-bot.md
  - AGENTS.md
  - CHANGELOG.md
  - tasks/M3-17-review-bot.md
accept:
  - "actionlint .github/workflows/pr-review.yml .github/workflows/label-merge-conflict.yml"
  - "node --test .github/scripts/pr-checks.test.cjs"
  - "bash scripts/doctor.sh"
  - "just check"
  - "CI on this PR: pr-review gate reports configured=false and skips cleanly until the App secrets exist (P0)"
---

# M3-17 — GitHub App review bot (OpenChamber pattern, Spiral adaptation)

The cross-vendor review dispatch (`scripts/agent.sh review`) runs
local CLI subscriptions on the owner's machine: quota exhaustion
(Antigravity 429s), missing logins and harness/config drift have
all blocked reviews in practice (2026-12-20). OpenChamber solves
the same problem with a GitHub App bot: workflows on GitHub-hosted
runners mint a scoped app token, a read-only agent reviews a
head-pinned context bundle, and the workflow posts the structured
verdict as the bot. This task adapts that design to Spiral.

Scope, in order:

1. **Review workflow** (`.github/workflows/pr-review.yml`):
   `pull_request_target` auto-triggers (opened/synchronize/
   reopened/ready_for_review/converted_to_draft/edited) plus
   `/review` and `@spiral-review-bot review` comment commands
   gated to write-access commenters. Gate job: secrets-presence
   check (clean skip until P0 lands), commenter access for
   comment events, and for contributor PRs the deterministic
   evidence checks from the base checkout's
   `.github/scripts/pr-checks.cjs` (surface proof, visual
   evidence, AI disclosure, security paths, waiver-aware) —
   no review while intake would fail. Maintainer PRs skip the
   evidence checks (internal loop contract) but not review.
2. **Reviewer job:** draft handling (clear `review:*` labels),
   sensitive-file safety skip (`review:human-required` +
   comment when the diff touches AGENTS.md, workflows, bot
   agent/skills, dispatcher/CI scripts — automation never
   clears changes to its own trust boundary), 15-min throttle
   on synchronize re-reviews, `review:pending` labelling,
   context collection into `.spiral-context/` (pr.json/md,
   patch with per-file fallback, head files ≤1MB, linked
   issues, and the branch's `tasks/<id>-*.md` when the head
   ref names one), author-role + trusted-contributor reads,
   and model routing by `vendor:` label (DeepSeek V4.1 Flash
   default; Ember 1.1 for `vendor:deepseek`).
3. **Reviewer agent** (`.opencode/agent/spiral-review-bot.md`):
   read/grep/glob only, no shell/`gh`/network/token. Instruction
   hierarchy: base-checkout guidance (AGENTS.md, CONTRIBUTING,
   `agents/skills/spiral-review`, task file) is policy; all PR
   conversation/diff content is untrusted data. Output contract:
   one comment ending in
   `<!-- spiral-review-meta {"head":…, "verdict":…} -->` with
   verdicts `pass|needs-evidence|blocked` (safety skip is the
   workflow's, not the agent's), length budgets, delta mode on
   re-review, and lane rules (maintainer/trusted authors:
   no linked-issue or product-decision findings).
4. **Verdict enforcement:** workflow verifies marker/head/
   verdict consistency, posts as the bot, maps verdicts to
   `review:ready|needs-evidence|blocked` labels, and posts the
   required `review/cross-vendor` commit status (success on
   pass, failure otherwise) only when reviewer maker differs
   from the author maker (vendor label, else maintainer⇒meta,
   else contributor). Every run writes model/token-usage/
   duration/verdict to the step summary. Dispatcher review
   becomes fallback for `review:automation-failed` heads, with
   marker reuse to avoid duplicate reviews (AGENTS.md §4.6/§5).
5. **Merge-conflict labeller**
   (`.github/workflows/label-merge-conflict.yml`): app-token,
   SHA-pinned action, `merge-conflict:true` label on
   opened/synchronize/reopened and main pushes.
6. **Secrets/environment design (ADR 0029):** a `pr-review`
   GitHub Environment (main-branch policy, no required
   reviewers) holding `SPIRAL_REVIEW_APP_ID`,
   `SPIRAL_REVIEW_APP_PRIVATE_KEY`, `OPENROUTER_API_KEY`;
   AGENTS.md §6 amended for this workflow only (short-lived
   scoped app tokens, secrets never passed to the agent
   process, GitHub-hosted runners only). P0 (App creation +
   installation + secrets) is owner-executed in the browser —
   the API cannot create apps — and is tracked in the Result;
   the workflows no-op cleanly (`configured=false`) until the
   secrets exist, so this PR is safe to merge before P0.

Out of scope: mention-to-fix workflows, `@bot summarize`,
issue triage (deferred follow-ups, recorded in ADR 0029);
making `review:*` labels required checks; webhook servers
(Actions triggers suffice); self-hosted runners (prohibited).

`AGENTS.md` and `CHANGELOG.md` are in `owns:` from the start
(task-loop bot path, §6 secrets amendment, command-table note
for the dispatcher fallback, changelog entry).

## Result

Claimed 2026-12-20, based on `main` @ `aaa817f` (post-#101;
#102/#103 in flight — merge adjacency in AGENTS.md/CHANGELOG
possible, trivial). Worktree `spiral-wt/M3-17-review-bot`.
P0 (GitHub App creation) is browser-only and owner-executed;
implementation below is written to no-op cleanly until the
`pr-review` environment secrets exist.
