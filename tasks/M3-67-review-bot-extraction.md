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
first-appearance order and selects the last message
containing both `<h3>Spiral review</h3>` and the
`spiral-review-meta` marker, falling back to the last
message when none is structured (unchanged fail-closed
behaviour at Post review). Diagnosed from the failed
#163/#166 bot runs: the agent exited 0 but its final
text was not the structured review, so the old
last-message-only extraction found nothing to post.

Commands run (in this worktree, macOS):

- `python3 -c "import yaml; yaml.safe_load(open('.github/workflows/pr-review.yml'))"` —
  parses.
- `node --test scripts/review-extract.test.mjs` —
  5 passed: structured review found when not last,
  split across one message's text events, last of
  several structured messages wins, unstructured
  fallback unchanged, non-text events ignored. The
  test reads the jq program out of the workflow file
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
