---
id: M3-68
title: Never publish a superseded bot review draft
status: claimed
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

_Not started._
