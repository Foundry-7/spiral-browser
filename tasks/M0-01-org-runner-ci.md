---
id: M0-01
title: Org transfer, spiral-macos runner, and CI on main
status: done
agent: opencode (Muse Ember 1.1)
branch: task/M0-03-consolidation
depends_on: []
owns:
  - .github/workflows/ci.yml
  - rust-toolchain.toml
accept:
  - "Repo lives at Foundry-7/spiral-browser; old URL redirects (done 2026-12-16)"
  - "gh api orgs/Foundry-7/actions/runners shows spiral-macos online (self-hosted, macOS, ARM64)"
  - "gh run list on main shows a completed successful `check` job"
  - "gh run list on main shows a completed successful `deny` job"
  - "Branch protection/ruleset on main requires check + deny + review/cross-vendor"
---

# M0-01 — Org transfer, spiral-macos runner, and CI on main

The repository has moved to the `Foundry-7` org (done). Remaining: the
owner generates an org runner registration token (GitHub → Foundry-7 →
Settings → Actions → Runners → New self-hosted runner → macOS / ARM64;
valid one hour), the agent registers `spiral-macos` from
`~/actions-runner-spiral` as a service against
`https://github.com/Foundry-7` with label `spiral-macos`, and the CI
workflow in M0-03 proves itself on a real run.

Runner safety: same-repo events only (workflow guard), `contents: read`,
no secrets. The runner executes owner-repo code on the owner's Mac —
the same posture already accepted for `ll-macos` and `miton-macos`.

Bootstrap exception: this task's CI file lands in the M0-03 PR because
neither half can be accept-verified alone.

## Result

- Transfer: completed and verified 2026-12-16 (secrets, branches intact).
- Runner registration: done 2026-12-16 — `spiral-macos` registered
  repo-scoped to `Foundry-7/spiral-browser`, running as a service,
  GitHub status online (labels self-hosted/macOS/ARM64/spiral-macos).
- CI evidence: PR runs 49782640848 (`3d5bf11`) and 49784325708
  (`5f0f5a7`) completed SUCCESS for `check` + `deny` on the runner.
  Remaining accept items: green run on `main` after M0-03 merges
  (ruleset already active requiring check + deny + review/cross-vendor).
- Main evidence: PR #7 auto-merged 2026-12-16T13:04:46Z under classic
  branch protection (initial ruleset replaced — rulesets do not consume
  user-posted commit statuses); main run 49803316768 SUCCESS
  (check + deny) on merge commit `ddaf960`. Accept complete.
