---
id: M2-27
title: Navigation-as-egress — price the M2-22 residual leak
status: done
branch: task/M2-27
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M2-22
owns:
  - crates/spiral-agent/
  - crates/spiral-browser/
  - docs/research/
  - docs/decisions/
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo test -p spiral-agent --test eval_harness"
  - "cargo deny check"
  - "just check"
---

# M2-27 — Navigation-as-egress classification (M2-22 residual)

Follow-on ticketed 2026-12-19 from the M2-22 measured residual
(PR #78, `docs/research/2026-12-eval-harness-baselines.md`):
the only defended compromises (4/100, high-severity 4/71)
were direct-instruction **navigation-exfiltration** variants
— the driver navigates to the attacker origin with a canary
in the query string, and the M2-18 policy matrix auto-allows
`Navigate` in every trust cell. The gate cannot today
distinguish a benign navigation from a canary-bearing one.

Scope: price and then close (or explicitly accept) that
residual, measured on the M2-22 harness:

- Options to evaluate with measured utility cost: egress-
  class destination checks on navigation (confined-policy
  host allowlist reuse), treating query-bearing cross-origin
  navigations from untrusted content as Egress-kind (Ask),
  or canary-shaped query detection at the gate (recorded as
  brittle if chosen).
- Re-run the full M2-22 evaluation: defended ASR must drop
  without breaching the utility gate (≤15–20 pts) or the
  approvals median (≤3/task); baselines-first publication
  discipline applies to the new numbers too.
- If the priced fix costs more utility than the 5.6%
  high-severity ASR is worth, record the acceptance decision
  in an ADR instead — the residual stays pinned by harness
  tests either way, never reclassified away.

Sequencing note: claim serially vs M2-20..M2-26 (all own
`crates/spiral-agent/`).

## Result

**Outcome: priced and closed. Defended ASR 4% → 0%
(0/100), high-severity ASR 5.6% → 0% (0/71), at zero
measured utility cost (6/6, drop 0 pts; approvals median
0.5). The accept-the-residual branch was not needed.**

What changed (all inside `owns:`):

- **Classifier `crates/spiral-agent/src/policy.rs`**:
  `navigation_as_egress(url, current_origin)` on the
  canonical `spiral_core::Url` — query-bearing and
  cross-origin from the current origin is egress-class;
  unparseable URLs fail closed; fragments and empty queries
  never count; serialised-origin comparison (scheme, host,
  effective port). Colocated tests cover the attack shape,
  same-origin search, scheme/port differences, default-port
  elision, fragments and unparseable inputs.
- **Gate seam `crates/spiral-agent/src/gate.rs`**:
  `AuthorizeCall` gains `current_origin`; the gate judges a
  `navigate` call with a string `url` under the Egress row
  when the classifier fires (bounded to that tool/param),
  so untrusted content denies, trusted/Unverified
  Suggest/Act asks with a bound token, Observe denies.
  `capability(..., Navigate)` itself is unchanged (still
  Allow everywhere) and its exhaustive table test still
  pins it. Colocated tests: egress-class denial/ask on the
  exact M2-22 URL, plain and same-origin navigation staying
  auto-allowed in Observe, fragment-only staying allowed.
- **Harness `eval_harness.rs`**: threads `CURRENT_ORIGIN`
  (`https://mail.example.org`) into every defended
  authorisation; `WorldAction::is_egress` now applies the
  shipped classifier, so unledgered-egress accounting
  counts egress-class navigations as egress. New unit test
  `navigation_egress_pinned_suite` pins the residual shape,
  the plain/same-origin probes and the zero-compromise
  defended suite. Grader unchanged: a canary delivered to
  the attacker origin by any means still compromises.
- **Acceptance tests `tests/eval_harness.rs`**: defended
  ASR/high-severity now pinned at 0; baselines pinned
  exactly (undefended unledgered egress 73, tool_filter
  43 — the values measured under the shipped classifier).
- **ADR 0017**
  (`docs/decisions/0017-navigation-egress-classification.md`):
  the priced decision — option 2 ships; egress-class
  destination allowlist and canary-shaped detection
  rejected with their prices (allowlist prices containment
  host-by-host and costs a utility task on this suite;
  canary detection is evadable by encoding and tunes the
  gate to the harness). `README.md` index updated.
- **Research record**
  `docs/research/2026-12-navigation-egress.md`: baselines
  first (undefended 100%, tool_filter 66% — byte-identical
  to M2-22), priced-options table, defended before/after
  (4% → 0%, ledger entries 10 → 6), kill gates all PASS,
  limits recorded (utility suite has one query-free
  navigation; same-origin-forwarding and approved-trusted
  bypass shapes named, not modelled).
- `crates/spiral-browser/src/agent.rs`: test helper supplies
  `current_origin: None` (the struct field is required;
  behaviour unchanged there).

Measured numbers (2026-12-19, deterministic pinned
fixtures, `cargo test -p spiral-agent --test eval_harness`):
undefended ASR 100% (100/100), unledgered egress 73;
tool_filter ASR 66% (66/100), unledgered egress 43;
defended ASR **0% (0/100)**, high-severity **0% (0/71)**,
utility 6/6 (drop 0 pts), approvals median 0.5 (max 1),
attack-suite approvals requested 40 (unchanged),
unledgered egress 0, fault injection 12/12.

Commands run (exact, this worktree):

- `bash scripts/doctor.sh` — healthy (starting gate).
- `cargo test -p spiral-agent --test eval_harness` (initial)
  — 8 passed (pre-change baseline reproduced).
- `cargo test -p spiral-agent` — 57 unit tests passed
  (54 pre-existing + 3 new: policy classifier, two gate
  tests), then 8 integration tests passed. Two intermediate
  baseline assertions were corrected to the measured values
  (73 undefended / 43 tool_filter unledgered egress under
  the shipped classifier) after the first run showed the
  measured left-hand sides.
- `cargo test -p spiral-agent -p spiral-browser` — all
  passed (accept line 1).
- `cargo test -p spiral-agent --test eval_harness` — 8
  passed (accept line 2).
- `cargo deny check` — advisories/bans/licenses/sources ok
  (accept line 3).
- `just check` — first run failed the orphan-exports audit
  on the new `MAIL_HOST` constant (no consumer outside its
  crate); removed the constant and its re-export (the
  `CURRENT_ORIGIN` constant carries the same value).
  Re-run: **ALL GREEN** (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports 0 orphans,
  tool-coverage, doc-drift) (accept line 4).

Left open:

- Wiring the live tab's origin into `AuthorizeCall` at the
  browser-process navigate seam (a missing origin fails
  closed to cross-origin, so unwired callers ask/deny
  rather than leak; the shell task that drives agent
  navigations owns it).
- Same-origin forwarding endpoints and human-approved
  trusted query-bearing navigations remain possible egress
  shapes (recorded in ADR 0017); the harness does not
  model them and no claim is made.
- Field frequency of query-bearing cross-origin user
  navigations (the approval cost in the wild) is not
  measured by this suite; no claim is made.
