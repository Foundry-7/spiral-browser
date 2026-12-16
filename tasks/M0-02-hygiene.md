---
id: M0-02
title: Hygiene — gitignore, lockfile, toolchain pin, org URLs
status: claimed
agent: opencode (Muse Ember 1.1)
branch: task/M0-03-consolidation
depends_on: []
owns:
  - .gitignore
  - Cargo.toml
  - Cargo.lock
  - rust-toolchain.toml
  - README.md
accept:
  - "git ls-files | grep -c node_modules  ==  0"
  - "git ls-files contains Cargo.lock"
  - "No live file (outside archive/) references the pre-transfer owner URL"
  - "cargo --version resolves through rust-toolchain.toml"
---

# M0-02 — Hygiene

**Branch note:** frontmatter `branch:` names the shared bootstrap PR
branch `task/M0-03-consolidation`, per the AGENTS.md M0 exception — not
`task/M0-02`.

Fixes found by the December 2026 audit: `.gitignore` ignored
`Cargo.lock` (untracked in a binary workspace) but not `node_modules/`
(162 vendored files were committed on the archived bot branch);
workspace `repository` still carried a placeholder organisation; no toolchain pin, CI
floated on whatever `stable` was that week. Edition 2024 migration is
deliberately its own follow-up task once CI is green — not bundled here.

## Result

Landed in the M0-03 PR (2026-12-16). Verified in the worktree:
`git ls-files | grep node_modules` empty; `Cargo.lock` tracked (updated
2026-12-16); doctor + drift audits confirm no live pre-transfer owner
URLs or placeholder org; `cargo --version` = 1.100.1 through
`rust-toolchain.toml` (stable channel). Also removed verified-unused
deps flagged by cargo's unused-dependency lint (spiral-core `log`,
spiral-gpu `wgpu`/`spiral-core`, spiral-ui `spiral-gpu`/`spiral-theme`,
spiral-imagedecoder `ravif`/`webp`/`zune-jpeg`, spiral-net
rustls/hickory stack, spiral-network hyper/hickory stack) — grep showed
comment-only references — and set `publish = false` workspace-wide so
cargo-deny treats internal path deps correctly.
