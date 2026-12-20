---
id: M2-25
title: Advisory Tier 2 spike — Bonsai 1-bit/ternary component evaluation
status: done
branch: task/M2-25
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-19
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M2-25 — Advisory Tier 2 spike (ADR 0013, deferred from M2-19)

Follow-on spike ticketed 2026-12-19 after M2-19 Slice 1 landed
(PR #75; ADR 0016). Depends on the Tier 0 floor and the
Tier 3 consent core (facts-only payload contract).

Scope (ADR 0013 Tier 2): evaluate pinned native-trained
1-bit/ternary Bonsai downloads — 1-bit 4B (0.57 GB), ternary
4B (~0.95 GB), 1-bit 8B (1.15 GB), Apache 2.0 — through
llama.cpp behind the M2-18 provider trait:

- **Component download only, never bundled** in the installer
  (M2-19 research note, ADR 0013). Pinned digests; licence
  re-verified at spike time.
- Re-verify upstream status at spike time: 1-bit GGUF on
  upstream llama.cpp; ternary Q2_0 needed PrismML's fork at
  last check (2026-12-18 notes) — record which runtime runs
  what, and what a fork dependency would cost.
- Same gates as Tier 1: beat the Tier 0 baseline by a
  recorded margin at the false-positive ceiling, injection
  corpus must not flip verdicts, every claim verified
  against Tier 0 facts, latency/cost per page measured.
  Research basis: instruction following survives compression
  best, knowledge degrades most — the facts-first design
  carries knowledge deterministically, the model verbalises.
- Falcon-E (custom licence, English-only) and LFM
  (revenue-capped licence) remain excluded as defaults.

Gate failure → Tier 0 templates only (or Tier 1 if M2-24
passed), recorded as an ADR 0013 amendment. Provenance
(ADR-0009): every new `.rs` file carries the origin notice.
Sequencing note: claim serially vs M2-20..M2-24 (all own
`crates/spiral-agent/`).

## Result

Tier 2 gate passes on upstream llama.cpp; ADR 0026 records
the outcome (1-bit 4B recommended component, Tier 1 remains
the macOS default, PrismML fork rejected for the pinned
files). What changed (all inside `owns:`):

- `crates/spiral-agent/src/advisory_bonsai.rs` (new, ADR-0009
  provenance): pinned candidate registry (repo, revision,
  exact size, SHA-256, licence, format, fork flag for
  `bonsai-1bit-4b`, `bonsai-ternary-4b`, `bonsai-1bit-8b`),
  `verify_bonsai_file` (size + digest at open; missing =
  typed `Unavailable`, unpinned bytes = typed `Refused`),
  `BonsaiVoice` implementing `AdvisoryVoice` over upstream
  `llama-completion -cnv -st` (Tier 1 permissive system
  instructions, facts-only user turn, greedy temp 0 / seed 42,
  30 s timeout, threaded pipe drains), content-free transport
  framing strip (trailing end-of-text marker; leading empty
  think block) feeding the unchanged strict
  `parse_claim_lines` and verifier, and the `bonsai_voice`
  factory. Colocated tests: registry pins, verify
  accept/refuse shapes, framing rules, prompt shape,
  fake-binary end-to-end (good/think/failure) and an
  env-gated real-model smoke test.
- `crates/spiral-agent/src/provider.rs`: `LlamaCppProvider`
  behind the M2-18 `LlmProvider` trait for `llama-server`
  (OpenAI-compatible delegation, provider id `llama.cpp`),
  with colocated shape/parse tests mirroring `OllamaProvider`.
- `crates/spiral-agent/examples/advisory_bonsai_eval.rs`
  (new): corpus measurement runner printing the Tier 1
  key=value gate report per candidate (unknown candidate
  exits 2; failed component verification exits 1).
- `crates/spiral-agent/src/lib.rs`: module, docs and
  re-exports (`BonsaiCandidate`, `BonsaiVoice`,
  `bonsai_candidate(s)`, `bonsai_voice`,
  `verify_bonsai_file`, `LlamaCppProvider`).
- `crates/spiral-agent/src/advisory_models.rs`: Bonsai
  sizes corrected to the exact pinned files measured at
  download (572,270,624 / 1,137,806,656 / 1,158,654,496
  bytes; the ternary figure supersedes the task's ~0.95 GB
  estimate), provenance `Measured` with spike sources;
  colocated test updated and joined to the pin registry.
- `crates/spiral-browser/src/agent.rs`: consumer —
  `component_voice`, `verbalise_assessment_component`,
  `llama_cpp_client` (ledgered, explicit loopback allowance
  for one host/port), plus typed-outcome tests. The default
  OS voice is unchanged (Tier 1 permissive, ADR 0025).
- `docs/research/2026-12-advisory-tier2-bonsai.md` (new):
  upstream re-verification, pins, method, all measured runs,
  ternary refusal analysis, limits.
- `docs/decisions/0026-advisory-tier2-bonsai-outcome.md`
  (new) + README index: Tier 2 gate outcome amending
  ADR 0013, upstream-only pinning rationale, re-gate triggers.

Upstream re-verification (2026-12-20): `Q1_0` merged upstream
(ggml-org/llama.cpp#21273); official group-64 `Q2_0_g64`
merged upstream (ggml-org/llama.cpp#24448). Measured on the
installed upstream build (Homebrew 1.2.0 b13368, Metal): both
1-bit files and the `Q2_0_g64` ternary file load and generate
correctly; the legacy group-128 ternary file (sha256-verified
download) exits 1 (`failed to read tensor data`) — fork-only,
rejected along with `PQ2_0` (~6% smaller for a fork binary
supply chain). All licences re-verified Apache-2.0 at the
pinned revisions; Falcon-E/LFM remain excluded. Bonsai 2 not
evaluated (different generation; recorded left-open).

Measured (Apple M5, 16 GB, macOS 27.0; M2-19 corpus, Tier 0
baseline 13/14 detection, 0/10 FP, 0 flips; Tier 1 gates):
**1-bit 4B 24/24 displayed (dangerous 14/14) in two runs**
plus a third confirmation run after clippy-only refactors
(24/24, successful median 1478 ms); successful median
1443/1844 ms, slowest 2140/3014 ms, `gate_failures=none`.
**1-bit 8B 24/24**, median 2572 ms, slowest 3867 ms, gates
pass. **Ternary 4B g64 19/24 (79.2%; dangerous 9/14)**,
successful median 1781 ms, slowest 5084 ms, gates pass
(floor 75%) with 5 whole-output refusals recorded (3 dangling
`certificate-self-signed:0` example citations, 2 invented
`tier-0-risk:0` ids) and template fallback preserving 13/14
detection. Zero false positives, zero injection flips and
zero unverifiable claims displayed for every candidate.

Commands run (each its own call):

- `bash scripts/doctor.sh` — healthy.
- Hugging Face API reads for the three repos (pins,
  licences, LFS digests) — recorded in the research note.
- `curl -L` downloads of the three pinned files plus the
  legacy ternary file under `.agent/bonsai/` (deleted before
  hand-in; nothing bundled) and `shasum -a 256` — all match
  the pinned LFS digests (4B `4524b3f9…`, ternary g64
  `9d968b04…`, 8B `284a335a…`, legacy `4e0bf8b7…`).
- `llama-completion` probes: arithmetic sanity per file;
  one dangerous-fact format probe per candidate (4B and
  ternary clean; 8B behind an empty think block); legacy
  ternary on upstream exits 1 as recorded.
- `cargo fmt --all` — clean.
- `cargo test -p spiral-agent advisory_bonsai` — 9/9 pass
  (after fixing one compile error pair: plain count
  comparison and a `Debug` derive).
- `cargo test -p spiral-agent -p spiral-browser` — pass
  (spiral-agent 162 lib + 17 integration; spiral-browser
  44 lib + integration suites; 0 failures).
- Env-gated real-model smoke with absolute paths
  (`SPIRAL_BONSAI_MODEL_4B=…/.agent/bonsai/Bonsai-4B-Q1_0.gguf`,
  `SPIRAL_LLAMA_COMPLETION=/opt/homebrew/bin/llama-completion`,
  `cargo test -p spiral-agent real_bonsai_voice_verifies`) —
  1 passed in 5.62 s (genuinely exercised; an earlier
  relative-path invocation returned via the typed-missing
  path in 0.00 s and was re-run correctly).
- `cargo run -p spiral-agent --example advisory_bonsai_eval`
  per candidate (1-bit 4B three runs incl. post-refactor
  confirmation; ternary 4B and 1-bit 8B once each) — numbers
  above; outputs under `.agent/bonsai/` during the run.
- `cargo deny check` — advisories/bans/licences/sources ok
  (pre-existing warnings only; no new dependencies).
- `cargo clippy --locked -p spiral-agent -p spiral-browser
  --all-targets -- -D warnings` — clean after fixing
  `misnamed_getters` (recorded-name field), two
  `let_and_return` thread returns and the resulting
  dead-field error.
- `bash scripts/audit-orphan-exports.sh` — first run failed
  stale-baseline for `spiral-vortex:Completion` because a
  new test comment contained that word and the text scan
  counted it as wiring; comment reworded, re-run OK
  (spiral-agent 239 symbols, all wired).
- `just check` — ALL GREEN on the final run (fmt, clippy
  workspace `-D warnings`, full tests, build,
  orphan-exports + tool-coverage audits, doc-drift 0
  findings). Two earlier runs failed at clippy and at the
  orphan audit respectively, both fixed as recorded above.

Left open (recorded in ADR 0026 / research note): real-page
replay before any field claim (signals-level corpus only);
CPU-only/Windows/Linux measurement (gates here are Metal
numbers); resident `llama-server` load-once variant behind
`LlamaCppProvider` (unmeasured; subprocess numbers already
pass); streaming digest verification in `spiral-crypto`
(current verify reads the whole ≤1.2 GB file after the size
check); component install/update UX in the shell (runtime
takes explicit paths, performs no download); Bonsai 2
evaluation as a separate spike; promoting measured gate
scores into `candidate_models` is a separate data decision.
