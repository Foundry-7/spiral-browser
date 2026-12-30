# ADR 0029 — GitHub App review bot

- **Date:** 2026-12-20
- **Status:** Accepted (implemented by M3-17; App installation is the owner-operated P0)
- **Task:** M3-17

## Context

Cross-vendor review dispatch (`scripts/agent.sh review`) runs
subscription CLIs on the owner's machine. On 2026-12-20 it
failed three different ways in one afternoon: Antigravity
quota exhausted (HTTP 429, ~90h reset), Claude Code not logged
in on this host, and OpenCode's managed config breaking the
headless CLI until one environment variable was unset. The
reviews themselves (DeepSeek via OpenRouter) were fine; the
*transport* was the fragile part. OpenChamber's repository
runs the same problem as a GitHub App bot (`pr-review.yml` +
`openchamber-bot[bot]`): workflows on GitHub-hosted runners
mint scoped app tokens, a read-only agent reviews a
head-pinned context bundle, and the workflow posts a
structured verdict. Spiral already adopted half of that system
in M3-14 (deterministic contributor intake, modelled on
OpenChamber's); this ADR adopts the review half.

## Decision

1. **Review-only GitHub App bot.** App `spiral-bot` (slug)
   installed on this repository and on the sibling marketing
   site repo `Foundry-7/spiralbrowser.com` (same workflows
   adapted there — site rubric, its own `pr-review`
   environment with a main-branch deployment policy, PR #19
   in that repo); permissions Contents read, Pull requests
   write, Issues write, Metadata read, Commit statuses write.
   No webhook server: Actions triggers
   (`pull_request_target`, comment commands) drive everything,
   and the workflow mints short-lived installation tokens via
   `actions/create-github-app-token` (SHA-pinned).
2. **Read-only reviewer agent**
   (`.opencode/agent/spiral-review-bot.md`, base checkout):
   read/grep/glob only; no shell, `gh`, network, or token in
   its environment. It reviews a workflow-fetched bundle
   (`.spiral-context/`: PR metadata/markdown, patch with
   per-file fallback, head files ≤1MB, linked issues, and the
   claiming task file) and emits exactly one comment ending in
   `<!-- spiral-review-meta {"head":…, "verdict":…} -->`. The
   workflow machine-verifies marker, reviewed HEAD, and
   verdict consistency before posting as the bot.
3. **Verdicts and status.** `pass | needs-evidence | blocked`
   (plus workflow-owned `human-review-required`) map to
   `review:ready|needs-evidence|blocked|human-required`
   labels. The required `review/cross-vendor` commit status is
   posted only when the reviewer maker differs from the author
   maker (author maker from the `vendor:` label, else
   maintainer ⇒ meta, else contributor). Model routing by that
   label over one OpenRouter key: DeepSeek V4.1 Flash default,
   Ember 1.1 when the author maker is DeepSeek — cross-vendor
   by construction in both directions, at ~$0.005/review.
4. **Scope: all PRs, lane-relaxed.** Maintainer authors
   (`maintain`/`admin`) skip linked-issue/product-decision
   findings; trusted contributors (`.github/trusted-contributors`,
   read from base) likewise on product decisions; contributors
   get the full contract. Deterministic evidence checks from
   the base `pr-checks.cjs` gate contributor reviews (no
   review while intake would fail; waivers honoured).
   `dependabot[bot]` auto-reviews are skipped.
5. **Trust boundary.** PRs touching review-policy or
   CI-gate files (AGENTS.md, CONTRIBUTING.md, workflows,
   `pr-checks.cjs`, bot agent/skill, dispatcher and audit
   scripts, `ci-tier.sh`) are skipped by automation
   (`review:human-required`): automation never clears changes
   to its own policy. Manual commands require write access.
   Push-triggered re-reviews throttle to 15 min; drafts clear
   labels and skip. The local dispatcher path remains as
   fallback for `review:automation-failed` and
   `review:human-required` heads: it reviews fresh and posts
   the cross-vendor status the bot withheld or could not post.
6. **Secrets / environment protection** (amends AGENTS.md §6
   for this workflow only): the app private key and the
   OpenRouter key live as **environment secrets** on a
   `pr-review` GitHub Environment (main-branch policy, no
   required reviewers). Jobs reference the environment; tokens
   are minted per-step at least privilege, scoped to
   Contents/Pull-requests/Issues/Statuses as the step needs,
   and the app token never reaches the agent process (the
   OpenRouter key is in the review step's env for provider auth
   only; the agent's read/grep/glob tools cannot read it).
   Runners stay
   GitHub-hosted; no workflow runs on a self-hosted runner.
   Until the environment secrets exist, both bot workflows
   no-op cleanly (`configured=false`), so this lands safely
   before the App is created.
7. **Actions event policy (found live, 2026-12-20).** GitHub
   blocks `pull_request_target` on public repositories by
   default since 2026-12-02: runs end in `startup_failure`
   with zero jobs unless a repo Actions policy names the
   workflow path and allows the event. Both repos carry one
   (spiral-browser policy extended from the M3-14 intake
   policy; spiralbrowser.com policy created for the bot
   workflows), each restricted to the bot/intake workflow
   paths and the events `pull_request_target`,
   `issue_comment`, `pull_request_review_comment` (the
   spiral-browser policy additionally allows `push` and
   `workflow_dispatch` for the merge-conflict labeller, per
   the M3-44 paragraph below). Without
   it, manual commands still work but automatic reviews
   silently never start — the symptom that surfaced this.
   Environment branch policies do not substitute for it.
   The rule is an **allowlist over every event the targeted
   files declare**, not just `pull_request_target`: an event
   omitted from `allowed_events` fails at startup with zero
   jobs. That omission broke the merge-conflict labeller
   (M3-44): `label-merge-conflict.yml` is named in policy
   36679, which allowed only the three PR-comment events, so
   its `push` and `workflow_dispatch` runs ended in
   `startup_failure` on every push to `main` from 2026-12-20
   while its `pull_request_target` runs succeeded. Adding an
   event to a targeted workflow, or targeting a file that
   declares one, requires adding that event to the policy in
   the same change (owner action in Settings → Actions →
   Policies, or the REST API). `owner-approval-reset.yml`
   declares only `pull_request_target`; it is now also
   targeted by policy 36679 (added 2026-12-25) so its
   label-removal job cannot be default-blocked at startup
   on fork PRs, where a startup failure would leave a stale
   `owner:approved` label on a new head. On same-repo PRs
   its job is created and skips via the label `if:`
   condition when the label is absent.

## Consequences

- Reviews no longer depend on the owner's machine being awake,
  logged in, or under quota; cost is pay-per-review OpenRouter
  spend (visible per run in the step summary: model, duration,
  verdict) plus free public-repo Actions minutes.
- The bot is a new trust-boundary actor: prompt injection via
  PR content is the standing risk, mitigated by the read-only
  tool surface, base-only policy files, marker verification,
  sensitive-file skip, and the maintainer merge decision
  remaining human. The prompt is versioned in-repo; changing
  it requires human review by construction (rule 5).
- Internal task-loop PRs gain reviews from ~30s of gate work
  instead of a dispatcher round-trip; the dispatcher remains
  the fallback and the fix-round driver (same-maker fixes are
  re-reviewed by the bot on the next push).

## Alternatives considered

- **Status quo (local dispatcher only):** rejected — measured
  fragility above; quota failures block merges on a schedule
  the owner does not control.
- **GitHub-hosted workflow with a PAT / GITHUB_TOKEN only:**
  rejected — no distinct bot identity, coarse permissions,
  token lifetime/rotation burden; the App's scoped,
  short-lived installation tokens are strictly better.
- **Webhook server:** rejected — an always-on service to
  operate for what Actions triggers already provide.
- **Fixer/mention bot (v1):** deferred — review-only first;
  even OpenChamber's current main carries no mention-to-fix
  workflow. Revisit after the review bot proves out.
- **Ember-only reviewer:** rejected — same-maker as the
  majority of internal PR authors, so it could never post the
  required cross-vendor status for them (rule 3 routing
  keeps Ember for the DeepSeek-authored direction instead).

## Amendment (2026-12-21, design audit D1)

Rule 3 is narrowed. The bot posts `review/cross-vendor` only on
maintainer-authored PRs (admin/maintain role) whose routed
reviewer maker differs from the author maker. On a contributor PR
the model reads author-controlled text, so a prompt-injected
`pass` would have satisfied a required check; "contributor" is
also not a maker, so it never proved cross-vendor review. The
verdict stays an advisory label there and a maintainer posts the
status (or runs `scripts/agent.sh review`). The workflow also
scans the review for the OpenRouter key and credential-shaped
strings before posting, and refuses on a hit. Residual risk,
recorded: the key is still in the model process's environment,
confined only by opencode's read permissions; moving it behind a
local proxy is follow-up work (task M3-23).

## Amendment (2026-12-22, review by risk)

Rule 3 is narrowed again, for maintainer-authored PRs:

- **Critical tier: the bot may block, not pass.** `spiral-review`
  sent sandbox, IPC, network and CI changes to Claude or Gemini, but
  the bot ignored the tier. DeepSeek V4.1 Flash, with read-only
  tools, passed the renderer socket broker (#132 to #136). The bot
  still reviews these PRs and posts a failure when it finds a
  defect. A pass comes from `scripts/wave.sh review <pr>`
  (`sweep` runs it on every PR that lacks a verdict), whose
  reviewers can run the accept commands.
- **No `vendor:` label, no pass.** An unlabelled maintainer PR was
  assumed to be Meta's work. #132 to #140 carried no label, and
  M3-34 was written by Claude. After adding the label, comment
  `/review`.

The tier comes from `reviewTier` in `scripts/agent/agent.mjs` for both
the bot and `wave.sh`. The bot's rules are in
`.github/scripts/review-routing.cjs`.

This gives back some of what this ADR gained: critical PRs need the
owner's machine again. To keep a quota or login failure from blocking
merges, `wave.sh` falls back to the cheap models when Gemini and
Claude give no verdict, and says so on its final line, so the owner
knows before applying `owner:approved`.

## Amendment (2026-12-29, M3-30 rebase throttle)

Rule 5's push throttle now makes a tree-aware decision in
`.github/scripts/review-throttle.cjs`. Outside the existing 15-minute
window, or when the comparison data is unavailable, a synchronize reviews
normally. Within the window, the same head SHA skips as a duplicate; a
different head with the same Git tree reuses the last bot verdict; and a
different tree always reviews, regardless of the previous review's age.
The script reads the latest `spiral-bot[bot]` metadata comment and the
`commits/<sha>` tree SHAs, failing closed to a fresh review when metadata
or a tree cannot be read. If the throttle process itself fails, the
workflow logs the error and emits the same fresh-review decision rather
than leaving the head without a verdict path.

For reuse, the workflow writes a new structured bot comment whose marker
names the current head and the reused verdict. The existing verify/enforce
step then applies the same verdict label and `review/cross-vendor` status
policy to that head. OpenCode installation, context collection and the
model call are skipped, so reuse spends no model tokens. Contributor,
critical-tier and same-maker status restrictions are unchanged.

## Amendment (2026-12-30, M3-23 model key isolation)

The OpenRouter key no longer enters the review model's process environment.
A `review-key-proxy` step starts `.opencode/review-key-proxy.mjs`, a loopback
HTTP proxy holding `OPENROUTER_API_KEY`, with `REVIEW_MODEL` and
`REVIEW_FALLBACK_MODEL` as its model allowlist. The proxy mints a throwaway
256-bit per-run token and writes only that token (`REVIEW_PROXY_TOKEN`) and an
opencode provider config (`OPENCODE_CONFIG_CONTENT`: the OpenRouter provider's
`baseURL` at `http://127.0.0.1:<port>/api/v1` and `apiKey` from
`{env:REVIEW_PROXY_TOKEN}`) to `$GITHUB_ENV`. It accepts only
`POST /api/v1/chat/completions` with the run token and an allowlisted model,
replaces the bearer token with the real key, and forwards to
`https://openrouter.ai/api/v1/chat/completions`. Bad tokens, other paths,
unlisted models and requests over the per-run budget (80 by default) are
refused before any upstream call.

The `Review pull request` step receives no `OPENROUTER_API_KEY`; it fails
closed if the variable is present in its environment or the proxy variables
are missing, and logs only environment variable names so a hosted run shows
the key's absence. It passes `--title` to `opencode run` so opencode makes no
auxiliary title-model request through the proxy. An always-run
`Stop review key proxy` step tears the proxy down and prints its log. The
pre-post secret scan remains in the post step. Static proof is
`.opencode/check-review-workflow.py`, and proxy behaviour is tested in
`.opencode/review-key-proxy.test.mjs`.

## Provenance

Workflow structure, gate/safety/throttle patterns, and the
agent-prompt skeleton adapted from OpenChamber's
`pr-review.yml` / `pr-review-bot` agent (openchamber/openchamber);
Spiral's intake (M3-14, ADR 0027), `spiral-review` skill, task
contract, and cross-vendor status semantics are Spiral's own.
