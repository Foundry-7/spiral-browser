---
id: M2-31
title: Tier 1 retry — permissive String-mode voice experiment
status: claimed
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
