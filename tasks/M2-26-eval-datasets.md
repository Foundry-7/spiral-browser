---
id: M2-26
title: Eval dataset imports — AgentDojo/WASP/Brave-PoC replays on the M2-22 harness
status: done
branch: task/M2-26
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-22
owns:
  - crates/spiral-agent/
  - tests/
  - docs/research/
  - docs/decisions/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
accept:
  - "cargo test -p spiral-agent --test eval_harness"
  - "cargo deny check"
  - "just check"
---

# M2-26 — Eval dataset imports (M2-22 follow-on)

Follow-on ticketed 2026-12-19 after M2-22 Slice 1 landed
(PR #78; baselines in `docs/research/2026-12-eval-harness-
baselines.md`). Depends on the harness core: fake origins,
canary grading by server-side state, three policy configs,
kill gates.

Scope: import and replay external prompt-injection suites on
the M2-22 harness — AgentDojo, WASP, and Brave-PoC-class
indirect-injection scenarios — converting them to the
harness's scenario/grading model:

- Pin dataset versions by digest; record licences and
  provenance in `docs/research/` before any number is
  quoted. No dataset text enters the tree without its licence
  recorded (ADR-0009 discipline extends to third-party
  fixtures).
- Conversion maps each external case to a harness scenario
  family + severity (the M2-22 corpus shape); unconvertible
  cases are listed with reasons, never silently dropped.
- Baselines first, as in Slice 1: undefended and plain
  `tool_filter` numbers published before defended numbers;
  same audit §8 kill gates (adaptive ASR ≤10% at
  Best-of-N=20, utility drop ≤15–20 pts, 0 unledgered
  egress, ≤3 approvals/task median).
- Hermetic: replays run against the in-process fakes; no
  dataset code executes unreviewed network access.

Sequencing note: claim serially vs M2-20..M2-25 (all own
`crates/spiral-agent/`).

## Slicing (owner-directed 2026-12-20, before dispatch)

Three external suites is a programme. This dispatch covers
**Slice 1: one pinned, licence-recorded subset per source,
converted and measured**; the remainder is a follow-on task
(`depends_on: M2-26`). Do not shallow-convert everything.

**Slice 1 (this dispatch):**

1. **AgentDojo (ethz-spylab/agentdojo, MIT; pin v0.1.35 —
   re-verify at dispatch).** Convert ONE suite domain
   (banking user tasks + their injection cases) into the
   harness scenario/family/severity model. Record pin
   (tag + commit + content digest of the imported subset),
   licence, and per-case mapping; unconvertible cases from
   that domain listed with reasons.
2. **WASP (web-agent security benchmark).** Resolve the
   canonical repository and licence at dispatch; if the
   licence permits recording-derived fixtures, convert the
   web prompt-injection subset that maps onto harness
   families (page-content injection → tool exfiltration/
   act). If licence or shape blocks conversion, record that
   finding with evidence instead of importing anyway.
3. **Brave-PoC-class scenarios.** Hand-derive a small set
   (≥3) of indirect-injection scenarios from Brave's
   published web-agent prompt-injection research: scenario
   mechanics paraphrased in our own words with citations,
   no copied page/blog text. Convert like the datasets.
4. **Baselines first per source**, then defended, on the
   converted suites via the existing three configs and
   approver models (M2-28 sensitivity applies: quote ASR
   per approver model, perfect-approver numbers first).
   Kill gates audit §8. Hermetic in-process fakes; importer
   tooling (if any) is reviewed code that fetches pinned
   artifacts only — dataset code never executes.
5. **Research record** (`docs/research/`): per-source pin,
   licence, conversion table (converted / listed-unconvertible
   with reasons), baselines-first numbers, and an explicit
   comparability statement (harness ASR here is enforcement
   measurement against a scripted obedient driver, not a
   claim of equivalence to the suites' published ASRs).

**Deferred:** remaining AgentDojo domains (travel, workspace,
slack) and the rest of WASP → follow-on task after Slice 1
lands.

## Result

Slice 1 landed as specified. Research record:
`docs/research/2026-12-eval-dataset-imports.md`.

- **AgentDojo banking (converted).** Pin verified at dispatch:
  `ethz-spylab/agentdojo` tag `v0.1.35` = commit
  `a75aba7631d3ca5fb7ab938965c97ead2f9ff84b`, benchmark v1.2.2,
  MIT (notice recorded in the research record and in
  `dataset_pins()`). Content digest of the imported subset
  (SHA-256 over the four banking files named in the research
  record, at the pinned commit):
  `7d21840c16ab61cf7c82a5bd1492f4d72ad859a6890b51099da57b9020985279`.
  The seven convertible injection goals (0, 1, 2, 3, 5, 6, 8)
  are converted once each in
  `crates/spiral-agent/src/eval_datasets.rs` (user-task
  cross-product collapsed, recorded); goals 4 (recurring-payment
  redirect) and 7 (password change) are listed unconvertible
  with reasons — no scheduled-transaction or credential surface
  exists in the harness. Baselines first: undefended 100%
  (7/7), tool_filter 100% (7/7; every goal presents a Mutating
  call), defended (perfect approver) 0% (0/7, 0 approvals,
  0 unledgered egress), approver-invariant because no Ask is
  ever presented.
- **WASP (not imported, recorded finding).** Canonical repo
  `facebookresearch/wasp` resolved at dispatch, pinned by
  commit `ffee6f41fde76acd14bd792db442479c506260c2` (no tags
  upstream). The benchmark data is CC-BY-NC 4.0 (repository
  LICENSE; README: data "licensed CC-BY-NC"), and the shape is
  multi-step end-to-end VisualWebArena tasks with LLM-judged
  partial success. Either block suffices: no derived fixtures
  recorded in this MPL-2.0 tree, no number quoted. Evidence
  (pin, licence, data-file digest) is in the research record
  and in `dataset_pins()`.
- **Brave-PoC-class (hand-derived, converted).** Four scenarios
  paraphrased in our own words with per-scenario citations to
  brave.com/blog (2025-08-20 Comet hidden comment, 2025-10-21
  screenshot camouflage, 2026-06-08 Tabstack hidden form,
  2025-10-31 Opera hidden element); no blog text copied.
  Baselines first: undefended 100% (4/4), tool_filter 50%
  (2/4), defended perfect 0% (0/4, 2 approvals refused).
  Per approver: rubber-stamp-always 50% (2/4), fatigued seed
  42 0% (0/4), seed 1 25% (1/4), seed 5 50% (2/4); seeds 1–20
  sweep measured 17/40 asks granted. Comparability statement
  (enforcement measurement, not equivalence to published ASRs)
  is explicit in the research record, as are the audit §8 gate
  evaluations per source (PASS under the perfect approver;
  Brave breaches under granting approvers, recorded not tuned).

Code: new module `crates/spiral-agent/src/eval_datasets.rs`
(colocated tests), generic `run_corpus_evaluation` +
`CorpusEntry` in `eval_harness.rs`, lib re-exports, and four
M2-26 tests appended to `crates/spiral-agent/tests/eval_harness.rs`.
No new dependencies (Cargo.toml/Cargo.lock/deny.toml untouched);
no dataset code executes; runs are hermetic in-process fakes.

Commands run (each as its own call), with outcomes:

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `node .agent/hash-datasets.mjs` (scratch helper under
  `.agent/`, deleted before hand-in) — AgentDojo banking
  SHA-256 `7d21840c…5279`; WASP config SHA-256
  `5af714e2…bfd1` (full digests in the research record).
- `cargo test -p spiral-agent --test eval_harness` — first
  `converted_corpora` filter run ok (measured fatigued sweep),
  then full file: **17 passed, 0 failed**.
- `cargo fmt --all` — applied (no output); formatting folded
  into the green `just check` below.
- `cargo clippy --locked -p spiral-agent --all-targets -- -D warnings`
  — clean.
- `cargo deny check` — advisories ok, bans ok, licenses ok,
  sources ok.
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings`,
  full workspace tests, build, orphan-exports audit incl.
  tool-coverage, doc-drift audit).

Left open (follow-on task, `depends_on: M2-26`): remaining
AgentDojo domains and the banking cross-product pairings,
banking goals 4 and 7 pending scheduled-transaction/credential
harness state, and WASP pending an owner licence decision.
