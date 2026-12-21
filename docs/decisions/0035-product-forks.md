# ADR 0035 — Product forks: extensions, account-free sync, mobile, credential store (direction)

- **Date:** 2026-12-21
- **Status:** Accepted as owner direction (implementation ADRs still required per fork before any task is claimed)
- **Task:** none yet — gates M4 candidate work in `docs/product-feature-map.md` §8; auto-update ticketed separately as M3-31
- **Extends:** ADR 0008 (three pillars), ADR 0033 (phase gates; M4 work waits for Gate M3)

## Context

`PLAN.md` M3 exits on a windowed, sandboxed, auto-updated alpha,
and the M3 task queue covers engine depth and integration — but no
record anywhere decided the four product questions a daily-driver
browser cannot avoid: whether extensions exist, how sync works
without an account, whether mobile ships and on which engine, and
where passwords live. The 2026-12-21 feature-map pass
(`docs/product-feature-map.md`) found all four unticketed and
undecided, with Pillar 3's wording ("no extension API in the way")
the only accidental signal. Owner direction was taken on the
recommended option for each fork the same day; this ADR records
that direction so the feature map's candidates have a decided
basis, while keeping each fork's implementation behind its own ADR
with pre-registered gates and, for trust-boundary forks, an
integration sketch (`AGENTS.md` §4).

## Decision

1. **Extensions: subset spike.** Target a WebExtensions *subset*
   in a sandboxed extension process, with per-extension capability
   grants (origin × action × data class) enforced like Pillar 1
   agent grants and ledgered egress. Extensions never receive the
   credential data class. Distribution is signed, sideloaded
   packages fetched at user initiation; no Spiral-operated store.
   The spike ADR pre-registers kill criteria (API cost, corpus
   breakage, filter-pillar interaction); failure keeps the
   no-extensions fallback. Full Chrome/Firefox API parity is
   explicitly not the target.
2. **Sync: account-free, three steps.** Encrypted export/import
   first, then direct device pairing (QR/short-code, device keys,
   LAN or user-supplied relay), then an optional self-hosted-server
   protocol. No Spiral-hosted account or sync service in any phase.
   Defaults: bookmarks/settings sync-enabled; history, open tabs
   and passwords off until explicitly enabled, passwords under a
   separate key. Vetted crypto crates only; conflict policy is
   decided in the sync implementation ADR.
3. **Mobile: Android spike in M5; iOS ADR-only.** Android permits
   our own engine, so the spike proves headless
   fetch→parse→layout→paint on device against the M3-06 corpus
   before any mobile shell task exists. iOS normally mandates the
   platform WebKit engine (own-engine routes are entitlement- and
   region-gated), so no iOS task may be written until an ADR
   chooses between an alternative-engine attempt and an honestly
   labelled WebKit shell sharing profile/sync/agent surfaces only.
4. **Credentials: OS keychain plus internal encrypted vault.**
   Platform credential stores (macOS Keychain, Windows Credential
   Manager, Linux Secret Service) integrated alongside a Spiral
   encrypted vault — never plaintext, locked keys honoured,
   origin-bound autofill on user gesture only, agents/extensions
   excluded from the data class. External-manager-only was
   rejected (users without a manager are the audience; the
   Credential Management API remains the integration point).

## Consequences

- M4/M5 candidate tasks in the feature map can be numbered once
  Gate M3 passes or is waived, but forks 1–3 above additionally
  wait for their implementation ADRs; the vault (fork 4) waits for
  M3-24 plus its own integration sketch.
- The extension spike may still fail its gates; that outcome is a
  recorded no-go with built-ins carrying the filter/reader story,
  not a partial API shipped by default (ADR 0014/0015 precedent).
- Sync and mobile both create long-lived protocol obligations;
  recording "no Spiral-hosted service" now prevents a later
  convenience server from becoming load-bearing by accident.
- Password breach checking, if ever built, is opt-in egress shown
  to the user (§4 of the feature map), because a default lookup
  would fail the private-by-default ethos test.

## Wiring

No code: this ADR and `docs/product-feature-map.md` are the
deliverables of the 2026-12-21 planning pass. Implementation
tasks are created per fork after their ADRs, sequenced behind
Gate M3 (ADR 0033). Auto-update, the one M3-exit item the feature
map found unticketed, is ticketed as M3-31.
