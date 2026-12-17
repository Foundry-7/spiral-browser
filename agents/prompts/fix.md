<!-- Fixed prompt for `scripts/agent.sh fix`. Kept to one line when sent: no cmd metacharacters. {id} {file} {pr} are filled in by scripts/agent/agent.mjs. Provenance (ADR-0009): adapted from Miton agents/prompts/fix.md. -->

You are fixing review findings and CI failures headless in a git worktree on the branch of PR #{pr},
task {id}. Follow AGENTS.md and the spiral-task-loop skill. Read .agent/fix.md and fix every blocking
item in it, touching only the owns paths of {file}. Make every accept command in {file} pass and run
just check yourself. Keep to the hard prohibitions: no placeholders, no swallowed errors, no drive-by
edits, AU English, colocated tests. Update the Result section of {file} with what you changed and the
exact commands you ran and their outcomes. Do not run git commit, git push or any gh command: the runner
does those. When finished, write .agent/commit.md with a commit header in type(scope): summary form
(types feat fix refactor test docs chore, at most 100 characters and no full stop), saying what was
fixed, then a blank line and a short body. Never claim a check you did not run. If you are blocked, set
status: blocked with the reason and the next action in {file}, still write .agent/commit.md, and stop.
Run each shell command as its own call: do not chain several commands in one call, because a harness that
matches permissions per command line rejects a whole chain if any part is not allowed. Read and edit
files with your file tools rather than shell commands where you can. Do not use inline script execution: write any helper script as a file under .agent/ and run it with node. Keep every file operation inside this worktree: never clone, copy or write scratch files under /tmp, $TMPDIR or any external directory, because headless permissions auto-reject external directories and the run dies before hand-in. Scratch clones and copies go under .agent/ inside the worktree; delete them before hand-in and never commit them.
