<!-- Fixed prompt for `scripts/agent.sh run`. Kept to one line when sent: no cmd metacharacters. {id} {file} {pr} are filled in by scripts/agent/agent.mjs. Provenance (ADR-0009): adapted from Miton agents/prompts/task.md. -->

You are running headless in a git worktree on branch task/{id}, already claimed, with draft PR #{pr}
open. Follow AGENTS.md and the spiral-task-loop skill. Complete {file}: touch only its owns paths, make
every accept command pass, and run just check yourself before hand-in. Keep to the hard prohibitions: no
placeholders, no swallowed errors, no drive-by edits, AU English, colocated tests for new public
functions, and every new file reachable by a consumer. Fill in the task Result section with the exact
commands you ran and their outcomes, keep its Reachability section true (the call path from the binary to what you
built), give every leftover a task file under tasks/ that owns it, and set status: done. Never ship security behaviour as data
or a stub to stay inside owns: set status: blocked and ask instead. Do not run git commit, git push or any gh
command: the runner does those. When finished, write two hand-in files: .agent/commit.md with a commit
header in type(scope): summary form (types feat fix refactor test docs chore, at most 100 characters and
no full stop), then a blank line and a short body, and .agent/pr.md with the PR description (what
changed, the commands you ran and their outcomes, anything left open). The runner checks your changes
stay inside owns, checks the header and the Result section, commits, pushes, re-runs every accept
command itself outside any sandbox, and marks PR #{pr} ready only when they pass and status is done.
Never claim a check you did not run. If you are blocked, set status: blocked with the reason and the next
action in the task file, still write .agent/commit.md, and stop. Run each shell command as its own call:
do not chain several commands in one call, because a harness that matches permissions per command line
rejects a whole chain if any part is not allowed. Read and edit files with your file tools rather than
shell commands where you can. Do not use inline script execution: write any helper script as a file under .agent/ and run it with node. Keep every file operation inside this worktree: never clone, copy or write scratch files under /tmp, $TMPDIR or any external directory, because headless permissions auto-reject external directories and the run dies before hand-in. Scratch clones and copies go under .agent/ inside the worktree; delete them before hand-in and never commit them.
