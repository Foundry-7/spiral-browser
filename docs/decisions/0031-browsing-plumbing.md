# ADR 0031 — Browsing plumbing: profile history, confined downloads, find-in-page

- **Date:** 2026-12-21
- **Status:** Accepted (implemented by M3-02)
- **Task:** M3-02

## Context

M3-01 landed the windowed shell presenting fixture pages
(ADR 0030). M3-02 is real browsing plumbing on that shell:
history, downloads, and find-in-page. The pieces existed in
the wrong places to compose directly: profiles and snapshot
persistence live in `spiral-storage` (M2-09), the stored-DOM
page session lives in `spiral-browser`'s MCP bridge (M2-21)
with no find surface, downloads had no owner at all, and
the window loop is synchronous winit while fetching is
async tokio.

## Decision

1. **History is a `spiral-storage` citizen, partitioned by
   profile.** `HistoryStore` lives beside the profiles it
   partitions by and mirrors the storage engine's snapshot
   contract: postcard snapshot with format version,
   validate-before-replace restore, and the ephemeral
   profile refusing durable snapshots in both directions
   (its history never reaches disk). Reloads of the head
   URL update in place; the store caps at
   `MAX_HISTORY_ENTRIES` with oldest-first eviction. The
   browser process owns where snapshot bytes land
   (`<history-dir>/history.postcard`, written on each
   navigation), exactly as with engine snapshots.
2. **Downloads are confined by default and ledgered when
   agent-driven** (`spiral-browser::downloads`). The
   manager's default client carries the M2-10 confined
   egress policy — the same confinement agent fetches get,
   applied per hop including redirects. Transfers stream
   to `<dest>.part` and rename into place only on a complete
   2xx body. `download_agent_driven` appends one `download`
   egress-ledger entry per attempt *after* the outcome is
   known (`complete` only when the file landed), mirroring
   the gate's ledger-after-effect rule; the payload is the
   destination path (digest-only storage).
3. **Find-in-page runs over the stored DOM** with document-
   order text-node matching (`spiral-browser::find`).
   Folding is ASCII-only — a documented limitation: Unicode
   case folding can change byte lengths and corrupt match
   offsets. Matches never span text nodes. `FindSession`
   cycles next/previous with wrap; `PageSession` exposes
   `find_text`/`find_next`/`find_previous` and clears find
   whenever a new page is stored.
4. **The window drives plumbing through plain `ShellApp`
   methods.** The shell's page session is user browsing
   (unconfined client; agent sessions stay confined).
   URL-bar (Cmd/Ctrl+L) and find (Cmd/Ctrl+F) editors map
   physical keys via a US-layout table — IME/text input is
   a later pass. Navigation and downloads block the event
   loop on the fetch (slice-scale pages); a loading
   indicator is polish, not plumbing. `--window --url`
   navigates on open; `--history-dir`/`--ephemeral` select
   the history profile.

## Consequences

- `spiral-browser` gains a `spiral-storage` dependency
  (down-only toward the plumbing layer; no new upward edge).
- History format v1 is postcard like the engine snapshot;
  a format change needs a version bump and a migration
  decision, not a silent break.
- Find accuracy limits (ASCII folding, per-node spans) are
  recorded here and in code; M3-13's text work is the
  natural owner for lifting them.
- Downloads have no browser-initiated trigger beyond
  Cmd/Ctrl+D for the current page and no
  Content-Disposition handling; both are shell polish for
  later tasks, not plumbing gaps.

## Amendment (2026-12-21, M3-21)

Decision 2 is superseded in two parts by M3-21 (design audit
finding D7). User-initiated downloads now use the same unconfined
policy as the shell's own navigation (this decision's item 4),
since confining them refused downloads of pages the user had just
loaded; agent-driven downloads keep the confined, ledgered client
unchanged. Finished transfers are no longer renamed over the
destination: they are placed with an atomic no-clobber move into
the first free `name (n).ext`, from a per-transfer `.part` file
removed on any failure. The shell's downloads directory is never
the working directory (`--downloads-dir`, else `<home>/Downloads`,
else refused).
