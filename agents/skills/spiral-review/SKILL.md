---
name: spiral-review
description: Cross-vendor pull-request review for Spiral Browser - the rubric (correctness, tests, scope, claims discipline, security/runner safety) and how to post the verdict (review comment plus the review/cross-vendor commit status). Use when asked to review a PR written by another agent vendor.
---

# Cross-vendor PR review

Provenance (ADR-0009): adapted from Last Light's `ll-review` skill.

You review a PR **written by a model from a different maker** than
yours: check the PR's `vendor:<maker>` label against the maker of
the model you are running (see `[model_makers]` in
`agents/toolchain.toml`); if they match, stop and say so. This works
the same in a desktop app as in a headless run. Be concrete: file,
line, failure scenario. Never approve something you did not check.

## Headless (bash scripts/agent.sh review)
The runner checks out the head, writes the PR to `.agent/pr.json`
and `.agent/pr.diff`, and posts your verdict for you. Read those
instead of using `gh`, run the checks, apply the rubric, and write
`.agent/verdict.md`: first line exactly `APPROVE` or
`REQUEST CHANGES`, then the body described under Verdict. Don't post
anything yourself. `--agent auto` picks a reviewer from a different
maker: the cheapest with enough headroom for docs and code reviews,
and the one with the most headroom for critical reviews (see the
tiers below). The PR body also carries a **Runner verification**
table (the accept commands as the runner ran them after hand-in; CI
runs the full check); it is evidence, not a substitute for running
the checks yourself. The runner refuses the harness's heavy model
for a review unless `--allow-heavy-review` is passed, and appends
the measured `Spend:` line to your comment.

## Review tiers (review by risk)
The runner picks the tier from the changed files (`reviewTier` in
`scripts/agent/agent.mjs`; `--effort` overrides) and tells you which
one applies:

| Tier | When | Reviewer (`--agent auto`) | Local `just check` |
|---|---|---|---|
| `review_docs` | only docs and records (`*.md`, `docs/`, `tasks/`) | DeepSeek Flash via OpenRouter | no: CI's required `check` covers it |
| `review` | code | Ember 1.1 via OpenRouter first, then the cheapest other maker with headroom (DeepSeek, Gemini via agy, Sonnet; Claude never reviews Anthropic PRs) | no: read CI's status; run accept commands and focused tests only |
| `review_critical` | `crates/spiral-sandbox/`, `spiral-ipc/`, `spiral-net/`, `spiral-network/`, `spiral-crypto/`, `spiral-context/`, `spiral-agent/`, `spiral-socket-handoff/`, `spiral-sandbox-winlaunch/`, the `spiral-browser` files behind those boundaries, `.github/`, `scripts/`, `agents/prompts/`, `agents/skills/`, `agents/toolchain.toml`, `.agents/`, `.claude/`, `.opencode/`, `Cargo.toml`/`Cargo.lock`, `deny.toml`, paths naming secrets/auth/egress/policy/sandbox | Gemini via agy, then Claude (never for Anthropic PRs); `wave.sh` falls back to a cheap model and says so | no: read CI's `check` status (`.agent/pr.json` `statusCheckRollup`); run it locally only if CI has not reported |

The review bot (`pr-review.yml`) can only read files, so on a critical
PR it may block but never pass: `scripts/wave.sh review <n>` gives the
review that can. The bot passes nothing without a `vendor:` label
(ADR 0029, amendment 2026-12-22).

Block only on real defects (a bug, a broken AGENTS.md rule, a
contradiction, a missing requirement), each with a failure scenario.
Wording, style and anything your sandbox can't check are notes.

## Contributor PRs (intake gate, ADR 0027)
Outside contributor PRs (author without maintain/admin permission) pass
deterministic intake first: the `contributor-intake` status plus
`needs-*` / `human-review-required` labels from
`.github/workflows/pr-intake-contributor.yml`. While intake fails on
the head you reviewed, REQUEST CHANGES naming the intake items; do not
approve over them, and do not re-litigate a check a maintainer waived
by removing its label (the marker comment is the record). A
`human-review-required` label means the critical tier applies and your
verdict must name the trust-boundary surface. Approval additionally
requires the symptom-traced bar: for a bug fix, trace the reported
symptom to the code path the PR changes and show that path no longer
produces it. "The diff looks right" is not evidence; and unverifiable
(needs a platform or account nobody here has) is not verified: say
which, and rest the verdict on the author's own evidence, named as such.
A finding earns its place only by moving the verdict or landing on the
requested-changes list; observations that do neither are noise, cut them.
After two REQUEST CHANGES rounds the runner tells you to block only
on defects that would break main, lose data or break a hard rule.

## Steps (desktop app / by hand)
```
gh pr view <n> --json title,body,files,headRefName
gh pr diff <n>
git fetch origin <branch> && git worktree add ../spiral-review/<n> origin/<branch>
cd ../spiral-review/<n>        # then read CI's check result; run just check only if CI has not reported
```
Also run the task's `accept:` commands from `tasks/<id>-*.md` if
the head branch is a task branch, and check the task spec against
the diff item by item.

## Rubric (block on any "must")
1. **Correctness (must)**: does the code do what the task says?
   Trace edge cases: empty inputs, limits, ordering, error paths.
2. **Tests (must)**: new behaviour has tests; bug fixes have
   regression tests; the tests would fail without the change.
3. **Scope (must)**: changes stay inside the task's `owns:`, or the
   task file explains why not. The task's own file (status/Result)
   is always in scope.
4. **Claims discipline (must)**: numbers in STATE.md/PLAN.md/PR body
   match what a harness actually ran; no invented targets or
   compliance percentages; vendor-reported figures labelled as such;
   novelty claims scoped and dated (ADR 0008).
5. **Security (must)**: no secrets committed; no `unsafe` added to
   engine crates; runner safety intact (no self-hosted runners in
   workflows — fork PRs execute only on ephemeral GitHub-hosted
   runners; workflow permissions stay `contents: read` unless a
   task says otherwise); no new network installs.
6. **Privacy by default (must)**: no telemetry or phone-home added;
   new storage is origin-partitioned; agent egress, if touched, is
   grant-checked and ledgered (ADR 0008 Pillar 1/3 gates).
7. **Records (must)**: the task Result has exact commands and
   outcomes. Task PRs don't edit `STATE.md` (the orchestrator does,
   per wave): don't block on a missing STATE update.
8. **Reachability and boundaries (must)** (ADR 0033): the task's
   `## Reachability` section matches the code: follow the stated
   call path from the `spiral-browser` binary (or the MCP handler)
   and confirm it reaches the new capability. Then ask the system
   questions a diff-local read misses: does this path bypass an
   existing boundary (renderer isolation, `spawn_confined`,
   `SecurityContext`, egress confinement, the trust × mode gate)?
   Does untrusted input (page bytes, page script, model output, PR
   text) reach the browser process or a secret? Is a leftover
   recorded without a `tasks/<id>` that owns it? Any yes blocks.
9. **Acceptance (must)**: at least one `accept:` entry proves the
   task's stated exit through the user- or agent-driven path; tests
   that only exercise a crate in isolation do not satisfy an exit
   phrased in terms of the shell, the renderer or the agent.
10. **Size (should)**: about 800 counted lines; above 1,500, ask for
    a split into follow-up branches unless the Result explains why
    the change cannot be cut.
11. **AU English (should)**: spelling in docs/comments/commits.

## Verdict
Every agent shares the owner's GitHub account, and GitHub ignores an
approval from the PR author, so post the verdict as a comment **and**
a commit status on the exact head you reviewed (the merge gate
checks the status):
```
sha=$(gh pr view <n> --json headRefOid -q .headRefOid)
gh pr review <n> --comment --body "<verdict: APPROVE or REQUEST CHANGES; what you ran, what you checked; blocking issues numbered with file:line and a failure scenario; nits>"
gh api repos/{owner}/{repo}/statuses/$sha -f context=review/cross-vendor -f state=success -f description="<vendor/model>: approve"
```
Use `state=failure` and `description="<vendor/model>: changes requested"`
to block. A new push changes the head, and every new head needs a
fresh review before merging, including an update from main; for
those a cheap reviewer suffices.

A REQUEST CHANGES verdict is fed back automatically:
`bash scripts/agent.sh fix <pr> --agent auto` sends the review body
(plus the failed CI log and any runner verification failure recorded
for that head — a check that failed only on the owner's machine,
with CI green, is recorded under `../spiral-wt/_verify/` and fed
back the same way) to a CLI of the same maker as the PR in a worktree
on the PR branch, which fixes, re-verifies and pushes. Only the
latest REQUEST CHANGES **on the PR's current head** feeds a fix: a
request attached to an older head, or one followed by a later
approval on the same head, counts as resolved or obsolete, so a
later CI-only fix round never reopens old review items (gh attaches
each review to the commit it reviewed, `commit.oid`; a review with
no oid fails closed and never feeds a fix). Number blocking issues
with `file:line` and a failure scenario so the fixing agent can act
on them, and put each verdict's evidence in the comment, not just
the first line. Re-review the new head afterwards.
Then remove your worktree: `git worktree remove ../spiral-review/<n>`.

## Done means
You ran what your tier asks for (the accept commands and focused
tests; CI's `check` result read, not re-run), and posted one verdict
comment with evidence plus the matching `review/cross-vendor`
status on the head SHA you reviewed.
