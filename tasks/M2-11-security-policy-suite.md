---
id: M2-11
title: Security policy suite — SOP, CSP, HSTS, CORS family, mixed content
status: claimed
branch: task/M2-11
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-10
owns:
  - crates/spiral-core/
  - crates/spiral-network/
  - crates/spiral-context/
  - crates/spiral-fmt/
accept:
  - "cargo test --workspace"
  - "just check"
---

# M2-11 — Security policy suite — SOP, CSP, HSTS, CORS family, mixed content

The suite with no June packet home: same-origin policy enforcement points, CSP parsing/enforcement (including hash/nonce interaction with Pillar-3 transforms), HSTS, Referrer-Policy, Permissions-Policy, COOP/COEP/CORP, CORS, mixed-content blocking. Each policy lands with WPT http-state/csp/security-policy subset evidence from M1-01 or a dedicated fixture test.
