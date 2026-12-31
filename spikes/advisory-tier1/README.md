# Advisory Tier 1 voice spike (M3-26)

Standalone spike crate moved out of `spiral-agent` (ADR 0033 rule 8).

- **ADR:** ADR 0024 (guided Apple Foundation Models voice fails
  its coverage gate; Tier 0 templates remain), ADR 0025
  (permissive String mode revives Tier 1; guided remains the
  control).
- **Contents:** the Apple Foundation Models subprocess voice
  (`src/lib.rs`, Swift shim `swift/advisory_voice.swift`,
  `build.rs`), the strict claim-line parser, pre-registered gate
  constants and corpus evaluator, and the Tier 1 runner
  (`examples/advisory_tier1_eval.rs`).
- **Production reachability:** `spiral-browser`'s `AgentRuntime`
  and settings surface still reach these symbols through
  `spiral-agent`'s re-export (ADR 0025/0026 decided outcome); the
  spike crate is excluded from the root workspace member list and
  from `just check`'s test/clippy/audit gates.

## Re-run

```sh
cargo test --manifest-path spikes/advisory-tier1/Cargo.toml
cargo run --manifest-path spikes/advisory-tier1/Cargo.toml \
    --example advisory_tier1_eval
cargo run --manifest-path spikes/advisory-tier1/Cargo.toml \
    --example advisory_tier1_eval -- permissive-string
```

The corpus measurement prints key=value gate fields; the
documented runs and verdicts are in
`docs/research/2026-12-advisory-tier1-voice.md` and
`docs/research/2026-12-advisory-tier1-permissive-string.md`.