# ADR 0027 — Contributor gate: deterministic intake, evidence contract and an anti-slop ratchet for outside PRs

- **Date:** 2026-12-20
- **Status:** Accepted (owner-directed)
- **Task:** M3-14 (`tasks/M3-14-contributor-gate.md`)
- **Evidence:** primary policy texts read 2026-12-20 (Linux kernel
  coding-assistant and generated-content guidelines, Chromium and
  Firefox AI coding policies, Rust LLM-usage policy, CPython AI-tools
  guide, Kubernetes/Gateway API AI policy, Servo AI-usage policy,
  Apache Fory AI contribution policy, ASF generative-tooling guidance,
  Linux Foundation generative-AI guidance) and the OpenChamber
  contributor environment in the owner's local checkout
  (`pr-intake.yml`, `pr-checks.cjs`, `oxlint.anti-slop.config.ts`,
  `scripts/check-changed.mjs`, the `pr-review` skill).

## Context

Spiral already gates its own work hard: the task loop, `just check`,
both audits, required `check`/`deny` statuses and the cross-vendor
review status. Outside contributions had no equivalent contract.
CONTRIBUTING asked for disclosure in one sentence, the PR template
was checkboxes with no parseable evidence, and nothing distinguished a
reviewed human-directed change from generated output nobody had run.

The research converged on one enforceable core across otherwise
different postures (Servo bans generated content; Ladybird closed
public PRs; the kernel, Chromium, Firefox, CPython and Rust disclose
and hold the author responsible): the human author must understand,
test and defend every line; disclosure is required for substantial
assistance; maintainers may close rule-breaking contributions without
detailed review; and style is never evidence of authorship. OpenChamber
adds the machinery that makes those sentences stick: deterministic
intake that runs before any model review, marker-comment waiver
semantics, a ratchet instead of a blanket lint, and a review skill
that refuses approval until the symptom is traced to the changed path.

Spiral's internal loop is agent-built under human direction by design
(AGENTS.md §4), so a ban would be unenforceable hypocrisy. The gate
therefore binds contributors only, keyed on the one signal that
cannot be faked from a fork: author permission on the repository.

## Decision

1. **Scope is outside contributors.** A PR whose author holds
   maintain/admin permission skips intake and receives a success
   `contributor-intake` status. Everyone else goes through intake.
   The internal task loop, dispatcher and ship mechanism are
   unchanged.
2. **Deterministic intake before review.** `pull_request_target`
   workflow, base checkout only, head fetched as passive git data, no
   head code executed. It posts size labels and enforces the evidence
   contract from `.github/scripts/pr-checks.cjs`: surface proof rows
   for touched paths, visual evidence for rendered output, no
   committed evidence files, `Known problems: None`, and a
   machine-readable AI-assistance disclosure. Failing PRs are not
   reviewed; one marker comment per check, posted once.
3. **Waiver by label removal.** A maintainer removing a check's label
   waives that check for that PR; the marker comment remains as the
   record, and a clean pass retires the marker so the check re-arms.
   Trust-boundary paths (sandbox, IPC, crypto, network, `.github/`,
   manifests, gate scripts) carry `human-review-required`, i.e. the
   waiver *is* the maintainer clearance.
4. **Anti-slop ratchet, not blanket lint.** Counts of low-evidence Rust
   patterns (`unwrap()` in library code, `unsafe`, placeholders,
   primitive `as` casts, source-text tests) and an 800-line growth
   limit are compared per rule over changed files against the base.
   Backlog may stay; growth fails. Runs from the base checkout in
   intake and locally via `node scripts/audit-contributor-ratchet.mjs`.
   A correction becomes a check: new review standards land as ratchet
   rules or tests, not as prose alone.
5. **Disclosure with a definition.** Substantial assistance (tool wrote
   non-trivial code/tests, or shaped an API, security or architecture
   decision) requires the template fields: tools/models and the
   human verification actually done. Trivial use (completion, spelling)
   does not. The author must explain the change without the tool;
   replies relayed from a tool are a conduct issue. Provenance: no
   third-party code whose licence conflicts with MPL-2.0, and tool
   terms must permit contributing the output under this licence
   (Apache/LF baseline). No AI-authorship detectors: checks close on
   rules, never on suspicion or writing style.
6. **Status, then settings.** Intake posts one `contributor-intake`
   commit status per head. Making it a required check on `main` is a
   repository-settings change recorded in the task Result; until then
   the label set and status are the visible gate and review refuses
   approval while intake fails (spiral-review skill).

Banned outright for contributors, as in every researched policy:
commit evidence files to the branch; unattended agents opening PRs or
replying in review; removing or bypassing a check without a maintainer
(label edits, template deletion, editing gate scripts in the same PR
that needs them to pass — such diffs are `review_critical` tier and
human-review-required by path).

## Consequences

Contributors get a checklist that runs before a human is bothered,
and a fast local reproduction of the same verdict. Maintainers keep
one auditable waiver gesture and lose the obligation to line-review
unproven diffs. The cost is a new workflow to maintain and a ratchet
to extend as review standards evolve; the first extension follows the
correction-becomes-a-check rule above. Internal flow carries no new
obligations.

Deferred, recorded in the task: issue-side intake (`in-house` labels),
GitHub per-user PR limits, and a merge-share circuit breaker (Rust's
50% rule) once volume data exists.

## Wiring

Implemented by M3-14: `.github/workflows/pr-intake-contributor.yml`,
`.github/scripts/pr-checks.cjs` (+ tests),
`scripts/audit-contributor-ratchet.mjs` (+ tests), PR template and
CONTRIBUTING/SECURITY contracts, `spiral-review` skill contributor
rules, `just ratchet` recipe.
