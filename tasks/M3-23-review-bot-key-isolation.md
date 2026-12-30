---
id: M3-23
title: Review bot runs without the model key in its environment
status: claimed
branch: task/M3-23
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-17
owns:
  - .github/workflows/pr-review.yml
  - .opencode/
  - docs/decisions/0029-github-app-review-bot.md
  - tasks/M3-23-review-bot-key-isolation.md
  - CHANGELOG.md
accept:
  - "python3 -c \"import yaml; yaml.safe_load(open('.github/workflows/pr-review.yml'))\""
  - "grep -q 'review-key-proxy' .github/workflows/pr-review.yml"
  - "bash scripts/audit-doc-drift.sh"
---

# M3-23 — Review bot runs without the model key in its environment

Follow-up recorded in the ADR 0029 amendment (audit finding D1).
The review model runs with `OPENROUTER_API_KEY` in its process
environment; its `read` tool is confined to the checkout only by
opencode's permission layer. PR #112 added a pre-post secret scan
and removed the bot's power to satisfy the required status on
contributor PRs; this task removes the key from the model's reach.

## Goal

A `review-key-proxy` step starts a loopback HTTP proxy (a small
script from the base checkout, or a pinned vetted tool) that holds
the key and forwards only to the OpenRouter chat endpoint with an
allowlisted model; opencode is pointed at the proxy with a
throwaway per-run token. The opencode process environment contains
no secret. The proxy enforces a request budget per run.

**Owner-gated:** touches a workflow that handles secrets
(AGENTS.md §6). The PR needs the owner's review and
`owner:approved`; the bot skips it as `review:human-required`.

## Integration sketch

`pr-review.yml` review job → proxy step (key in its env only) →
`opencode run` with `OPENROUTER_BASE_URL=http://127.0.0.1:<port>`
and a per-run token → proxy checks the token, path and model →
OpenRouter. Boundary: untrusted PR content ↔ repository secret.

## Reachability

Workflow-only. **When claiming:** replace the `grep` accept with a
check that proves the key left the model's environment (review
finding on PR #114), e.g. a step that fails if the opencode step's
environment names `OPENROUTER_API_KEY`. Proof on a live run: the job log shows the opencode
step's environment without `OPENROUTER_API_KEY` (print the variable
names, never values) and a completed review.

## Result

_Not started._
