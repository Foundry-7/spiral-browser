---
id: M3-35
title: Confined renderer launches on Windows must not take seconds
status: done
branch: task/M3-35
agent: claude-code/claude-opus-5-6
depends_on:
  - M3-34
owns:
  - crates/spiral-browser/tests/shell_security_policy.rs
  - crates/spiral-sandbox-winlaunch/
  - docs/decisions/0028-windows-confinement-helper.md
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

Done 2026-12-23 (ADR 0028 amendment). It was launch cost, not a hang.

- **Measured** in run 51092228868: two fresh `windows-latest` runners
  on the old helper and two on the new one, with elapsed time now
  stamped on the helper's trace lines (`SPIRAL_WINLAUNCH_DEBUG=1`).
  Nearly all the time was permission writes on ancestor folders; the
  user's home alone took about 5 s.

  | | Old | New |
  |---|---|---|
  | Helper setup per launch | 7.6–12.7 s | 14–47 ms |
  | `agent_trust_from_origin` | fails at 15 s | 1.2–1.5 s |
  | `agent_session_isolation` | 59–67 s | 2.2–2.4 s |
  | `shell_security_policy` | 19–20 s | 0.5 s |
  | `page_script` | 34–44 s | 1.7–1.8 s |
  | `winlaunch_spawn` | 62–66 s | 3.3 s |

- **Fix:** ancestor and program grants change only the named object.
  Which entries are granted, and to whom, is unchanged.
- **Test:** `ancestor_grants_do_not_walk_the_subtree` fails on the old
  helper and passes on the new one. It also checks that the ancestor
  keeps its other entries and its inheritance flags.
- No test deadline was raised, and the shell's 30 s navigation
  timeout was not changed. Goal 3 needed no work: the launch no
  longer approaches either limit.
- `renderer_host_spawn` still takes 20 to 24 s: it draws a full frame
  for every slot in the outbound queue in a debug build.
- `just check` on macOS: ALL GREEN.
- Left over → **M3-48**: entries are never removed after a launch.
