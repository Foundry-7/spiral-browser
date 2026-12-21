---
id: M3-21
title: Download safety — no overwrite, no working-directory default, initiator-matched policy
status: done
branch: task/M3-21
agent: claude-code/claude-opus-5-5
depends_on:
  - M3-02
owns:
  - crates/spiral-browser/src/downloads.rs
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/lib.rs
  - docs/decisions/0031-browsing-plumbing.md
  - tasks/M3-21-download-safety.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --lib downloads::tests::download_never_overwrites_an_existing_file"
  - "cargo test -p spiral-browser --lib downloads::tests::default_agent_client_refuses_loopback"
  - "cargo test -p spiral-browser --lib downloads::tests::default_user_client_matches_navigation_policy"
  - "cargo test -p spiral-browser --lib downloads::tests::suggested_filename_prefixes_windows_device_names"
  - "cargo test -p spiral-browser --lib downloads::tests::downloads_dir_refuses_rather_than_falling_back"
  - "just check"
---

# M3-21 — Download safety

Stop-the-line item 5 of the 2026-12-21 design audit
(`docs/audits/2026-12-21-design-and-process-audit.md`, finding D7).

PR #109 (M3-02) shipped downloads that:

1. moved the finished `.part` file over the destination with
   `rename`, silently replacing any existing file;
2. defaulted the downloads directory to `.`, the process's working
   directory, so a page URL ending in `/Cargo.toml` overwrote that
   file wherever the binary was launched;
3. confined the user's own downloads to the agent egress policy
   while the user's navigation was unconfined, so Cmd+D on a page
   just loaded could be refused;
4. did not handle Windows device names (`CON`, `NUL`, `COM1`…).

## Reachability

`main.rs --window` → `run_window` → `ShellApp::download_current`
(Cmd/Ctrl+D) → `DownloadManager::download` (user client) →
`fetch_to` → `place_without_clobber`. Agent path:
`DownloadManager::download_agent_driven` (agent client, confined,
ledgered); no production caller yet, as before this task.

## Result

- Finished downloads are placed with `place_without_clobber`:
  `hard_link` (atomic, fails if the target exists), then remove the
  `.part`; a taken name gets ` (1)`, ` (2)`, … up to 1000 attempts.
  Filesystems without hard links fall back to check-then-rename (a
  narrow race, documented in the code). The returned
  `DownloadRecord.dest` and the agent ledger payload name the path
  actually written.
- `.part` files are per-transfer (`<dest>.<pid>-<seq>.part`, opened
  `create_new`) and removed on any failure, including mid-stream.
- The shell's downloads directory is `--downloads-dir`, else
  `<HOME or USERPROFILE>/Downloads` (`default_downloads_dir`); with
  neither, Cmd+D is refused with a message. The working directory is
  never used.
- `DownloadManager` holds two clients: the user client matches the
  shell's navigation policy (unconfined), the agent client keeps the
  M2-10 egress confinement. `with_client` became `with_clients`.
- `suggested_filename` prefixes Windows device names with `_`.

Commands run, with outcomes:

- `cargo clippy --locked -p spiral-browser --all-targets -- -D warnings`: clean.
- `cargo test --locked -p spiral-browser --lib downloads`: 11 passed,
  0 failed (5 new tests: no-overwrite, numbered names, device names,
  user-client policy, downloads-dir refusal; the confined test now
  exercises the agent path).
- `just check`: see the PR description for the run on the final head.

Review round 1 (spiral-bot, PASS with non-blockers), all addressed
in this PR: stale `window.rs` doc comments corrected; ADR 0031
amended (decision 2 superseded in part; `owns:` widened to that ADR
for it); the refusal path extracted as `downloads_dir_from` and
tested without touching the environment
(`downloads_dir_refuses_rather_than_falling_back`); CHANGELOG now
names the non-hard-link fallback race.

Not done here, recorded: a download list or prompt in the shell UI
(still log-only), `Content-Disposition` filenames, and size limits.
None is a safety regression; they belong with the shell polish work.
