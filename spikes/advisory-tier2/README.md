# Advisory Tier 2 component voice spike (M3-26)

Standalone spike crate moved out of `spiral-agent` (ADR 0033 rule 8).

- **ADR:** ADR 0026 (Bonsai 1-bit/ternary component voice passes
  its gates; pinned 1-bit 4B recommended, upstream llama.cpp
  only).
- **Contents:** the pinned `BonsaiCandidate` registry (revision,
  size, SHA-256), digest verification at open, the
  `llama-completion` subprocess voice, and the Tier 2 runner
  (`examples/advisory_bonsai_eval.rs`).
- **Production reachability:** `spiral-browser`'s `AgentRuntime`
  settings/components surface still reaches these symbols through
  `spiral-agent`'s re-export (ADR 0026 decided outcome); the
  spike crate is excluded from the root workspace member list and
  from `just check`'s test/clippy/audit gates.

## Re-run

```sh
cargo test --manifest-path spikes/advisory-tier2/Cargo.toml
cargo run --manifest-path spikes/advisory-tier2/Cargo.toml \
    --example advisory_bonsai_eval -- \
    bonsai-1bit-4b /path/to/Bonsai-4B-Q1_0.gguf [llama-completion]
```

Component downloads are never bundled; the pinned candidates and
measured runs are recorded in
`docs/research/2026-12-advisory-tier2-bonsai.md`.