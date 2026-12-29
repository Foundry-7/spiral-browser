---
id: M3-106
title: Winlaunch sweep test flake — killed-helper residue sometimes survives the next launch
status: claimed
branch: task/M3-106
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-48
owns:
  - crates/spiral-sandbox-winlaunch/
  - tasks/M3-106-winlaunch-sweep-flake.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn killed_helper_residue_is_swept_by_the_next_launch"
  - "just check"
---

# M3-106 — Winlaunch sweep test flake

Observed 2026-12-28: the `test-windows` job on PR #209
(run 52341049237, first attempt) failed
`killed_helper_residue_is_swept_by_the_next_launch`
(`crates/spiral-sandbox-winlaunch/tests/winlaunch_spawn.rs`):
"sweep left the dead helper's registry entry". The
identical head passed on re-run, and the same winlaunch
code (merged in #197 / M3-48) passed Windows CI on PRs
#207 and #208 earlier the same day. One failure in the
four Windows runs of that code that day; root cause not
yet determined — candidates are a genuine race in the
sweep (kill visibility, registry-entry lifetime under
the retained-entry rewrite from M3-48) or test
synchronisation (the sweep racing the next launch's
registration).

## Goal

1. Reproduce under repetition on Windows (loop the
   single test; record a failure rate, not an anecdote).
2. Determine whether the race is in the product sweep
   or the test's synchronisation, with evidence.
3. Fix at the determined layer: sweep correctness
   stays compatible with M3-48's retained-entry design
   (no delete/recreate window); test sync fixes must
   make the test wait on observable conditions, never
   on sleeps. Changing the assertion to match broken
   behaviour is not a fix — if the sweep itself is
   wrong, M3-48's design gets the correction and this
   task records why.

## Reachability

`spiral-sandbox-winlaunch` launch path (Windows
renderer spawn): a killed helper's live-registry entry
must be swept by the next launch or stale entries
accumulate and can be mistaken for live renderers.
Covered by `winlaunch_spawn` on Windows CI
(`test-windows`).

## Result

_Not started._
