---
id: M3-28
title: Review follow-ups from the 2026-12-21 stop-the-line PRs
status: done
branch: task/M3-28
agent: opencode/muse-ember-1.1
depends_on:
  - M3-21
owns:
  - scripts/audit-doc-drift.sh
  - crates/spiral-browser/src/downloads.rs
  - tasks/M3-28-review-follow-ups.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --lib downloads::tests::interrupted_download_leaves_no_files"
  - "cargo test -p spiral-browser --lib downloads::tests::agent_download_to_numbered_name_ledgers_written_path"
  - "cargo test -p spiral-browser --lib downloads::tests::landed_file_with_stuck_part_is_recorded_complete"
  - "bash scripts/audit-doc-drift.sh accept-rules"
  - "just check"
---

# M3-28 — Review follow-ups from the 2026-12-21 stop-the-line PRs

Non-blocking findings from the cross-vendor reviews of PR #113
(M3-21 download safety) and PR #114 (ADR 0033 re-plan), collected
into one small task so they are tracked rather than narrated
(AGENTS.md §4: a leftover is a task). Expected size: well under
the 800-line target.

## Goal

**Downloads (`crates/spiral-browser/src/downloads.rs`)**

1. Test that a transfer failing mid-body (fixture server closes the
   socket after a partial body) leaves neither the `.part` file nor
   the destination: `interrupted_download_leaves_no_files`.
2. Test that an agent-driven download (latent API, see
   Reachability) landing on a numbered name
   (` (1)`) ledgers the path actually written:
   `agent_download_to_numbered_name_ledgers_written_path`.
3. In `place_without_clobber`, when `hard_link` succeeds but removing
   the `.part` fails, the file has landed: return the landed path
   (best-effort remove of the `.part`, logged) so the record says
   `Complete` with the real destination instead of `Failed` pointing
   at a path that was never written:
   `landed_file_with_stuck_part_is_recorded_complete` (inject the
   remove failure through a small seam; no filesystem permission
   tricks in tests).

**Accept classifier (`scripts/audit-doc-drift.sh`)**

4. Split accept entries on shell operators (`&&`, `||`, `;`, `|`)
   and class the entry as specific only if some segment is specific
   (so `cargo test -p a && just check` stays generic).
5. Add value-taking nextest flags (`--retries`, `--profile`,
   `--test-threads`, `-P`) to the skip-value list, and add bare
   `just test-fast` to the generic gates.
6. Add a row to the `accept-rules` table for each of the above
   (both outcomes).

**Out of scope here, recorded:** M3-23's own accept proves only a
string exists; whoever claims M3-23 adds the live-run environment
check its Reachability section describes. This is a note on
M3-23, not work for this task.

## Reachability

Downloads (user path): `main.rs --window` → `ShellApp` Cmd/Ctrl+D →
`DownloadManager::download` → `fetch_to` → `place_without_clobber`.
Agent path: **not reachable**. No MCP tool triggers downloads
(`execute_tool` in `mcp.rs` has none) and `download_agent_driven`
has no production caller, as M3-02 and M3-21 record; item 2 tests
the latent ledger guarantee directly. No task wires an agent
download tool yet; adding one is a new task when an agent workflow
needs it, and must go through the trust × mode gate (M3-20).
Classifier: `just check` → `scripts/audit-doc-drift.sh` →
`check_accept` / `check_accept_rules` (also in CI).

## Result

Done 2026-12-21 (wave I-2 alongside M3-19/M3-25; implemented by a
dispatched subagent, reviewed and landed by the orchestrator).

- Downloads: `interrupted_download_leaves_no_files` (truncated
  body leaves neither destination nor `.part`),
  `agent_download_to_numbered_name_ledgers_written_path` (ledger
  digests the ` (1)` path actually written),
  `landed_file_with_stuck_part_is_recorded_complete`
  (`place_without_clobber` treats a failed `.part` removal after a
  successful hard link as logged best-effort; injected via a
  `remove_part` seam, no permission tricks).
- Accept classifier: entries split on `&&`/`||`/`;`/`|` and are
  specific only if some segment is; nextest value flags
  (`--retries`, `--profile`, `--test-threads`, `-P`) skipped
  correctly; bare `just test-fast` is generic. 17 new
  accept-rules rows cover both outcomes.
- Commands: the three named tests pass (1 each);
  `cargo test -p spiral-browser --lib downloads::` — 14 passed;
  `bash scripts/audit-doc-drift.sh accept-rules` — OK; `just
  check` — ALL GREEN.
- Left over: none. (M3-23's live-run check remains noted in the
  task Goal for whoever claims M3-23.)
