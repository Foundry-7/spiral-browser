---
id: M3-67
title: Review bot posts the structured review even when it is not the last message
status: claimed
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

_Not started._
