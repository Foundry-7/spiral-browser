---
id: M3-18
title: Dispatcher hardening (DeepSeek derailment) + Spiral-voiced review bot prompt
status: done
branch: task/M3-18-bot-voice
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on: []
owns:
  - scripts/agent/agent.mjs
  - scripts/agent/env.mjs
  - scripts/agent-runner.test.mjs
  - scripts/agent-review-tiers.test.mjs
  - agents/prompts/review.md
  - agents/skills/spiral-review/SKILL.md
  - .opencode/agent/spiral-review-bot.md
  - .github/workflows/pr-review.yml
  - tasks/M3-18-bot-voice.md
  - CHANGELOG.md
accept:
  - "node --test scripts/agent-runner.test.mjs scripts/agent-runner-loop.test.mjs"
  - "actionlint .github/workflows/pr-review.yml"
  - "bash scripts/doctor.sh"
  - "just check"
---

# M3-18 — Dispatcher hardening + Spiral-voiced bot prompt

Two follow-ups from the M3-17 bot bring-up (2026-12-20):

1. **DeepSeek reviewer derailment.** Local dispatcher reviews
   (`agent.sh review --model openrouter/deepseek/deepseek-v4.1-flash`)
   twice ended with no verdict: the reviewer spent its turns
   probing global opencode config outside the review worktree
   (`~/.config/opencode/...`, permission auto-rejected) instead
   of reviewing. Contributing environment bug: `toolEnv()`
   spreads `process.env` wholesale, so the desktop app's
   managed `OPENCODE_CONFIG` (V2 permissions) leaks into the
   headless V1 CLI launch — the documented workaround is
   `env -u OPENCODE_CONFIG` by hand (spiral-orchestrate skill).
   Fix in the runner, not by convention:
   - strip `OPENCODE_CONFIG` from the environment of headless
     **opencode** launches (`harnessLaunchEnv`, exported and
     unit-tested);
   - the review prompt gains an explicit no-global-config rule
     (never read `~/.config/opencode` or any home-directory
     config; agent definitions needed are in `.agent/trusted/`
     and the worktree; a rejected tool call means continue with
     in-worktree files, never probe the path that rejected it);
   - `review()` retries once on a missing verdict with a strict
     reminder appended, so one derailed attempt no longer costs
     the whole dispatch (each attempt spend-logged).
2. **Bot voice.** The bot prompt/comment layout was adapted
   from OpenChamber (`Code Review Summary`, `For the
   maintainer:`). Revoice to Spiral's ethos — independent and
   principled, numbers not adjectives, built to be inspected,
   human in command — in the agent prompt and the comment
   template (`Spiral review` heading, `Bottom line:` decision
   line), keeping every functional contract identical: verdict
   enum, labels, marker format/final line, reviewed-head
   pinning, length budgets, delta mode. The workflow's
   heading/verdict-line checks move with the template; the
   sibling site repo (`spiralbrowser.com`) gets the same
   revoicing in its own PR under this task (same contracts,
   site rubric), recorded in the Result.

Out of scope: changing verdict taxonomy, labels, marker
format, model routing, or the dispatcher harness set;
`bin/spiral-dispatch-local.sh` (already unsets the variable).

## Result

Claimed 2026-12-20, based on `main` @ `cb0fe47` (post-#104).
Worktree `spiral-wt/M3-18-bot-voice`.

Landed as scoped:

- `harnessLaunchEnv` (env.mjs) strips `OPENCODE_CONFIG` for
  headless opencode launches; both spawn sites use it.
  Unit-tested (opencode strips, other harnesses keep).
- `agents/prompts/review.md` gains the no-global-config rule;
  `review()` retries once on a missing verdict with
  `REVIEW_RETRY_REMINDER` appended (unit-tested content),
  each attempt spend-logged, stale verdict file removed
  before the retry.
- Bot revoice (engine repo): prompt ethos paragraph, comment
  template (`<h3>Spiral review</h3>`, `**Bottom line:**`,
  measured-language instruction, sign-off line before the
  marker), workflow heading/verdict-line checks updated to
  match. Marker format, verdict enum, labels, and status
  semantics unchanged. Site repo twin PR carries the same
  template/workflow changes under its own rubric.

Commands run, with outcomes:

- `node --test scripts/agent-runner.test.mjs scripts/agent-runner-loop.test.mjs` — pass (59 pass, 2 skipped, 0 fail).
- `actionlint .github/workflows/pr-review.yml` — clean.
- `bash scripts/doctor.sh` — healthy.
- `just check` — ALL GREEN.
- Ratchet vs merge-base — no new findings (verified at PR time).

Cross-vendor review round 1 (DeepSeek) caught a real break:
`agent-review-tiers.test.mjs` greps the review launch line,
which the retry loop renamed — CI's script-tier step would
have gone red while `just check` stayed green. Fixed by
updating the grep expectation (owns widened above) and
dropping the leading newlines from the retry reminder
(Windows argv safety). Full node suites re-run green below.

Left open, no silent drops: the retry only fires on a
*missing* verdict — a reviewer that writes a verdict after
partial derailment still posts it (by design: verdict quality
is the human/dispatcher call, not the runner's). `STATE.md`
untouched per AGENTS.md §4.5.
