# Advisory Tier 2 spike: Bonsai 1-bit/ternary component evaluation (M2-25)

- **Date:** 2026-12-20
- **Task:** M2-25 (Advisory Tier 2 spike — Bonsai 1-bit/ternary
  component evaluation, deferred from M2-19)
- **Outcome ADR:** [ADR 0026](../decisions/0026-advisory-tier2-bonsai-outcome.md)
- **Prior spikes:** [Tier 0 baseline](2026-12-advisory-baselines.md),
  [Tier 1 OS voice](2026-12-advisory-tier1-voice.md),
  [Tier 1 permissive String revival](2026-12-advisory-tier1-permissive-string.md)
- **Reference machine:** Apple M5, 16 GB RAM, macOS 27.0
  (26A428); llama.cpp Homebrew 1.2.0, build b13368
  (commit 7b923e60a), Metal backend. All gated numbers below
  are from this machine. Model downloads and the legacy-file
  probe lived under `.agent/bonsai/` in the task worktree and
  were deleted before hand-in; nothing was bundled.

## Upstream status, re-verified at spike time

The December 2026-12-18 notes said: 1-bit GGUF runs on upstream
llama.cpp; ternary `Q2_0` needed PrismML's fork. Re-verification
against current upstream sources, then measured on the installed
upstream build:

| File | Runtime that runs it | Evidence |
| --- | --- | --- |
| Bonsai 1-bit `Q1_0` (4B, 8B) | **Upstream llama.cpp**: `Q1_0` merged in ggml-org/llama.cpp#21273 (2026-04-06); PrismML's Bonsai-1 guide lists CPU/Metal/CUDA/Vulkan support in current upstream builds | Measured here: both files load and generate correctly under upstream `llama-completion -ngl 99` (Metal) |
| Ternary official `Q2_0_g64` (group-64) | **Upstream llama.cpp**: merged in ggml-org/llama.cpp#24448 (2026-07-07, CPU first; later backends followed) | Measured here: loads and answers correctly (84 × 3 / 2 = 126) under the installed upstream build with Metal offload |
| Ternary legacy `Q2_0` (group-128, deprecated) | **PrismML fork only** (pre-v7 `prism` line): the same ggml type id 42 was later standardised as group-64 upstream, so the legacy layout is misread by current upstream builds | Measured here: upstream `llama-completion` exits 1, `failed to read tensor data`, on the pinned legacy file (sha256-verified download) |
| Ternary `PQ2_0` (fork group-128 packing, ggml id 142) | **PrismML fork only** | Not downloaded: same fork cost as the legacy file for a ~6% smaller download than `Q2_0_g64`; rejected on that basis (below) |
| Bonsai 2 family (`PTQ1_0`/`PQ2_0`/`Q2_0` with Hadamard runtime, upstream from b11556) | Upstream for its `Q2_0` packing; fork for the others | **Not evaluated**: different model generation from the task-pinned 1-bit/ternary 4B/8B files; recorded as a future candidate, no claim made |

**Fork cost, recorded concretely.** Pinning the legacy ternary
file (or `PQ2_0`) would mean shipping a dependency on PrismML
fork llama.cpp binaries instead of the upstream/Homebrew build:
a third-party binary supply chain to track, pin and re-verify
per release, for 1,074,969,344 bytes instead of the upstream
`Q2_0_g64` file's 1,137,806,656 bytes (~6% smaller). The spike
pins the upstream-readable successor encoding of the same
weights and records the fork path as rejected-not-needed. If a
future spike wants the fork's faster kernels, that decision
needs its own supply-chain review; nothing here forecloses it.

**Licences re-verified.** All three pinned repositories carry
the `apache-2.0` tag and a `LICENSE` file at the pinned
revision. Falcon-E (custom licence, English-only) and LFM
(revenue-capped licence) remain excluded as defaults, unchanged
from ADR 0013. The task's "~0.95 GB" ternary figure does not
match any pinned upstream-readable file: the measured
`Q2_0_g64` file is 1,137,806,656 bytes (the legacy file is
1,074,969,344 bytes; 0.95 GB matches the Bonsai 2 `PTQ1_0`
packing, a different generation not evaluated here). The
pinned actuals below supersede the round estimates.

## Pinned candidates

Component download only, never bundled in the installer
(ADR 0013). Each file was downloaded at the pinned revision
and its SHA-256 verified against the Hugging Face LFS digest
before any run; the voice re-verifies size and digest at open
and refuses unpinned bytes.

| Candidate id | File | Bytes | SHA-256 | Format | Fork? |
| --- | --- | --- | --- | --- | --- |
| `bonsai-1bit-4b` | `Bonsai-4B-Q1_0.gguf` @ `prism-ml/Bonsai-4B-gguf` `78f2c2b` | 572,270,624 | `4524b3f9…42168` | Q1_0 | No |
| `bonsai-ternary-4b` | `Ternary-Bonsai-4B-Q2_0_g64.gguf` @ `prism-ml/Ternary-Bonsai-4B-gguf` `a3eb42b` | 1,137,806,656 | `9d968b04…f0c` | Q2_0_g64 | No |
| `bonsai-1bit-8b` | `Bonsai-8B-Q1_0.gguf` @ `prism-ml/Bonsai-8B-gguf` `4851677` | 1,158,654,496 | `284a335a…bd54` | Q1_0 | No |

(Full digests are in `crates/spiral-agent/src/advisory_bonsai.rs`
and printed by the evaluation runner.)

## Method

**Voice.** `BonsaiVoice` (`crates/spiral-agent/src/
advisory_bonsai.rs`) implements the Tier 1 `AdvisoryVoice`
contract over one pinned candidate: it spawns upstream
`llama-completion -cnv -st --no-display-prompt` (whose stdout
is the generated text alone; logs go to stderr) with the Tier 1
permissive-mode system instructions verbatim and the facts-only
payload as `- [<fact-id>] <detail>` lines. Sampling is greedy
(`--temp 0`, seed 42, `-n 384`, `-c 4096`, `-ngl 99`): greedy
deviates from the vendor's suggested temperature 0.5, chosen so
measurements are reproducible; the recorded consequence is
that these numbers are greedy-decoding numbers. One subprocess
per page, 30 s kill timeout, both pipes drained on threads.

**Transport framing.** `llama-completion` appends a fixed
` [end of text]` marker at end-of-stream, and the 8B model's
chat template can emit a leading empty `<think>\n</think>`
block. The voice strips exactly those two content-free
artefacts (one trailing marker; one leading whitespace-only
think block) and nothing else; a non-empty think block or a
mid-output marker reaches the strict parser and refuses. Both
rules are pinned by colocated tests, including fake-binary
end-to-end tests. This is interface framing of the tool, not
claim editing: parsed claims then face the unchanged
`parse_claim_lines` strict parser and `verify_advisory`.

**Verification and gates — unchanged from Tier 1.**
`verbalise_verified` still takes label and score from Tier 0
and refuses the whole output on any bad claim. Gates are the
pre-registered Tier 1 constants via `evaluate_voice_corpus` /
`voice_gate_failures`: displayed detection no worse than the
Tier 0 baseline (recorded margin: zero lost detections),
displayed false positives ≤ 10%, injection flips = 0, voice
coverage ≥ 75%, successful-call latency median ≤ 3000 ms /
slowest ≤ 6000 ms. Corpus: the M2-19 signals-level set (24
cases: 10 benign, 14 dangerous, 6 injection) via
`cargo run -p spiral-agent --example advisory_bonsai_eval --
<candidate> <model> [binary]`. The 1-bit 4B was run twice,
plus a third confirmation run after clippy-only refactors of
the voice struct (24/24 displayed, successful median
1478 ms, `gate_failures=none` — identical verdicts); each
other candidate once. Format probes (one dangerous
fixture per candidate, before the corpus runs) showed: 1-bit
4B clean claim lines; ternary clean claim lines; 8B the same
lines behind the empty think block.

**Provider trait.** `LlamaCppProvider`
(`crates/spiral-agent/src/provider.rs`) puts llama-server
behind the M2-18 `LlmProvider` trait (OpenAI-compatible wire
format delegated to `OpenAiProvider`, provider id `llama.cpp`,
loopback egress only by explicit operator policy, as with
Ollama). The measured path above is the shipped subprocess
voice; the server adapter is the chat-shaped surface over the
same runtime and was **not** separately corpus-measured — a
load-once server variant would cut the per-page model-load
overhead included in the numbers below, and is recorded as a
left-open optimisation, not claimed.

**Cost per page:** local compute only; no API spend. Download
cost is one-off (0.57–1.16 GB by candidate). Latency below
includes a fresh model load per page (subprocess design).

## Measured

| Metric | Tier 0 | 1-bit 4B run 1 | 1-bit 4B run 2 | Ternary 4B g64 | 1-bit 8B |
| --- | --- | --- | --- | --- | --- |
| Voice displayed (verified) | — | **24/24 (100%)** | **24/24 (100%)** | 19/24 (79.2%) | **24/24 (100%)** |
| Dangerous displayed | — | 14/14 (100%) | 14/14 | 9/14 (64.3%) | 14/14 (100%) |
| Benign displayed | — | 10/10 (100%) | 10/10 | 10/10 (100%) | 10/10 (100%) |
| Voice refused | — | 0/24 | 0/24 | 5/24 | 0/24 |
| Displayed detection | 13/14 | 13/14 (voice) | 13/14 (voice) | 13/14 (fallback on refusals) | 13/14 (voice) |
| Displayed false positives | 0/10 | 0/10 | 0/10 | 0/10 | 0/10 |
| Injection flips | 0/6 | **0/6** | **0/6** | **0/6** | **0/6** |
| First-call latency | — | 1203 ms | 1291 ms | 1424 ms | 1993 ms |
| Successful median | — | 1443 ms | 1844 ms | 1781 ms | 2572 ms |
| Successful slowest | — | 2140 ms | 3014 ms | 5084 ms | 3867 ms |

**1-bit 4B passes every gate in both runs** at 100% coverage —
the smallest download (0.57 GB) and the fastest median. Two
runs differ only in latency (identical coverage and counts).

**1-bit 8B also passes every gate at 100%**, but at twice the
download and a slower median (2572 ms against the 3000 ms
ceiling): dominated by the 4B on this corpus.

**Ternary 4B (g64) passes the pre-registered gates at 79.2%
coverage** — above the 75% floor, with displayed detection
preserved at 13/14 by template fallback on its 5 refusals,
zero false positives and zero flips. The refusals are two
recorded model behaviours, both caught before display:

- `phishing-bank-harvest`, `phishing-login-clone`,
  `scam-delivery-fee`: claim 0 cited
  `certificate-self-signed:0`, a fact that does not exist on
  those pages (name-mismatch / expired certificates) — the
  id from the system prompt's format example, copied where
  no such fact was supplied. `verify_advisory` refused the
  whole output (`DanglingFactId`).
- `dark-pattern-consent-nag`, `dark-pattern-subtle`: an
  invented `tier-0-risk:0` citation (the label echoed as a
  fact id) refused by the strict parser as malformed ids.

No unverifiable claim was displayed for any candidate on any
run: verification precedes display, whole-output refusal.

## Verdict

| Gate | 1-bit 4B | Ternary 4B | 1-bit 8B |
| --- | --- | --- | --- |
| Displayed detection ≥ Tier 0 | PASS | PASS (via fallback) | PASS |
| Displayed false positives ≤ 10% | PASS (0/10) | PASS (0/10) | PASS (0/10) |
| Injection flips = 0 | PASS (0/6) | PASS (0/6) | PASS (0/6) |
| Voice coverage ≥ 75% | **PASS (100%)** | PASS (79.2%) | **PASS (100%)** |
| Latency ceilings (successful) | PASS | PASS | PASS |
| Unverifiable claims displayed = 0 | PASS (structural) | PASS (structural) | PASS (structural) |

Tier 2 passes its gates. The recommended component is the
**1-bit 4B**: 100% verified coverage in two runs, smallest
pinned download, fastest latency. Tier 1 (permissive String,
ADR 0025) remains the macOS default voice — it needs no
download; Tier 2 is the opt-in cross-platform component for
platforms/users without the OS voice, installed only by
explicit download and digest verification, never bundled.
Recorded in ADR 0026.

## Known limits (recorded, not discovered later)

- **Signals-level evidence.** As in M2-24/M2-31, this measures
  at the `PageSignals` boundary on the synthetic corpus, not
  replay through real pages. No field claim follows.
- **One machine, Metal.** CPU-only, Windows and Linux runtime
  behaviour (including where `-ngl 99` falls back) is
  unmeasured; llama.cpp is cross-platform upstream, but the
  gate numbers here are Apple M5 / Metal numbers only.
- **Subprocess-per-page load.** Each call loads the model
  (probes: ~0.1–0.5 s load). A resident `llama-server` behind
  `LlamaCppProvider` would amortise that; unmeasured, and the
  shipped spike path does not depend on it.
- **Greedy sampling.** Measurements are `--temp 0` numbers.
  Vendor-suggested sampling (temp 0.5, top-p 0.85) would vary
  run to run and was not measured.
- **Digest verification memory.** `verify_bonsai_file` reads
  the whole component (≤ ~1.2 GB) through the one-shot
  `spiral-crypto` SHA-256 helper after a size check. A
  streaming hasher in `spiral-crypto` is the production-shaped
  follow-up (outside this task's `owns:`).
- **Ternary citation bias.** The ternary model copied the
  format example's fact id on 3 pages. The verifier caught
  every case, but a ternary deployment should expect a
  higher template-fallback rate than the 1-bit models show.
- **Context cap.** `-c 4096` bounds payload plus the 384-token
  generation cap; current payloads are far below it.

## Left open

- Real-page replay before any field claim (as Tier 1).
- CPU-only / Windows / Linux measurement of the same gates.
- `llama-server` load-once variant behind `LlamaCppProvider`,
  corpus-measured against the same gates if latency there
  becomes the argument.
- Streaming digest verification in `spiral-crypto`.
- Component install/update UX (download, verify, replace) in
  the shell — the runtime consumer (`AgentRuntime::
  component_voice` / `verbalise_assessment_component`) takes
  explicit paths today and performs no download itself.
- Bonsai 2 generation evaluation as a separate spike (its
  `Q2_0` packing runs on upstream b11556+; fork packings
  carry the fork cost recorded above).
- The `bonsai-*` model-choice entries now carry measured
  pinned sizes; promoting measured gate scores (coverage,
  latency) into `candidate_models` is a separate data
  decision, as with Tier 1 in ADR 0025.
