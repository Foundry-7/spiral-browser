# Approver-model sensitivity spike (M3-26)

Standalone spike crate moved out of `spiral-agent` (ADR 0033 rule 8).

- **ADR:** ADR 0018 (approval fatigue: the pillar claim is
  approver-sensitive; mitigations priced).
- **Contents:** simulated approver models (perfect baseline,
  rubber-stamp, fatigued), deterministic seeded draws calibrated to
  the recorded field anchors, and the sensitivity/budget/standing-
  grant/bombing/forwarding measurements in `tests/sensitivity.rs`.
- **Harness core:** `spiral-agent` keeps the fake-origin eval
  harness, its perfect baseline and the `ApproverPolicy` injection
  seam; only the simulated models and their sensitivity
  measurements live here.

## Re-run

```sh
cargo test --manifest-path spikes/approver-sensitivity/Cargo.toml
```

Method, tables and limits: `docs/research/2026-12-approval-fatigue.md`.