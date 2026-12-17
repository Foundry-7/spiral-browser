---
id: M1-04
title: Strengthen the orphan-exports audit (scope and self-test)
status: claimed
branch: task/M1-04
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M0-03
owns:
  - scripts/audit-orphan-exports.sh
  - AGENTS.md
  - docs/architecture.md
accept:
  - "bash scripts/audit-orphan-exports.sh --self-test"
  - "bash scripts/audit-orphan-exports.sh"
  - "just check"
---

# M1-04 — Strengthen the orphan-exports audit

Known weaknesses (cross-vendor review, PR #7 round 1): the audit only
scans `lib.rs` for capitalised `pub` items, so lowercase `pub fn`s are
never checked; a crate's own `tests/` count as consumers, so a symbol
named only by a surface test reads as "wired" (the AGENTS.md definition
requires a consumer outside the home crate — surface tests only count
until this task lands an exclusion or a stricter mode); and the header
comment's consumer definition disagrees with the implementation's
`src/` exclusion.

Fix: scan module files (not just `lib.rs`) for all `pub` items, add a
`--self-test` mode that builds a temp fixture workspace with a known
orphan (lowercase `pub fn`, unconsumed) and a known wired symbol and
asserts the audit flags exactly the orphan, and align the header
comment with the real consumer definition. Keep the default-mode exit
contract (0 clean / 1 orphans / 2 usage) so `just check` and CI are
unaffected.
