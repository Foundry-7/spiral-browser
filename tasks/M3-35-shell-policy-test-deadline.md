---
id: M3-35
title: Confined renderer launches on Windows must not take seconds
status: claimed
branch: task/M3-35
agent: claude-code/claude-opus-5-6
depends_on:
  - M3-34
owns:
  - crates/spiral-browser/tests/shell_security_policy.rs
  - crates/spiral-sandbox-winlaunch/
  - docs/decisions/0028-windows-applicator-winlaunch.md
  - tasks/M3-35-shell-policy-test-deadline.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test shell_security_policy --test agent_trust_from_origin"
  - "cargo test -p spiral-sandbox-winlaunch --test winlaunch_spawn"
  - "just check"
---

# M3-35 — Confined renderer launches on Windows must not take seconds

**Scope widened 2026-12-23 (owner approved).** Filed as a test
deadline problem. Since M3-27, `agent_trust_from_origin` launches
confined renderers too and fails its 15 s call limit on
`windows-latest` on several branches and on `main` (run
51002562056), so the launch itself is now in scope.

Found during M3-34 slice 3 (PR #134). In four parallel runs of
`shell_security_policy` on a fresh `windows-latest` runner (run
50941111544), the first failed: `drive_until_settled` hit its own
20 s deadline in
`seeded_hsts_store_upgrades_http_navigation_to_https`. The other
three runs, and the full CI run on the same commit, passed.

The likely cause is slow first AppContainer spawns (ADR 0028), but
that is **not confirmed**: no timing was recorded for the failed
run.

## Goal

1. Measure where the time goes on a cold runner (helper start,
   renderer spawn, handshake, navigation) before changing anything.
2. If it is spawn cost, make the deadline fit the measurement or
   serialise the first spawn. If it is a hang, fix that instead;
   do not hide it behind a longer deadline.
3. The shell's own 30 s navigation timeout
   (`window.rs::drive_navigation`) must still fail a stuck
   navigation with a useful error, not the test's bare panic.

## Integration sketch

`RendererHost` → `spawn_confined` → `spiral-sandbox-winlaunch`
(`setup_appcontainer`): the helper adds access entries for the
per-launch AppContainer SID, then creates the child. The boundary is
the child's file access. This task may change how an entry is
written, never which entries are granted or to whom.

## Reachability

Every confined launch on Windows. The tests drive `ShellApp::navigate_to` → `RendererHost`
→ `spiral-renderer`, the path `main.rs --window` uses.

## Verification

- Repeat the suite in parallel on a fresh `windows-latest` runner,
  first run included, and record the timings in the Result.

## Result

_Not started._
