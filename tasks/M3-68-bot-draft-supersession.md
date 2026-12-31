---
id: M3-68
title: Never publish a superseded bot review draft
status: done
branch: task/M3-68
agent: opencode/openrouter/~deepseek/deepseek-flash-latest
depends_on:
  - M3-67
owns:
  - .github/workflows/pr-review.yml
  - scripts/review-extract.test.mjs
  - tasks/M3-68-bot-draft-supersession.md
  - CHANGELOG.md
accept:
  - "python3 -c \"import yaml; yaml.safe_load(open('.github/workflows/pr-review.yml'))\""
  - "node --test scripts/review-extract.test.mjs"
  - "just check"
---

# M3-68 — Never publish a superseded bot review draft

Found in M3-67 review round 2. M3-67's extraction
prefers the agent's final message whenever it attempts
a review (heading or marker at a line start), and only
then searches earlier messages under a strict shape.
The remaining hole: an earlier complete `pass` draft
followed by a final unstructured correction ("this
should be blocked", with no heading or marker attempt)
still publishes the draft. The bot's
`spiral-review-bot` agent definition already demands
exactly one structured review as the final output;
this task hardens the workflow side so a superseded
draft can never be posted.

## Goal

1. An earlier strict-shaped draft is selected only
   when the final message contains no correction
   signal at all; any final text after a draft that
   reads as a correction/replacement suppresses it
   (the run then fails closed at Post review).
2. The extraction tests cover: pass draft +
   unstructured correction (nothing structured
   extracted), pass draft + plain trailing remark
   with no correction semantics (draft still found,
   M3-67 behaviour preserved), and the M3-67 matrix.

## Integration sketch

Bot agent output stream → `pr-review.yml` extraction →
Post review → verify/enforce. Boundary unchanged from
M3-67: only the agent's own messages are considered,
and Post's secret scan plus heading/marker checks
still gate publication.

## Reachability

`pr-review.yml` on a PR → review agent → extraction →
posted Spiral Bot comment → `review/cross-vendor`
status. `scripts/review-extract.test.mjs` drives the
workflow's own jq program over fixture streams.

## Result

Done. The review-run extraction in `pr-review.yml` now
defines `correction_signal` and checks it after the
existing final-message review attempt branch: an earlier
strict-shaped draft is selected only when the final
message carries no correction/replacement signal. When
the final message is an unstructured correction after a
pass draft (for example "this should be blocked"), the
extractor yields that final text instead of the draft, so
Post review fails closed with no structured comment rather
than publishing the superseded draft. The signal covers
correction/replacement wording (correction, revise, amend,
replace, supersede, retract, withdraw, override,
disregard/ignore, scratch that, never mind, changed my
mind, on second thought, wrong, mistake, instead, actually,
do-not post/merge/approve/publish, should/must/needs to be
blocked/rejected/held, negative pass/merge/approve, and
block/reject/hold statements or bare verdict tokens); plain
trailing remarks with no such signal still keep the
M3-67 earlier-draft behaviour. Comments in the workflow
record the fail-closed outcome. `CHANGELOG.md` gained the
Fixed entry.

Commands run (in this worktree, macOS):

- `python3 -c "import yaml; yaml.safe_load(open('.github/workflows/pr-review.yml'))"` —
  parses with no output/exit 0.
- `node --test scripts/review-extract.test.mjs` —
  14 tests passed: the 9 M3-67 extraction cases, the 2
  M3-67 fallback wiring checks, and the 3 M3-68 cases
  (pass draft + unstructured correction extracts nothing
  structured and returns the correction; a table of
  correction/replacement signals suppresses the draft;
  pass draft + plain trailing remark still extracts the
  draft). The test reads the jq program from the workflow
  file itself.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports incl.
  tool-coverage, doc-drift).

No leftovers; no deviations.
