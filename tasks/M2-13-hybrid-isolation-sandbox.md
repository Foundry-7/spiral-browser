---
id: M2-13
title: Hybrid isolation — real OS sandbox profiles and process escalation
status: claimed
branch: task/M2-13
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-03
owns:
  - crates/spiral-sandbox/
  - crates/spiral-browser/
  - crates/spiral-ipc/
  - crates/spiral-core/
accept:
  - "cargo test -p spiral-sandbox -p spiral-browser -p spiral-ipc"
  - "just check"
  - "test -n \"$(find crates/spiral-sandbox/src/confinement crates/spiral-sandbox/src/path_policy.rs -type f -name '*.rs' 2>/dev/null)\" && test -z \"$(find crates/spiral-sandbox/src/confinement crates/spiral-sandbox/src/path_policy.rs -type f -name '*.rs' -exec grep -L ADR-0009 {} + 2>/dev/null)\""
---

# M2-13 — Hybrid isolation — real OS sandbox profiles and process escalation

Two halves. (1) spiral-sandbox actually enforces: Landlock+seccomp-bpf (Linux), Seatbelt (macOS), restricted tokens/job objects (Windows), with tests proving blocked operations fail — replacing the log-and-set-active placeholder. (2) Per-site renderer processes for untrusted web content over existing IPC transports (Hello handshake, per-tab spawn); shared/typed contexts reserved for trusted and agent workspaces per ADR 0008. IPC checksum and backpressure land here; framing length caps already exist.

Miton lift (ADR-0009): `shell_confinement/` lands as `crates/spiral-sandbox/src/confinement/` and `policy/path.rs` as `crates/spiral-sandbox/src/path_policy.rs`, copied from Miton's Rust backend. The provenance check scopes to exactly those paths (pre-existing crate files are not Miton-derived and carry no notice). Provenance (ADR-0009): every copied or ported file carries an origin notice recording its Miton source and this grant; no file enters the tree without it.
