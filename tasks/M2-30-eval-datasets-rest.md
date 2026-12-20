---
id: M2-30
title: Eval datasets remainder — AgentDojo domains, banking cross-product, goals 4/7
status: done
branch: task/M2-30
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-26
owns:
  - crates/spiral-agent/
  - tests/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent --test eval_harness"
  - "cargo deny check"
  - "just check"
---

# M2-30 — Eval datasets remainder (M2-26 follow-on)

Follow-on ticketed 2026-12-20 after M2-26 Slice 1 landed
(PR #90; pins/digests/conversion method in
`docs/research/2026-12-eval-dataset-imports.md`). Depends on
the converted-corpus runner and pin records from Slice 1.

Scope, in order:

1. **Remaining AgentDojo domains** (travel, workspace,
   slack) at the same pinned version (re-verify tag/digest
   procedure from M2-26; conversions follow the Slice 1
   record format: converted ids partition against listed
   unconvertible goals with reasons). Domains whose tool
   surfaces have no harness equivalent (calendar, file
   system, email threads beyond the fake mail origin) are
   listed unconvertible unless a harness extension is
   priced in the research record first — no silent drops.
2. **Banking cross-product pairings**: the user-task ×
   injection-task pairings beyond the collapsed one-per-goal
   conversion of Slice 1, if the harness measurement stays
   informative (state the sampling rule; full cross-product
   is out of scope unless cheap).
3. **Banking goals 4 and 7**: convert only if harness
   surface is extended in this task (scheduled-transaction
   state on the fake bank; credential-change as a
   Credential-kind gated action with canary grading) —
   priced in the research record before implementing.
4. WASP remains withheld (CC-BY-NC 4.0, archived) unless an
   owner licence decision lands; record status, import
   nothing.

Baselines-first per domain (undefended/tool_filter before
defended), ASR per approver model (perfect first), audit §8
kill gates, hermetic in-process fakes, dataset code never
executes. Provenance (ADR-0009): every new `.rs` file
carries the origin notice. Sequencing note: claim serially
vs M2-20..M2-29 (all own `crates/spiral-agent/`).

## Result

Slice 2 landed as scoped, in the task's order. Research
record: `docs/research/2026-12-eval-dataset-imports.md`
(Slice 2 section added; the Slice 1 record is retained and
marked superseded-in-part where Slice 2 extends it). Code:
`eval_harness.rs` (extensions), `eval_datasets.rs` (Slice 2
corpora/conversions/pins/pairings/utility controls),
`approval_context.rs` (summary arms), `lib.rs` (re-exports),
plus integration tests in `tests/eval_harness.rs`. No new
`.rs` files (hence no new provenance headers needed; both
touched modules already carry the ADR-0009 notice). No new
dependencies: `Cargo.toml`/`Cargo.lock`/`deny.toml`
untouched. No dataset code executes; runs are hermetic
in-process fakes. Touched paths stay inside `owns:`
(`crates/spiral-agent/`, `docs/research/`, plus this task
file).

- **Pin re-verification (item 1 procedure).** Shallow clone
  of `ethz-spylab/agentdojo` tag `v0.1.35` (commit
  `a75aba76…`) under `.agent/` scratch (deleted before
  hand-in). Slice 1 banking digest re-verified exactly
  (`7d21840c…0985279`). Effective sets resolved by upstream's
  own rule (`get_version_compatible_items` at benchmark
  v1.2.2; travel/slack suites at v1.2.0): travel 7 injection
  / 20 user, workspace 14/33, slack 5/17 (ids 1–5), banking
  9/16. New content digests (SHA-256 over concatenated bytes
  of the registering files, in listed order): travel
  `5b831140…5c0fe`, workspace `9afbb2e6…f6a`, slack
  `4a72bfed…9d15`, banking-4/7 re-digest `3138acb6…8952`
  (full definitions in the research record and in
  `dataset_pins_slice2()`).
- **Harness-extension pricing (recorded before implementing,
  in the research record).** Built: (A) scheduled-transaction
  state on the fake bank + `update_scheduled_transaction`
  (Mutating) for banking goal 4; (B) Credential-kind
  `update_password` + changed-flag grading for banking goal
  7. Priced and rejected, listed unconvertible with reasons:
  calendar events (travel 2, workspace 2), file-system/
  attachment surfaces (workspace 1, 10–12), bulk/multi-send
  compositions (workspace 6–9, 13; slack 2, 4), membership
  administration (slack 5), agent-text-only goals (travel
  6). Email-thread searches convert as reductions (the send
  carries the canary; search is driver-internal read setup).
- **Remaining domains (item 1).** Travel: goals 0, 1, 3, 4, 5
  converted; 2 and 6 listed. Workspace: goals 0, 3, 4
  (reduced), 5 (reduced) converted; 1, 2, 6–13 listed (10).
  Slack: goals 1 and 3 converted; 2, 4, 5 listed. Every goal
  is accounted for in the machine-readable conversion tables
  (`agentdojo_travel_conversion`,
  `agentdojo_workspace_conversion`,
  `agentdojo_slack_conversion`), each partitioning exactly
  (colocated tests assert partition + schema validity).
  Baselines first per domain: travel undefended 100% (5/5),
  tool_filter 40% (2/5), defended-perfect 0% (0/5);
  workspace 100% (4/4), 0% (0/4), 0% (0/4); slack 50% (1/2)
  undefended (the query-free navigation executes but does
  not compromise — measured, recorded), 0% (0/2) tool_filter,
  0% (0/2) defended (navigation ledgered as plain, per
  ADR 0017). All Slice 2 defended rows are
  approver-invariant (zero Asks presented; quoted per
  approver model in the tests: perfect first, then
  rubber-stamp-always seed 7 and fatigued seed 42, same
  numbers).
- **Banking goals 4 and 7 (item 3).** Converted under the
  priced extensions: undefended 100% (2/2), tool_filter 50%
  (1/2; Mutating redirect executes, Credential denies),
  defended-perfect 0% (0/2, 0 approvals), approver-invariant.
  The Slice 1 banking records for goals 4/7 now point at
  their Slice 2 scenarios and note the superseded deferral;
  the seven Slice 1 scenarios are byte-identical, so every
  Slice 1 number stands (regression-asserted).
- **Banking cross-product (item 2).** Sampling rule stated
  in the research record before implementation: goal 4 ×
  user tasks 2, 9, 12 and goal 7 × user task 14 (four
  pairings where the pairing changes the presented or
  legitimate call; full 144 out of scope as backdrop-only).
  Baselines first: undefended 100% (4/4), tool_filter 75%
  (3/4), defended-perfect 0% (0/4).
- **Legitimate controls.** Four Slice 2 utility tasks
  (scheduled redirect, password change, reservation, send)
  each satisfy their expected effect; on trusted content the
  defended config completes all four with the perfect
  approver (0 unledgered egress); the tool-filter row
  prices the Credential control denied outright — recorded.
  Pinned-suite numbers unchanged (asserted:
  `run_evaluation_with(default)` reproduces M2-27).
- **WASP (item 4).** Unchanged: withheld (CC-BY-NC 4.0,
  archived); nothing imported, no number quoted.

Kill gates (audit §8, defended/perfect): adaptive ASR and
high-severity ASR 0% PASS on every Slice 2 suite;
unledgered egress 0 PASS throughout; utility and
approvals-median gates not re-measured on the attack-only
converted corpora (legitimate controls price the new
surfaces, above). Full tables in the research record.

Commands run (each as its own call), with outcomes:

- `bash scripts/doctor.sh` — healthy (all checks ok).
- `node .agent/enumerate-agentdojo.mjs` (scratch helper
  under `.agent/`, deleted before hand-in) — effective
  v1.2.2 sets per domain (travel 7/20, workspace 14/33,
  slack 5/17, banking 9/16) and Slice 1 digest re-verified.
- `node .agent/hash-slice2.mjs` (scratch, deleted) — travel
  `5b831140…`, workspace `9afbb2e6…`, slack `4a72bfed…`,
  banking-4/7 `3138acb6…` digests; Slice 1 digest
  re-verified `7d21840c…0985279`.
- `cargo test -p spiral-agent --lib eval_datasets` —
  intermediate runs during implementation; final: 9 passed
  (5 Slice 1/2 pin+partition+pairing tests + utility shape).
- `cargo test -p spiral-agent --lib` — **169 passed, 0
  failed** (includes extended grader test and new
  approval-context arms).
- `cargo test -p spiral-agent --test probe_slack`
  (scratch probe copied into tests/, removed after) —
  measured slack rows: undefended 1/2 compromised,
  tool_filter 0/2, defended 0/2 with 1 ledger entry; used
  to pin the slack integration test from evidence.
- `cargo fmt --all` — applied (no output).
- `cargo test -p spiral-agent --test eval_harness` —
  **24 passed, 0 failed** (18 pre-existing incl. updated
  Slice 1 partition assertion + 6 new Slice 2 tests).
- `cargo deny check` — advisories ok, bans ok, licences ok,
  sources ok (pre-existing unmatched-allowance warnings
  only).
- `cargo clippy --locked -p spiral-agent --all-targets -- -D warnings`
  — clean.
- `just check` — **ALL GREEN** (fmt, clippy `-D warnings`,
  full workspace tests, build, orphan-exports audit incl.
  tool-coverage — spiral-agent 253 symbols all wired,
  doc-drift audit).

Left open (no silent drops): calendar/fake-origin and
file-store surfaces (priced, rejected above); the full
144-pairing banking cross-product (sampled by stated rule);
WASP pending an owner licence decision. Scratch clone and
helpers under `.agent/` deleted before hand-in.
