---
id: M3-35
title: Shell security-policy tests must tolerate a cold Windows runner
status: todo
branch:
agent:
depends_on:
  - M3-34
owns:
  - crates/spiral-browser/tests/shell_security_policy.rs
  - tasks/M3-35-shell-policy-test-deadline.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test shell_security_policy"
  - "just check"
---

# M3-35 — Shell security-policy tests must tolerate a cold Windows runner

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

## Reachability

Test-only. The tests drive `ShellApp::navigate_to` → `RendererHost`
→ `spiral-renderer`, the path `main.rs --window` uses.

## Verification

- Repeat the suite in parallel on a fresh `windows-latest` runner,
  first run included, and record the timings in the Result.

## Result

_Not started._
