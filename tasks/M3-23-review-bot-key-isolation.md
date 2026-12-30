---
id: M3-23
title: Review bot runs without the model key in its environment
status: done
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
  - "python3 .opencode/check-review-workflow.py"
  - "node --test .opencode/review-key-proxy.test.mjs"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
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

Workflow-only, no binary path: a ready PR review run in `pr-review.yml` →
`review` job → `Start review key proxy` (`review-key-proxy` step, key in its
env only) starts `.opencode/review-key-proxy.mjs`, which writes only
`REVIEW_PROXY_TOKEN` and `OPENCODE_CONFIG_CONTENT` to `$GITHUB_ENV` →
`Review pull request` (`review-run` step, no `OPENROUTER_API_KEY`) runs
`opencode run` against the loopback proxy for `POST /api/v1/chat/completions`
→ proxy checks the run token, path, allowlisted routed model and request
budget, then forwards to `https://openrouter.ai/api/v1/chat/completions` →
`Verify and enforce review verdict`. `Stop review key proxy` tears the proxy
down in an always-run step. Static proof:
`python3 .opencode/check-review-workflow.py`; proxy behaviour:
`node --test .opencode/review-key-proxy.test.mjs`.

## Result

Done 2026-12-30.

- Added `.opencode/review-key-proxy.mjs`: a loopback HTTP proxy that
  holds `OPENROUTER_API_KEY`, mints a 256-bit per-run token, writes
  only `REVIEW_PROXY_TOKEN` and `OPENCODE_CONFIG_CONTENT` to
  `$GITHUB_ENV` (opencode config points the `openrouter` provider at
  `http://127.0.0.1:<port>/api/v1` with `apiKey` from
  `{env:REVIEW_PROXY_TOKEN}`), and accepts only
  `POST /api/v1/chat/completions` with the run token and a model from
  `REVIEW_MODEL`/`REVIEW_FALLBACK_MODEL`. It forwards to
  `https://openrouter.ai/api/v1/chat/completions` with the real key,
  enforces an 80-request default budget (`REVIEW_PROXY_MAX_REQUESTS`),
  and refuses bad tokens, other paths, unlisted models and over-budget
  requests before any upstream call. The budget is checked again in the
  same synchronous block after the body and model are validated, before
  the counter increments and the request is forwarded, so concurrent
  requests with bodies in flight cannot overspend it.
- Updated `.github/workflows/pr-review.yml`: new `Start review key proxy`
  (`review-key-proxy`) step is the only step that starts the model path
  whose env names `OPENROUTER_API_KEY`; `Review pull request`
  (`review-run`) no longer names the key, fails closed if
  `OPENROUTER_API_KEY` is present or the proxy variables are missing,
  prints only environment variable names, and runs `opencode run --title
  ...` against the proxy. The pre-existing `Post review` step still names
  `OPENROUTER_API_KEY` for its pre-post secret scan, but does not start
  opencode. An always-run `Stop review key proxy` step kills the proxy
  and prints its log; the sensitive-file skip pattern now includes
  `.opencode/review-key-proxy`.
- Added colocated proxy tests `.opencode/review-key-proxy.test.mjs` and
  the static workflow-environment proof
  `.opencode/check-review-workflow.py`; replaced the old grep accept
  with both checks. Recorded the decision in ADR 0029 and CHANGELOG.
- Exact commands run, with outcomes:
  - `bash scripts/doctor.sh` — healthy.
  - `python3 -c "import yaml; yaml.safe_load(open('.github/workflows/pr-review.yml'))"`
    — passed, no output.
  - `python3 .opencode/check-review-workflow.py` — `OK (opencode step
    environment names no OpenRouter key)`.
  - `node --test .opencode/review-key-proxy.test.mjs` — 10 passed, 0
    failed (valid forwarding, token/path/method/body/model rejections,
    sequential and concurrent delayed-body budget, upstream failure,
    parsing helpers, config, GITHUB_ENV handoff).
  - `bash scripts/audit-doc-drift.sh` — `OK: 0 doc-drift findings across
    19 check(s)`.
  - `actionlint .github/workflows/pr-review.yml` — clean, no output.
  - `git diff --check` — clean, no output.
  - `node .agent/e2e.mjs` (temporary local probe, deleted before hand-in)
    — actual `opencode` 1.19.6 through the proxy to a loopback mock
    upstream sent one `POST /api/v1/chat/completions` for
    `~deepseek/deepseek-flash-latest` with the real key in the upstream
    `Authorization` header; `OPENROUTER_API_KEY` was absent from the
    opencode env, no title-model request was made, and the secret did
    not appear in stderr.
  - `just check` — ALL GREEN (fmt, clippy, workspace tests, build,
    wiring, tool-coverage, doc-drift).
- Left over: no unshipped code. Hosted live-run proof (a GitHub job log
  showing the review step's environment variable names without
  `OPENROUTER_API_KEY` plus a completed review) was not run in this
  headless round because the workflow is owner-gated and no push/gh is
  allowed; the review step's runtime guard and name-only log make that
  evidence available on the next hosted review after merge. This task
  file (`tasks/M3-23-review-bot-key-isolation.md`) owns the review
  workflow; no separate follow-up task file is needed for the code.
