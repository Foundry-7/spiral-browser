---
id: M3-67
title: Review bot posts the structured review even when it is not the last message
status: done
branch: task/M3-67
agent: opencode/muse-ember-1.1
depends_on:
  - M3-17
owns:
  - .github/workflows/pr-review.yml
  - .github/workflows/ci.yml
  - scripts/review-extract.test.mjs
  - AGENTS.md
  - tasks/M3-67-review-bot-extraction.md
  - CHANGELOG.md
accept:
  - "python3 -c \"import yaml; yaml.safe_load(open('.github/workflows/pr-review.yml'))\""
  - "node --test scripts/review-extract.test.mjs"
  - "just check"
---

# M3-67 — Review bot posts the structured review even when it is not the last message

Found in M3-53 review (and on #163): the `automation` job
fails intermittently with "Review completed without
creating a new structured Spiral Bot PR comment". The
review agent completes successfully, but the workflow's
extraction (`pr-review.yml`, review-run step) only reads
the agent's **last** text message. When the structured
review (`<h3>Spiral review</h3>` plus the
`spiral-review-meta` marker) is followed by any other
text, the Post step refuses it as unstructured and the
verify step fails the job. The bot's verdict is then
lost even though the agent produced one.

## Goal

1. The review-run extraction selects the last message
   whose text contains both the heading and the meta
   marker, falling back to the last message only when
   no structured message exists (so the existing
   fail-closed Post/verify behaviour is unchanged for
   genuinely unstructured runs).
2. A node test (`scripts/review-extract.test.mjs`)
   exercises the workflow's actual jq program against
   fixtures: structured review in a non-final message
   is extracted; unstructured output still yields no
   heading (the Post step keeps failing closed).

## Integration sketch

Bot agent final output stream (JSONL) → extraction in
`pr-review.yml` → Post review (secret scan, structured
check, comment) → verify/enforce verdict. Boundary:
untrusted model output still passes the secret scan and
the heading/marker checks before anything is posted;
the change only widens *which* of the agent's own
messages is considered, never what may be posted.

## Reachability

`pr-review.yml` on a PR → review agent → extraction →
posted Spiral Bot comment → `review/cross-vendor`
status. The node test drives the extraction program
checked out of the workflow file itself.

## Result

Done. The review-run extraction in `pr-review.yml`
now groups the agent's text events by message in
first-appearance order and selects a structured
review under a strict shape (round 1): the final
message may carry a preamble but must have the
heading on its own line and the verdict marker —
naming this HEAD — as its last non-blank line;
earlier messages must additionally start with the
heading. Mere mentions of the two strings never
qualify, and with no structured message the last
message is used so unstructured runs still fail
closed at Post review. Diagnosed from the failed
#163/#166 bot runs: the agent exited 0 but its final
text was not the structured review, so the old
last-message-only extraction found nothing to post.
Known limit (round 1, narrowed round 2): an earlier
complete pass draft followed by an unstructured
correction (no heading/marker attempt) would still
publish the draft → M3-68. A final message that
attempts a review at all always wins over drafts,
however its marker is spaced (round 2 — the selector
preferring a compact-marker draft over a spaced-marker
final `blocked` review was the round-2 blocker).

The extraction test is also wired into CI's script
tier (`.github/workflows/ci.yml`, widened owns —
review round 1): `.github/*` changes classify as
the script tier, so the suite runs on workflow-only
diffs too.

Commands run (in this worktree, macOS):

- `python3 -c "import yaml; yaml.safe_load(open('.github/workflows/pr-review.yml'))"` —
  parses.
- `node --test scripts/review-extract.test.mjs` —
  9 passed: structured review found when not last,
  split across one message's text events, last of
  several structured messages wins, unstructured
  fallback unchanged, non-text events ignored, a
  later remark merely naming both strings ignored,
  a quoted review inside narration not selected,
  preamble-before-heading on the final message
  tolerated, and a final blocked review (spaced
  marker) kept over an earlier pass draft. The test
  reads the jq program out of the workflow file
  itself, so it exercises the shipped filter.
- `just check` — ALL GREEN (fmt, clippy `-D warnings`,
  workspace tests, build, orphan-exports incl.
  tool-coverage, doc-drift), re-run after the doc
  updates below.

Leftovers (each names its owner):

- An agent run that never emits a structured message
  still fails closed (by design); if that recurs at
  rate, a bounded retry belongs with the bot voice
  work → M3-18 (bot voice) / M3-23 (bot hardening)
  owns the surrounding workflow changes.

Deviations recorded: `AGENTS.md` gained the new test
file in its node test-suite command row (the
tool-coverage audit requires scripts/ tools to be
referenced there).
