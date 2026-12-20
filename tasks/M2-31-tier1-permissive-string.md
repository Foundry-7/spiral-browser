---
id: M2-31
title: Tier 1 retry — permissive String-mode voice experiment
status: done
branch: task/M2-31
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-24
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo deny check"
  - "test -n \"$(find crates/spiral-agent -type f -name '*.rs' 2>/dev/null)\" && test -z \"$(find crates/spiral-agent -type f -name '*.rs' -exec grep -L ADR-0009 {} + 2>/dev/null)\""
  - "just check"
---

# M2-31 — Tier 1 retry: permissive String-mode voice (M2-24 follow-on)

Follow-on spike ticketed 2026-12-20 at owner direction after
web research (Apple Foundation Models documentation +
developer forums) found the M2-24 write-off untested one
mode in: `SystemLanguageModel.Guardrails.
permissiveContentTransformations` skips the framework
guardrail check for **String generation only** — guided
(`@Generable`) generation keeps default guardrails, per
Apple's docs. M2-24 used guided generation, so the
dangerous-page refusals (0/14) may be an artefact of mode
choice, not of the model. This spike tests the other mode
before Tier 1 is categorically written off.

Depends on M2-24 (shim, verification pipeline, corpus gates,
ADR 0024). Scope, timeboxed:

1. **Permissive String-mode shim path.** Extend the Swift
   shim with a String-generation mode using
   `SystemLanguageModel(guardrails: .permissiveContentTransformations)`:
   the model emits claim lines in a strict documented format
   (claim text + bracketed fact-id list per line); the Rust
   side parses strictly — any unparseable line refuses the
   whole output as typed `MalformedOutput`, exactly like
   today's verification failures. Guided mode stays as-is
   for comparison; neither mode serves production until the
   gate below passes.
2. **Same verification, same gates.** `verbalise_verified`
   unchanged (Tier 0 label/score; every claim
   `verify_advisory`-checked; whole-output refusal on any
   bad claim). Measure on the M2-19 corpus: overall coverage
   vs the same 0.75 floor, dangerous-subset coverage as the
   diagnostic headline, FP ≤10%, injection flips =0,
   successful-call latency vs the same ceilings, refusal
   reasons recorded per case. Run the guided mode again in
   the same session as the control (numbers must reproduce
   M2-24 run 2 region: ~6/24 displayed).
3. **Known limits recorded, not discovered later:** Apple
   documents that the underlying model may still refuse some
   prompts in permissive mode (framework check bypassed,
   model-level refusal possible); the 4,096-token session
   context cap bounds payload size (chunking is production
   work, out of scope here); permissive mode is for
   transforming sensitive source material per Apple's
   guidance — our payloads are Tier 0 facts only, so the
   content being transformed is factual warning text, which
   is the documented use case.
4. **Decision record (ADR 0025, amending 0024):** if String
   mode reaches ≥75% overall coverage with verifier-clean
   claims and no gate regressions, Tier 1 revives in
   permissive-String mode (parser contract + recorded
   residual-refusal handling as the production design); if
   model-level refusals still block dangerous content, the
   write-off becomes categorical with both modes measured —
   re-gate only on OS/model change. Windows AI APIs remain
   untested (no Windows host) unless the platform check
   changes.

Kill gates: unchanged (audit §8 / ADR 0024 constants).
Provenance (ADR-0009): every new `.rs` file carries the
origin notice. Sequencing note: claim serially vs
M2-20..M2-30 (all own `crates/spiral-agent/`).

## Result

Permissive String mode measured and passing every
pre-registered gate in both runs; Tier 1 revives in
permissive-String mode per ADR 0025, with the guided-mode
write-off standing for guided generation. What changed:

- `crates/spiral-agent/swift/advisory_voice.swift`: one shim,
  mode argument (`guided` default/absent = unchanged M2-24
  path; `permissive-string` = `SystemLanguageModel(guardrails:
  .permissiveContentTransformations)` String generation via
  `session.respond(to:)`, emitting `{"claims_text": …}`).
  Model-level refusals still report as `refused:…`.
- `crates/spiral-agent/src/advisory_voice.rs`: `VoiceMode`
  (Guided/PermissiveString) threaded through
  `AppleFoundationVoice` (`with_mode`, mode-aware recorded
  name); new `apple_permissive_string_voice()` factory (typed
  unsupported off macOS under its own name); new public
  `parse_claim_lines` — strict documented format
  `<claim text> [<fact-id>, …]` per line, blank lines ignored,
  any unparseable line (or no lines) refuses the whole output
  as typed `MalformedOutput` with the physical line number,
  no partial claims; `VoiceGateReport` gains
  `voice_displayed_dangerous`/`voice_displayed_benign` so
  dangerous-subset coverage is the recorded diagnostic.
  `verbalise_verified` and all gate constants unchanged.
  Colocated tests: parser acceptance + 17 malformed shapes +
  empty output, String-mode end-to-end (good lines display,
  malformed line → `MalformedOutput`, dangling citation →
  unchanged verifier), per-class coverage counting, mode
  names/args, off-macOS typed factory, real macOS permissive
  smoke (Ok or typed refusal).
- `crates/spiral-agent/src/lib.rs`: re-exports
  (`apple_permissive_string_voice`, `parse_claim_lines`,
  `VoiceMode`).
- `crates/spiral-agent/examples/advisory_tier1_eval.rs`: mode
  argument (`permissive-string`; default guided control,
  unknown argument exits 2) and per-class coverage lines.
- `crates/spiral-browser/src/agent.rs`: default `os_voice()`
  is now the permissive String voice (ADR 0025);
  `os_permissive_string_voice()`,
  `verbalise_assessment_permissive_string()`,
  `advisory_tier1_permissive_string_report()` and
  `advisory_tier1_permissive_string_gate_failures()` added;
  guided `advisory_tier1_report` documented as the control.
  Tests pin the typed-outcome contract and permissive name.
- `docs/research/2026-12-advisory-tier1-permissive-string.md`
  (new): method, strict format, both permissive runs + guided
  control, gate table, known limits.
- `docs/decisions/0025-advisory-tier1-permissive-string-outcome.md`
  (new) + README index: Tier 1 revives in permissive-String
  mode (parser contract + typed residual-refusal handling as
  the production design); guided write-off stands; re-gate
  triggers recorded.

Measured (reference machine: Apple M5, 16 GB, macOS 27.0,
Swift 6.4.4; M2-19 corpus, Tier 0 baseline 13/14 detection,
0/10 FP, 0 flips; one session, back-to-back): guided control
6/24 displayed, dangerous 0/14, success median 1829 ms /
slowest 1965 ms, sole gate failure coverage — reproducing
M2-24 run 2 (~6/24). Permissive run 1: **24/24 displayed,
dangerous 14/14, benign 10/10, 0 refused, flips 0, FP 0,
success median 1522 ms / slowest 2710 ms, gate_failures=none**.
Permissive run 2: identical coverage, success median
1666 ms / slowest 2589 ms, gate_failures=none. Full per-case
refusal reasons (guided) in the research note.

Commands run (each its own call):

- `bash scripts/doctor.sh` — healthy.
- Swift feasibility probes (scratch under `.agent/probe/`,
  deleted after): permissive model available; dangerous
  facts verbalised in String mode (~2.4 s) while the same
  payload guardrail-refused under guided generation; an
  example-based format spec fixed a literal-placeholder
  misread, then locked (no coverage-driven prompt tuning).
- `swiftc -O -parse-as-library` standalone shim build +
  direct shim smoke, both modes — permissive strict-format
  lines out; guided `refused:` guardrail outcome on the same
  payload.
- `cargo test -p spiral-agent advisory_voice` — 15/15 pass.
- `cargo run -p spiral-agent --example advisory_tier1_eval`
  — guided control 6/24 (above).
- `cargo run -p spiral-agent --example advisory_tier1_eval
  -- permissive-string` — runs 1–2, 24/24 both (above).
- `cargo test -p spiral-agent -p spiral-browser` — pass
  (spiral-agent 152 lib + 17 integration, spiral-browser 42;
  0 failures).
- `cargo deny check` — exit 0 (pre-existing warnings only;
  no new dependencies).
- Accept provenance command (`find crates/spiral-agent -name
  '*.rs'` + `grep -L ADR-0009`) — pass; every `.rs` carries
  ADR-0009.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full
  test suite, build, orphan-exports audit 0 orphans
  (spiral-agent 232 symbols, spiral-browser 35), doc-drift
  0 findings).

Left open (recorded in ADR 0025 / research note): real-page
replay before any field claim (signals-level corpus only);
model-level residual refusals possible per Apple (0/48 calls
observed — typed fallback design does not depend on it);
4,096-token session cap bounds payloads (chunking is future
work, re-gate trigger); re-gate on OS/model/prompt/parser
change; Windows AI APIs untested (no Windows host; typed
unsupported, no adapter faked); `apple-foundation-models`
candidate score stays `estimated` (download size, unaffected).
