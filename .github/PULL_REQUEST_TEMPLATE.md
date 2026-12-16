## Summary

<!-- One or two sentences. -->

## Linked Issues

<!-- Use `Fixes #123`, `Closes #456`, or `Refs #789`. -->

## Task

<!-- Link the tasks/<id>-*.md file this PR claims/advances and list its owns: paths touched. -->

## Type of Change

- [ ] Bug fix
- [ ] New feature
- [ ] Refactor
- [ ] Documentation
- [ ] Chore / tooling

## Checklist

- [ ] `just check` passes locally (fmt, clippy `-D warnings`, test, build, audits: orphan-exports, tool-coverage, doc-drift) — paste the summary line
- [ ] Every command in the task's `accept:` list passes — outcomes recorded in the task's Result section
- [ ] `bash scripts/doctor.sh` healthy
- [ ] New public APIs have unit tests in the same file under `#[cfg(test)] mod tests`
- [ ] Task file Result section updated (do NOT edit `STATE.md` — the orchestrator owns it)
- [ ] `CHANGELOG.md` updated under `[Unreleased]`
- [ ] Commit message follows `type(scope): description` (see `AGENTS.md`)
- [ ] No new clippy warnings introduced
- [ ] No `unwrap()` introduced in library code

## Security

- [ ] This change touches IPC, sandbox, network, crypto, or renderer input — extra review requested
- [ ] This change introduces no new panics, OOM surfaces, or unbounded allocations

## Reviewer Notes

<!-- Anything the reviewer should know: trade-offs, follow-ups, design alternatives rejected. -->
