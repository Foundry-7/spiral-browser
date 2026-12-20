---
id: M3-18
title: Dispatcher hardening (DeepSeek derailment) + Spiral-voiced review bot prompt
status: claimed
branch: task/M3-18-bot-voice
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on: []
owns:
  - scripts/agent/agent.mjs
  - scripts/agent/env.mjs
  - scripts/agent-runner.test.mjs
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
