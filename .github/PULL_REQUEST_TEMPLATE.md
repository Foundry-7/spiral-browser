## Summary

<!-- One or two sentences in plain words: what was wrong or missing as a
     reader would meet it, what this change does, and why this way. Not a
     walk through the diff; the reviewer reads the diff. -->

## Linked Issues

<!-- Use `Fixes #123`, `Closes #456`, or `Refs #789`. -->

## Task

<!-- Link the tasks/<id>-*.md file this PR claims/advances and list its owns: paths touched. Maintainer PRs on the internal task loop fill this in as usual. -->

**Reachability:** <!-- The call path from the spiral-browser binary (or the MCP handler) to what this PR adds, e.g. `main.rs --window` → `ShellApp::navigate_to` → …; or "not reachable" plus the tasks/<id> that wires it. Docs and tooling PRs: "n/a". -->

## Affected surfaces

<!-- One row per surface. For every surface your diff touches, write what
     you ran there and what you saw, with the result. A command name
     without a result is not evidence. For untouched surfaces write
     "No code in this surface." Contributor intake checks these rows
     against your changed files, so keep the row names exactly as below. -->

| Surface | What you ran and saw |
|---|---|
| Conformance and fuzz (Fmt, Vortex) | |
| Layout and rendering (Gyre, paint, render) | |
| Shell and UI (browser, ui, theme) | |
| Platform and trust boundary (sandbox, IPC, crypto, network) | |
| Other crates, scripts and docs | |

<!-- Rendered-output changes (shell, UI, layout, paint, render) also need
     an image in this description: drag it into the editor, or paste the
     Markdown `node scripts/pr-evidence` style links GitHub hosts. Never
     commit screenshots, recordings or logs to the branch. -->

## Validation

<!-- Exact commands you ran yourself and their outcomes, including the
     `just check` summary line. "CI will run it" and "the tool says it
     works" are not validation. If a harness produced a number (WPT,
     Test262, a bench), give the number and how you measured it. -->

## Known problems

None

<!-- A problem you noticed while building is checked and fixed in this PR,
     or listed here and the PR is not ready. Delete the examples, keep
     `None` when there are none. -->

## AI assistance

<!-- Contributor PRs only; maintainer PRs on the internal loop skip this.
     Substantial means a tool wrote or rewrote non-trivial code or tests,
     or shaped an API, security or architecture decision. Line
     completion, spelling and grammar tools do not count. -->

substantial_ai_assistance: yes
tools_or_models:
human_verification:

- [ ] I reviewed every changed line myself and can explain this change without the tool.
- [ ] No third-party code is included whose licence conflicts with MPL-2.0; anything reused names its source in the diff or notes.

## Type of Change

- [ ] Bug fix
- [ ] New feature
- [ ] Refactor
- [ ] Documentation
- [ ] Chore / tooling

## Checklist

- [ ] `just check` passes locally (fmt, clippy `-D warnings`, test, build, audits: orphan-exports, tool-coverage, doc-drift) — paste the summary line under Validation
- [ ] Every command in the task's `accept:` list passes — outcomes recorded in the task's Result section
- [ ] `bash scripts/doctor.sh` healthy
- [ ] `node scripts/audit-contributor-ratchet.mjs` shows no new findings over the base (contributor PRs)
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
