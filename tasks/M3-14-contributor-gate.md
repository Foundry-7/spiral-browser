---
id: M3-14
title: Contributor gate — deterministic intake, evidence contract, anti-slop ratchet for outside PRs
status: done
branch: task/M3-14-contributor-gate
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on: []
owns:
  - .github/workflows/pr-intake-contributor.yml
  - .github/scripts/pr-checks.cjs
  - .github/scripts/pr-checks.test.cjs
  - .github/PULL_REQUEST_TEMPLATE.md
  - scripts/audit-contributor-ratchet.mjs
  - scripts/audit-contributor-ratchet.test.mjs
  - CONTRIBUTING.md
  - SECURITY.md
  - CHANGELOG.md
  - justfile
  - agents/skills/spiral-review/SKILL.md
  - AGENTS.md
  - docs/decisions/0027-contributor-gate.md
  - docs/decisions/README.md
  - tasks/M3-14-contributor-gate.md
accept:
  - "node --test .github/scripts/pr-checks.test.cjs scripts/audit-contributor-ratchet.test.mjs"
  - "node scripts/audit-contributor-ratchet.mjs --self-test"
  - "actionlint .github/workflows/pr-intake-contributor.yml"
  - "bash scripts/doctor.sh"
  - "just check"
---

# M3-14 — Contributor gate (outside contributions only)

Owner direction (2026-12-20): a strict gate for **contributors**. The
owner's existing mechanism (task loop, `scripts/agent.sh` dispatch and
ship, cross-vendor review) is unchanged and exempt. A contributor PR is
one whose author lacks maintain/admin permission on the repository;
intake detects that from the GitHub API on every PR and posts a
`contributor-intake` commit status either way (success, with the
maintainer note, for maintainer PRs), so the status can safely become
a required check without touching the internal flow.

Modelled on OpenChamber's contributor environment (read in the owner's
local checkout 2026-12-20): deterministic `pr-intake` checks loaded
from the base checkout, an evidence contract parsed from the PR body,
a ratcheted anti-slop lint (`check-changed.mjs`), marker-plus-label
waiver semantics, and a maintainer-proxy review skill. Cross-checked
against the Linux kernel, Chromium, Firefox, Rust, CPython and
Apache Fory AI-contribution policies (research summary in ADR 0027).

Scope, in order:

1. **Deterministic intake** (`.github/workflows/pr-intake-contributor.yml`
   + `.github/scripts/pr-checks.cjs`): `pull_request_target` house rules
   (base checkout only, head fetched as passive git data, no install,
   build, test or cache from the head). Size labels XS to XXL from
   counted lines (tests, fixtures and lockfiles excluded). Failing
   checks post one marker comment and one label each; a maintainer
   removing the label waives that check for that PR, auditable by the
   marker that stays behind. Posts the `contributor-intake` status.
2. **Evidence contract** parsed from the PR body: affected-surfaces
   proof rows keyed to the paths touched, visual evidence for
   shell/render changes, no evidence files committed to the branch,
   Known problems must read `None`, and a machine-readable AI-assistance
   disclosure (substantial yes/no, tools, human verification).
3. **Security routing:** diffs touching trust-boundary paths
   (sandbox, IPC, crypto, network, `.github/`, dependency manifests,
   gate scripts) get `human-review-required` and a failing intake
   status until a maintainer waives it.
4. **Anti-slop ratchet** (`scripts/audit-contributor-ratchet.mjs`):
   counts low-evidence Rust patterns (library `unwrap()`, `unsafe`,
   placeholders, primitive `as` casts, source-text tests) plus an
   800-line growth limit, comparing changed files against the base
   per rule. Backlog may stay; growth may not. A correction becomes a
   check: each rule names what to do instead.
5. **Policy surface:** PR template contract, CONTRIBUTING contributor
   section, SECURITY.md AI-report rule, ADR 0027, and the
   `spiral-review` skill's contributor rules (intake failure means
   REQUEST CHANGES without approving; symptom-traced merge bar).
6. **Settings follow-up recorded, not assumed:** branch protection
   gains the `contributor-intake` context once the workflow is green
   on `main`; the task Result records whether the live settings
   change landed or the exact owner command that remains.

Scope widening recorded per AGENTS.md §4.3: `AGENTS.md` joined `owns:`
after `just check`'s tool-coverage audit required the new ratchet
scripts to be named in the live SSOT command table. One table row, no
rule changes.

Out of scope: changes to the owner's ship/review loop, task claiming
for contributors, volume limits (GitHub PR limits are a settings
choice for the owner), and any detector for AI authorship. Style is
not evidence; checks close on rules, never on suspicion.

## Result

Landed as scoped, for outside contributors only. Maintainer PRs skip
intake and receive a success status; the owner's task loop, dispatcher
and ship mechanism are untouched (no changes under `scripts/agent/`,
`agents/prompts/`, or the task-loop skill).

- **Intake.** `.github/workflows/pr-intake-contributor.yml` runs on
  `pull_request_target` from the base checkout only: head fetched as
  passive git data, no head code executed, actions SHA-pinned.
  `.github/scripts/pr-checks.cjs` holds the pure checks (size labels,
  surface proof rows keyed to touched paths, visual evidence and
  committed-artifact detection, known-problems, AI disclosure,
  security-path routing, marker/waiver semantics). Failing checks
  post one marker comment and label; label removal waives;
  `human-review-required` gates trust-boundary paths. One
  `contributor-intake` commit status per head.
- **Ratchet.** `scripts/audit-contributor-ratchet.mjs` counts five
  low-evidence rules plus the 800-line growth limit per changed file
  against the base (renames/deletions handled), endpoint mode for
  intake (`--base <sha> --head <ref>`), worktree mode locally, and a
  `just ratchet` recipe. Deliberately-bad probe in a scratch repo:
  an added library `unwrap()` + TODO exits 1 in both modes; clean
  tree exits 0. The probe caught and fixed a realpath bug in the
  CLI entry check (macOS `/tmp` symlink made the CLI exit 0
  silently); the fix is in the shipped script.
- **Policy surface.** PR template contract (parseable proof table,
  disclosure fields, Known problems), CONTRIBUTING contributor-gate
  section, SECURITY.md AI-report rule (reproduce it yourself, say if
  a tool helped, no private material into external prompts), ADR 0027,
  `spiral-review` skill contributor rules (intake failure blocks
  approval; symptom-traced bar; finding discipline), AGENTS.md
  command-table row for the ratchet (tool-coverage), CHANGELOG entry.
  Scope widening for `AGENTS.md` recorded above.
- **Phase 0 settings audit (2026-12-20, `gh api`).** Default branch
  `main`; classic branch protection requires PR + `check` + `deny` +
  `review/cross-vendor`, admins included, no force-push; required
  approving reviews 0, code-owner review off, signatures off,
  conversation resolution off, no rulesets. CODEOWNERS routes to
  `@Foundry-7/owners` (the old dead `@spiral/*` teams are gone on
  `main`). Org teams visible to the audit token: `miton-maintainers`
  and the owners team behind CODEOWNERS.
- **Settings follow-up, deliberately not done pre-merge:** adding
  `contributor-intake` to required status checks before this workflow
  is on `main` would block every PR, including this one, because
  `pull_request_target` workflows run from the base branch. After
  merge, the owner runs:

  ```bash
  gh api -X PUT repos/Foundry-7/spiral-browser/branches/main/protection \
    -f 'required_status_checks[strict]=false' \
    -f 'required_status_checks[contexts][]=check' \
    -f 'required_status_checks[contexts][]=deny' \
    -f 'required_status_checks[contexts][]=review/cross-vendor' \
    -f 'required_status_checks[contexts][]=contributor-intake' \
    -f 'enforce_admins=true' \
    -F 'required_pull_request_reviews[dismiss_stale_reviews]=false' \
    -F 'required_pull_request_reviews[require_code_owner_reviews]=false' \
    -F 'required_pull_request_reviews[required_approving_review_count]=0' \
    -F 'restrictions=null' \
    -f 'required_linear_history[enabled]=false' \
    -f 'allow_force_pushes[enabled]=false' \
    -f 'allow_deletions[enabled]=false' \
    -f 'block_creations[enabled]=false' \
    -f 'required_conversation_resolution[enabled]=false' \
    -f 'lock_branch[enabled]=false' \
    -f 'allow_fork_syncing[enabled]=false'
  ```

  i.e. the current protection object with one context appended. Not
  attempted from this session: AGENTS.md §6 asks the owner first for
  repo-settings changes, and the token here could not be confirmed
  to hold admin on the org repo.

Commands run, with outcomes:

- `bash scripts/doctor.sh` — healthy.
- `node --test .github/scripts/pr-checks.test.cjs scripts/audit-contributor-ratchet.test.mjs`
  — 19 pass, 0 fail. (One initial failure was a real parser bug: the
  disclosure field regex used `\s*` and swallowed the next line;
  fixed to same-line spaces with the test kept.)
- `node scripts/audit-contributor-ratchet.mjs --self-test` — all pass.
- Scratch-repo deliberate-bad probe (both ratchet modes, exit 1 on
  bad, exit 0 on clean) — pass after the realpath fix above.
- `actionlint .github/workflows/pr-intake-contributor.yml` — clean.
- `just ratchet origin/main` — no new findings.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`, full tests,
  build, orphan-exports + tool-coverage, doc-drift 0 findings).
  First run failed tool-coverage on the two new scripts; fixed by
  the AGENTS.md command-table row.
- `cargo deny check` — not run: no dependency or manifest changes
  (deny job covers it in CI).

Cross-vendor review round 2 (same reviewer, fresh head) requested
changes on two further defects, both fixed and regression-tested:
intake now also triggers on label/unlabel events so a maintainer
waiver clears the failing status immediately instead of waiting for a
push; and test-code splitting brace-matches each `#[cfg(test)]` item
instead of slicing at the first attribute, which had exempted all
production code after mid-file test helpers (`policy.rs:94`,
`websocket.rs:121` reproduced). Node suites now 27 pass.

Cross-vendor review round 1 (antigravity-cli/Gemini, review_critical)
requested changes with four reproducible defects; all four fixed by
the author and regression-tested: multi-line HTML comments now strip
across lines in `pr-checks.cjs` (the template's own Known-problems
comment reproduced the false block), the ratchet compares against the
merge-base instead of endpoints (divergent-main scenario tested in a
scratch repo), integration-test paths count as test code, and git
resolves per platform instead of a hardcoded `/usr/bin/git`. Node
suites now 24 pass. The round's one non-defect note (tool-coverage in
the review sandbox, where the runner resets `AGENTS.md` to `origin/main`)
was verified against the PR diff; local `just check` is green.

Left open, no silent drops: required-check settings change above
(post-merge owner step); issue-side intake and GitHub PR limits
(deferred in ADR 0027); live-fire test on a real fork PR once the
workflow is on `main` (first outside PR exercises it; the unit tests
and the scratch probe are the pre-merge evidence).
