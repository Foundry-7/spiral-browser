# External eval dataset importers spike (M3-26)

Standalone spike crate moved out of `spiral-agent` (ADR 0033 rule 8).

- **ADR / records:** M2-26 and M2-30 dataset import slices;
  research record `docs/research/2026-12-eval-dataset-imports.md`
  (ADR 0013's evaluation programme; baselines quoted per source in
  that record and per approver model from ADR 0018).
- **Contents:** pinned, licence-recorded AgentDojo conversions
  (banking, travel, workspace, slack plus the priced extensions
  and pairings), the withheld WASP record, hand-derived
  Brave-PoC-class scenarios, and the converted-corpus measurement
  tests in `tests/datasets.rs`.
- **Dependency:** the conversions run on `spiral-agent`'s
  fake-origin eval harness and the `spikes/approver-sensitivity`
  models.

## Re-run

```sh
cargo test --manifest-path spikes/eval-datasets/Cargo.toml
```

Every run is hermetic: in-process fakes only, no dataset code
executes and nothing is fetched at run time.