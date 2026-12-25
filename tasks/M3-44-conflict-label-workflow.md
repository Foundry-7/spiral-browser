---
id: M3-44
title: The merge-conflict label workflow fails on every push to main
status: claimed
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

_Not started._
