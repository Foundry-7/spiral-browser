---
id: M2-24
title: Advisory Tier 1 spike — Apple Foundation Models voice via Swift shim
status: done
branch: task/M2-24
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-19
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo deny check"
  - "just check"
---

# M2-24 — Advisory Tier 1 spike (ADR 0013, deferred from M2-19)

Follow-on spike ticketed 2026-12-19 after M2-19 Slice 1 landed
(PR #75; ADR 0016). Depends on the Tier 0 floor: facts,
classifier, claim verifier, corpus gates.

Scope (ADR 0013 Tier 1): Apple Foundation Models as the
macOS-first default voice — a Swift shim with guided
generation into the advisory schema, behind the M2-19
facts-only escalation contract:

- Swift shim + Rust FFI boundary, `#[cfg(target_os = "macos")]`
  with typed unavailable-errors elsewhere (never a silent
  fallback to another tier). Zero bundle weight: the OS
  provides the model.
- Guided generation constrained to the advisory claim schema;
  **every emitted claim verified against Tier 0 facts**
  (`verify_advisory`) before display — unverifiable claims are
  dropped or the whole voice output refused, recorded either
  way. The model carries no authority (ADR 0013): it cannot
  permit, block, or act.
- Measured on the M2-19 corpus (and M2-22 harness when it
  lands): detection vs the Tier 0 baseline by a recorded
  margin at the recorded false-positive ceiling, injection
  corpus must not flip verdicts, latency per page on the
  reference machine. Gate failure → Tier 0 templates only,
  recorded as an ADR 0013 amendment.

Windows AI APIs adapter only if the platform surface allows
(record the check; do not fake it). Provenance (ADR-0009):
every new `.rs` file carries the origin notice.
Sequencing note: claim serially vs M2-20..M2-23 (all own
`crates/spiral-agent/`).

## Result

Tier 1 spike implemented and measured; the pre-registered gate
fails on coverage, so per ADR 0013 the shipped copilot remains
Tier 0 templates only (ADR 0024). What changed:

- `crates/spiral-agent/src/advisory_voice.rs` (new, ADR-0009
  provenance header): `AdvisoryVoice` trait over the facts-only
  payload, `verbalise_verified` (Tier 0 label/score + every
  claim checked by `verify_advisory`; any bad claim refuses the
  whole output), typed `VoiceError` (Unavailable /
  UnsupportedPlatform / ShimFailed / MalformedOutput / Refused /
  Verification — never a silent tier fallback), corpus
  evaluator + pre-registered gates as constants
  (`VOICE_MIN_COVERAGE` 0.75, FP ceiling 0.10, latency
  3000/6000 ms on successful calls). Colocated tests: mock
  voices for good/uncited/dangling/empty/unavailable, payload
  injection-exclusion, mock corpus gates, typed off-macOS
  factory, real macOS smoke test (Ok or typed
  Unavailable/Refused).
- `crates/spiral-agent/swift/advisory_voice.swift` (new): thin
  Swift shim, Apple Foundation Models guided generation
  (`@Generable` claim schema) over a JSON stdin/stdout protocol,
  availability + guardrail outcomes as JSON errors, 30 s Rust-side
  timeout kill. Subprocess boundary chosen over in-process FFI
  to keep zero `unsafe` (AGENTS.md §6; `spiral-sandbox`
  precedent). Zero bundle weight: the OS provides the model.
- `crates/spiral-agent/build.rs` (new): macOS-only `swiftc -O
  -parse-as-library` compile of the shim into `OUT_DIR`, path via
  `SPIRAL_ADVISORY_VOICE_SHIM`; missing/failing `swiftc` warns and
  leaves the voice typed-unavailable at runtime — the build never
  breaks for the shim.
- `crates/spiral-agent/src/lib.rs`: module + re-exports.
- `crates/spiral-agent/examples/advisory_tier1_eval.rs` (new):
  corpus measurement runner (key=value gate report).
- `crates/spiral-browser/src/agent.rs`: consumer —
  `os_voice()`, `verbalise_assessment()`,
  `advisory_tier1_report()`, `advisory_tier1_gate_failures()`,
  plus a typed-outcome test.
- `docs/research/2026-12-advisory-tier1-voice.md` (new): method,
  pre-registered gates, both measured runs, Windows surface check
  (recorded not attempted — no Windows toolchain on this host; no
  adapter faked), verdict table.
- `docs/decisions/0024-advisory-tier1-os-voice-outcome.md` (new)
  + README index: Tier 1 gate fails on guardrail coverage;
  Tier 0 templates remain; re-gate conditions recorded.

Measured (reference machine: Apple M5, 16 GB, macOS 27.0,
Swift 6.4.4; M2-19 corpus, Tier 0 baseline 13/14 detection,
0/10 FP, 0 flips): run 1 voice displayed 10/24, run 2 (reframed
prompt, shipped) 6/24; **all 14 dangerous pages guardrail-
refused in both runs** ("The model's safety guardrails were
triggered"); displayed detection 13/14 preserved via recorded
template fallback; FP 0/10; injection flips 0/6 both runs;
successful-call latency median 1737 ms / slowest 1980 ms (run 2)
within ceilings. Coverage gate FAIL (41.7% / 25.0% vs 75% floor)
→ Tier 0 templates only, per ADR 0013 gate rule. Full numbers
and per-case refusals in the research note.

Commands run (each its own call):

- `bash scripts/doctor.sh` — healthy.
- Swift feasibility probe (availability + one guided generation,
  scratch file under `.agent/`, deleted after): available,
  correct cited claim, 2.73 s cold.
- `cargo fmt --all` — clean.
- `cargo test -p spiral-agent advisory_voice` — 9/9 pass
  (after `-parse-as-library` shim fix; initial build had warned
  and the smoke test had passed via typed Unavailable).
- `cargo run -p spiral-agent --example advisory_tier1_eval` —
  run 1: displayed 10/24, refused 14 (all dangerous,
  guardrail), flips 0, first-call 2595 ms; run 2 after prompt
  reframe + successful-latency fields: displayed 6/24, refused
  18, flips 0, success median 1737 ms / max (successful) 1980 ms.
- `cargo test -p spiral-agent -p spiral-browser` — pass
  (doc-tests 0; all unit/integration green).
- `cargo deny check` — advisories ok, bans ok, licenses ok,
  sources ok (no new dependencies).
- `cargo clippy --locked -p spiral-agent -p spiral-browser
  --all-targets -- -D warnings` — clean (one bool-assert clippy
  finding in the new browser test fixed).
- `just check` — ALL GREEN (fmt, clippy workspace, full test
  suite, build, orphan-exports audit 0 orphans, tool-coverage,
  doc-drift 0 findings).

Left open: re-gate on a future OS/model whose guardrails permit
verbalising dangerous-class facts (coverage is the blocking
gate; latency already passes — re-run the example against the
same pre-registered gates); Windows AI APIs adapter on a Windows
host; `candidate_models` Apple entry stays `estimated` until a
passing re-gate; signals-level corpus only (M2-22 replay before
any field claim).
