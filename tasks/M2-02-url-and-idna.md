---
id: M2-02
title: URL parser, URLSearchParams and IDNA with single ownership
status: claimed
branch: task/M2-02
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - docs/decisions/
  - crates/spiral-core/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - crates/spiral-network/
  - crates/spiral-context/
accept:
  - "cargo test -p spiral-core"
  - "cargo test -p spiral-network"
  - "cargo deny check"
  - "just check"
---

# M2-02 — URL parser, URLSearchParams and IDNA with single ownership

One Url type owned by spiral-core (replacing the triplicated extract_host/Origin::parse minimal parsers), WHATWG URL section 4 parsing, URLSearchParams IDL, and IDNA/UTS#46 via idna 1.1 + idna_adapter 1.2.x pinned precisely. Ownership decision recorded as an ADR in docs/decisions/ in the same PR. Type-Verified URL layer is optional scope only if the core parser lands clean.
