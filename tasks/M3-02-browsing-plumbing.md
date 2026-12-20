---
id: M3-02
title: Browsing plumbing — history, downloads, find-in-page
status: claimed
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
