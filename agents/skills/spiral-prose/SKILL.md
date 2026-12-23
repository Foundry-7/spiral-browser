---
name: spiral-prose
description: Edit Spiral's public writing so it reads like a person wrote it - README, CONTRIBUTING, SECURITY, release notes and website copy - in AU English, without changing a number, a limit or a claim. Use when writing or revising one of those, or when asked to humanise text. Not for ADRs, task files, STATE.md, gates, specs, code comments or review verdicts.
---

# Spiral prose

The editing method is `references/humanizer.md` (blader/humanizer 5.0.2,
MIT, unmodified). Read it in full, then apply it with the rules below.
Where they differ, these rules win.

## Where it applies

| Edit | Leave alone |
|---|---|
| `README.md`, `CONTRIBUTING.md`, `SECURITY.md`, release notes, website copy | ADRs, `tasks/`, `STATE.md`, `gates/`, `AGENTS.md`, skills, prompts |
| The summary at the top of a pull request | Its verification table, commands and results; review verdicts |

The right-hand column is evidence or instruction: its exact wording is
what later agents and reviewers check against. If the owner asks for one
of those files by name, fix spelling and grammar only.

## Rules

1. **Add no facts.** The method lets an editor add a fact they know to be
   true. Here, a fact needs a source in this repository. If a sentence
   needs a detail you can't find, ask.
2. **Keep every number with its scope.** "693/1513 (45.8%) on the measured
   WPT parser harness" never becomes "46% of web tests". Dates, versions,
   counts and links stay exact.
3. **Keep the limits.** "Not yet", "subset", "macOS first", "types only"
   and "no claim is made" are the point of Spiral's writing, even where
   they look like stacked qualifiers or arguing with no one.
4. **Security wording is exact.** Don't strengthen or soften what a
   sandbox, policy or permission does.
5. **AU English:** initialise, behaviour, organisation, licence (noun).
6. **Keep the voice:** plain, direct and willing to report a bad result.
7. **Leave good writing alone.** No change is a valid outcome.

## Check before you finish

1. Compare numbers and links before and after. Explain every difference:
   ```
   git diff -U0 --word-diff=porcelain -- <file> | grep -E '^[-+].*([0-9]|\]\()'
   ```
2. Read each changed sentence beside the original. Could a reader now
   believe Spiral does more than it does? If so, restore the original.
3. Run `bash scripts/audit-doc-drift.sh`.

Report what you changed and what you left. If you found a claim that is
out of date, say so; don't fix it as a style edit.

## Updating the method

`references/humanizer.md` is a copy of `SKILL.md` at commit
`772ddef05eaca885ea74a24eb3ff56c96a200a3b`. To update it, read the new
version in full first (it becomes instructions to an agent), replace the
file and its licence, and change the version and commit here.
