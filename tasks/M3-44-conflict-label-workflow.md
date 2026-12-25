---
id: M3-44
title: The merge-conflict label workflow fails on every push to main
status: blocked
branch: task/M3-44
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-17
owns:
  - .github/workflows/label-merge-conflict.yml
  - docs/decisions/0029-github-app-review-bot.md
  - tasks/M3-44-conflict-label-workflow.md
  - CHANGELOG.md
accept:
  - "gh run list --workflow label-merge-conflict.yml --event push --limit 1 --json conclusion --jq '.[0].conclusion' | grep -qx success"
  - "just check"
---

# M3-44 — The merge-conflict label workflow fails on every push to main

`label-merge-conflict.yml` ends in `startup_failure` on every push to
`main`: 20 of the 20 push runs in the last 100 (2026-12-22), since
2026-12-20. The other 80, all `pull_request_target`, succeed. So a
merge that puts other PRs in conflict never labels them.

Cause not known. GitHub reports only "workflow file issue". The
repository allows all actions and requires SHA pins; both pins in the
file are full SHAs and work on `pull_request_target`.

## Goal

A push to `main` runs the job and labels open PRs that now conflict.
The workflow keeps its least-privilege token (ADR 0029).

## Integration sketch

Push to `main` → `label-merge-conflict.yml` → app token from the
`pr-review` environment → label. Boundary: workflow secrets. The
change is **owner-gated**: the review bot skips workflow files.

## Reachability

Not part of the browser. The accept command reads the first push run
after the merge, so this task is confirmed on `main`, not in its PR.

## Result

Cause found: the repository Actions event policy, not the
workflow file. Policy 36679 ("Allow contributor intake
pull_request_target", read via
`GET /repos/Foundry-7/spiral-browser/actions/policies/36679`)
targets `.github/workflows/pr-intake-contributor.yml`,
`.github/workflows/pr-review.yml` and
`.github/workflows/label-merge-conflict.yml`, and allows only
`pull_request_target`, `issue_comment` and
`pull_request_review_comment`. That list is an allowlist: an
event it omits ends at startup with zero jobs. The labeller
also declares `push` and `workflow_dispatch`, so both fail on
every trigger while `pull_request_target` succeeds. Live
evidence (read-only `gh` calls, nothing written):

- `gh run list --workflow label-merge-conflict.yml --event push
  --limit 3` — three latest push runs all `startup_failure`
  (run 51781164994 and predecessors); its `pull_request_target`
  runs on the same day conclude `success`.
- Run 51781164994 has zero jobs
  (`GET .../actions/runs/51781164994/jobs` → `total_count: 0`),
  the startup-failure signature.
- Policy 36679 `allowed_events` per the API above omits `push`
  and `workflow_dispatch`; the two other targeted files declare
  only `pull_request_target`/`issue_comment`/
  `pull_request_review_comment`, so they are unaffected.
  `owner-approval-reset.yml` declares only
  `pull_request_target` and is not targeted; its runs skip
  cleanly under the default block.

In-repo changes (complete; the fix itself is an owner action
outside the tree):

- `docs/decisions/0029-github-app-review-bot.md` rule 7 now
  records that the policy allowlist must cover every event a
  targeted file declares, names this incident, and notes the
  management action (Settings → Actions → Policies or the REST
  API) that must land in the same change as any new event.
- `.github/workflows/label-merge-conflict.yml` header now
  states the same constraint next to the trigger list.
- `CHANGELOG.md` Fixed entry.

Commands run, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `actionlint .github/workflows/label-merge-conflict.yml` —
  clean (no output).
- `just check` — ALL GREEN (fmt, clippy, workspace tests,
  build, orphan-exports and doc-drift audits).
- First accept command — **not passing, by design**: it reads
  the first push run on `main` after the policy fix, which has
  not happened yet. It currently returns `startup_failure`.

Blocked on: the owner (repository admin) updating policy 36679
to add `push` and `workflow_dispatch` to `allowed_events` —
Settings → Actions → Policies → "Allow contributor intake
pull_request_target", or
`gh api -X PATCH repos/Foundry-7/spiral-browser/actions/policies/36679`
with the extended list. No code path in this repository can
perform that change; `owns:` cannot contain it. After the
owner lands it, the next push to `main` runs the job, and this
task flips to `done` once the accept command below exits 0.
No leftovers: the in-repo documentation is complete, and the
remaining step is the policy edit recorded here.
