---
id: M3-02
title: Browsing plumbing — history, downloads, find-in-page
status: done
branch: task/M3-02
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-01
owns:
  - crates/spiral-browser/
  - crates/spiral-core/
  - crates/spiral-storage/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M3-02 — Browsing plumbing — history, downloads, find-in-page

Real browsing plumbing on the M3-01 shell: history (storage-backed, partitioned by profile), downloads (confined egress, ledgered where agent-driven), find-in-page over the stored DOM. Exit: the three features work end-to-end in the windowed shell with hermetic tests.

## Result

Browsing plumbing landed on the M3-01 shell (ADR 0031):

- **History** (`spiral-storage::history`, new): profile-
  partitioned `HistoryStore` — persistent profile snapshots
  to disk (postcard, format v1, validate-before-replace,
  cap 10k oldest-evicting, reload coalescing); ephemeral
  profile is in-memory only and refuses snapshot/restore
  both ways, mirroring the storage engine. Tests cover
  ordering/coalescing, cap, search, snapshot round-trip and
  profile mismatch, corrupt-snapshot atomicity.
- **Downloads** (`spiral-browser::downloads`, new): streaming
  fetch to `<dest>.part`, rename on complete 2xx only;
  default client egress-confined; `download_agent_driven`
  appends one ledger entry after the outcome is known
  (complete only when the file landed). Hermetic loopback
  tests: complete write, HTTP-error record without file,
  confined refusal of loopback, ledger length after an
  agent-driven download.
- **Find-in-page** (`spiral-browser::find`, new): document-
  order text-node matching over the stored DOM (ASCII-only
  folding, documented), `FindSession` with wrap-around
  next/previous; `PageSession::find_text/find_next/
  find_previous/find_status` + `document_title()`; find
  clears whenever a page is stored.
- **Shell wiring** (`window.rs`): navigable `PageSession`
  (user browsing, unconfined client), Cmd/Ctrl+L URL bar,
  Cmd/Ctrl+F live find (Enter/Shift+Enter cycle), Cmd/Ctrl+D
  download of the current page, `--window --url`,
  `--history-dir`/`--downloads-dir`/`--ephemeral`.
  `render_dom_frame` added over the shared slice pipeline.
  **Bug found by live verification**: `block_on` inside the
  old `#[tokio::main]` runtime panicked on first `--url`
  navigation; `main` is now synchronous with the runtime
  built explicitly for headless modes only.

Commands run (2026-12-21, task worktree):

- `cargo test -p spiral-browser -p spiral-storage` — pass
  (72 browser lib incl. history/find/downloads/shell-state
  tests; 56 storage).
- `cargo deny check` — advisories/bans/licenses/sources ok.
- `just check` — ALL GREEN. First run failed clippy
  (`should_implement_trait` on `FindSession::next` — renamed
  `next_match`; needless borrows in the slice refactor) —
  fixed, re-ran green.
- Manual: `--window --url http://127.0.0.1:<port>/alpha.html
  --history-dir <tmp>` opened, navigated, stayed in the
  event loop, and wrote a 99-byte `history.postcard`
  (fixture + navigated entries).

Left open (recorded, ADR 0031 consequences): IME/text-input
(US physical-key table today), Unicode case folding and
cross-node find spans, Content-Disposition download naming,
loading indicators for blocking navigations, settings/
downloads UI surfaces beyond the keyboard triggers.

Review round 1 (spiral-bot, BLOCKED on c5b6b5d) fixed:

- **Blocker (Windows download traversal)**: `suggested_filename`
  now reduces to a single path component on every platform —
  splits on `\` as well as `/`, drops a drive prefix, replaces
  any remaining separator/`:` byte — with a hostile-segment
  unit test (bot finding 1). Recorded residual: this is
  filename reduction, not a `spiral-sandbox` policy join.
- **Nit**: `ShellApp::new` restored `BrowserUi::add_tab` +
  URL-bar seeding from M3-01 (the M3-02 constructor rewrite
  had dropped the tab surface's only consumer).
- **Recorded, not wired**: `download_agent_driven` has no
  production caller yet (no agent tool triggers downloads);
  the ledger guarantee is latent surface until an agent
  download tool lands (bot non-blocker 2). `Cargo.lock`
  changed outside `owns:` as the mechanical consequence of
  the new `spiral-storage` dependency edge (bot nit).
