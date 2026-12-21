# Design and process audit — 2026-12-21

Scope: `origin/main` at `2aa2539` (after PR #109), open PR #110, the
102 merged PRs, the dispatcher (`scripts/agent/`, `scripts/wave.sh`),
CI and bot workflows, branch protection, `tasks/`, `PLAN.md`,
`STATE.md` and the front-door docs. Read-only audit; nothing was
changed. Findings cite the file that shows them.

## 1. Summary

The individual components are mostly good and well tested. The
review loop did catch real defects (the IPv4-mapped IPv6 SSRF bypass,
the aws-lc feature leak, the CSP eval chain). The failure is at the
**integration and process level**:

1. **Security components are built but bypassed.** The sandbox, the
   per-site renderer host, the security-policy suite and the agent
   trust matrix all exist. The user-facing paths built since (the
   windowed shell, downloads, the MCP bridge) go around them.
2. **The merge gate checks itself.** AI writes, AI reviews (cheap
   Flash-tier models), the agent tooling merges with the owner's
   token, and the one review gate GitHub enforces is a commit status
   that the same tooling posts. On outside PRs a prompt-injectable
   bot can post it.
3. **Phase gates are not enforced.** M2 closed and M3 started with
   the M2 exit criteria unmet. New seams keep being built on
   foundations that don't exist yet: PR #110 adds service workers
   while page `<script>` execution doesn't exist.
4. **Throughput outruns verification.** 47 task PRs added about
   159,000 lines in about five days. The median task PR is 2,033
   lines, 24 PRs are over 2,000, and the median time from opening to
   merge is 31 minutes. No review at that rate can catch design-level
   bypasses, and none did.

## 2. Design findings

### Crucial

**D1. An AI reviewer on outside PRs can satisfy a required check (PR #104, #107).**
`.github/workflows/pr-review.yml` runs on `pull_request_target` with
the `pr-review` environment secrets. The model reads text the PR
author controls (body, comments, diff, `head/` files). A `pass`
verdict posts `review/cross-vendor=success`, which `main` requires.
- Outside authors get the maker label `contributor`, which never
  equals the reviewer's maker. So `status_eligible=true` for every
  outside PR, including one a DeepSeek model wrote that DeepSeek
  then reviews. The cross-vendor rule is empty exactly where it
  matters.
- `OPENROUTER_API_KEY` sits in the model process's environment. The
  `read` tool's limit to the checkout is enforced only by opencode's
  permission layer (`.opencode/agent/spiral-review-bot.md`). If that
  limit fails, `/proc/self/environ` is readable and the review is
  posted publicly.
- *Fix:* never post `review/cross-vendor` from the bot on non-maintainer
  PRs (labels stay advisory). Run the model without the key in its
  environment (a local proxy, or a scoped short-lived key). Scan the
  comment for secret patterns before posting.

**D2. The windowed shell loads web content in the browser process (PR #108, #109).**
`crates/spiral-browser/src/window.rs` builds `Client::new(resolver)`
and `block_on(self.session.navigate(url))` for any typed URL, then
parses, lays out and paints in-process. `RendererHost`
(`renderer_host.rs`) is never used by the shell. Its own header says
untrusted content "never renders in the browser process", and ADR
0008 makes isolation the default. The first build that browses real
pages skips Pillar 2's isolation entirely.

**D3. The sandbox is not applied anywhere, and the macOS profile is a blocklist (PR #66, #99).**
- No production caller of `spawn_confined` exists outside
  `spiral-sandbox`. `RendererHost` spawns with a bare `Command`
  (recorded as a leftover in `renderer_host.rs:33-41`).
- Linux Landlock and seccomp are data only, and spawning fails closed
  (`confinement/linux.rs:8-21`). The reason given is that the lockfile
  was outside M2-13's `owns:`. See P5.
- macOS Seatbelt starts from `(allow default)` (`confinement/seatbelt.rs:91-130`).
  It allows reading all user files, all mach and IOKit services, and
  forking. That isn't a renderer sandbox in ADR 0008's sense. M3-08
  calls macOS Seatbelt "already real", which overstates it.

### Important

**D4. Agent trust is a constructor argument, not derived from the page (PR #72, #85).**
`McpBridge::call_tool_inner` passes `self.trust` on every call
(`mcp.rs`). Nothing in `spiral-agent` or `spiral-browser` turns the
current origin into an `OriginTrust`. A bridge built `Trusted` stays
trusted after navigating to an attacker's page: the indirect
prompt-injection case Pillar 1 exists for. The policy matrix
(`policy.rs`) is sound; its input is not computed.

**D5. The shell installs no `SecurityContext` (PR #60, #108).** HSTS,
mixed-content, CSP and Referrer shaping are opt-in on the client
and absent from the shell's client. This is tracked inside M3-07's
backlog paragraph, behind HTTP/2 and PSL as "headline gates".

**D6. The loopback MCP server has no client authentication (PR #88).**
Host and Origin allowlisting (`mcp.rs:960-980`) defeats DNS
rebinding, which is good. But any local process, including other
users on a shared machine, can open a session and run Allow-class
tools (reads, navigation). Add a per-launch bearer token.

**D7. Downloads: silent overwrite, `.` default, inverted confinement (PR #109).**
`downloads.rs::fetch_to` uses `rename(part, dest)` with no existence
check. The default folder is the process's working directory
(`window.rs`, `unwrap_or_else(|| PathBuf::from("."))`). A URL ending
in `/Cargo.toml` overwrites that file in the launch directory. User
downloads are egress-confined while the user's own navigation is
not, so Cmd+D on a page just loaded can be refused. Windows reserved
names (`CON`, `NUL`) aren't handled in `suggested_filename`.

**D8. Tiered CI gaps (PR #103).** Classifying from the base ref is
right. But a diff that only touches `ci.yml` sets `rust=false`, so
the required `check` job skips every cargo step and a CI change never
proves the steps it edits. `manifests` matches only the root
`Cargo.toml`, so changes to `crates/*/Cargo.toml` skip `cargo deny`
unless `Cargo.lock` also moves.

**D9. Vortex is still not in the pipeline.** `spiral-browser` has no
`spiral_vortex` reference. PR #110 (M3-03) adds timers, workers and
service-worker interception, and its own body says "page `<script>`
execution does not exist yet". This is the M2 exit criterion "JS-driven
pages render", still unmet.

### Minor

- The shell blocks the event loop on fetches and downloads (up to the
  10 s `REQUEST_TIMEOUT` per hop, chunk timeouts per chunk on
  downloads).
- IPC `MAX_FRAME_LEN` is 64 MiB (`spiral-ipc/src/lib.rs:37`). A
  compromised renderer can force large allocations per frame. The
  host doesn't check peer credentials on the Unix socket.
- `/recheck-intake` can be triggered by any commenter
  (`pr-intake-contributor.yml`). Harmless, but it gives anyone runs.
- 25 open CodeQL alerts, mostly `rust/cleartext-logging` in
  `#[cfg(test)]` code (`approval_context.rs`, `agent.rs`). They're
  untriaged, so a real alert would be lost among them.
- Front-door drift: `README.md:48` still says "no windowed shell" and
  "HTTP/1.1 today". `SECURITY.md:43` says agent grants are "in design,
  not shipped" while the MCP gate is merged. `audit-doc-drift.sh`
  doesn't check either.

## 3. Process findings

**P1. Nobody outside the loop owns the merge.** `ship.mjs` merges once
`review/cross-vendor=success`, CI is green and `status: done`.
`wave.sh` chains run → review → fix (max 2) → ship unattended. All 102
merges are by `foundryseven`. Branch protection requires 0 approving
reviews. `review/cross-vendor` is a commit status any holder of the
token can post. AGENTS.md says "the owner merges"; in practice the
tooling does, under the owner's identity.

**P2. Acceptance criteria are generic.** M3-03, M3-07 and M3-08 accept
lists are `cargo test -p …`, `cargo deny check`, `just check`. These
pass whether or not the task's stated exit is reached ("RendererHost
spawning confined renderers", "SecurityContext installed from the
browser navigate path"). `status: done` therefore means "compiles and
its own unit tests pass", not "the capability is reachable".

**P3. "Built" is counted as "done"; leftovers become prose.** Eight
code comments record unwired or leftover pieces (`linux.rs`,
`renderer_host.rs`, `spiral-context`, Vortex `event_loop`,
`spiral-network` lib.rs:1410…). Some get backlog tasks, folded into
paragraph-long omnibus tasks (M3-07 lists nine items). None blocks
the merge that created it.

**P4. Phase exit gates are advisory.** The PLAN.md M2 exit asks for
climbing WPT/Test262 trajectories, JS-driven pages rendering, and a
Speedometer baseline. At the M2 close-out: WPT flat at 43.2% since M1,
Test262 flat at 45.4% since M2-05, Speedometer NOT MEASURED, Vortex
not invoked. M3 started anyway, with no waiver recorded. The M3 exit
includes "sandboxed"; nothing schedules the work that makes that true
ahead of features.

**P5. The `owns:` rule pushes agents toward unsafe partial work.**
Touch-only-`owns:` is good for parallelism. But it excluded the
lockfile from M2-13, so the Linux sandbox shipped as data, and it
excluded `spiral-browser` from M2-11/M2-13, so wiring was deferred.
Agents pick "record a leftover" over "stop and ask", and the gates
reward that.

**P6. Review depth doesn't match risk.** Reviews run on Flash-tier
models with a two-fix cap. They catch local bugs inside the diff
well (every security task needed 2–4 rounds, which also shows how
dense the defects are). They don't ask system questions: is this
reachable from the binary, does the new path bypass an existing
boundary? The `spiral-review` skill has no such checklist item.

**P7. PR size and pace.** Median task PR 2,033 lines, with 24 PRs over
2,000 and the largest about 12,000 (M2-05). Contributor intake labels
outside PRs by size; internal PRs have no limit.

**P8. Spikes land in production crates.** The agent programme
(M2-18…M2-31) added about 34,000 lines, and `spiral-agent` is about
19,800 lines. That includes spikes with decided outcomes (Apple
Foundation Models voice, Bonsai 1-bit, approval fatigue) whose code
stays in the crate and in the orphan-export audit's surface. Workflow
bots added about 3,900 more lines. Meanwhile the engine's headline
gate (JS in the pipeline) is unmet.

## 4. Improvement plan

### 4.1 Stop the line (1–2 days, before any new feature task)

1. Park PR #110 (M3-03) as draft; don't merge features until 4.3's
   integration wave is done.
2. Review bot (D1): remove the status post on non-maintainer PRs; keep
   the key out of the model process; add a secret scan before posting.
3. Merge ownership (P1): `ship.mjs` requires an `owner:approved` label
   on the head (applied by the owner after reading the PR's summary
   and its reachability line, see 4.2.2). `wave.sh` stops at `OWNER`
   instead of `MERGED` for any PR touching trust-boundary paths
   (sandbox, ipc, network policy, agent gate, workflows).
4. CI tier (D8): `ci.yml` changes classify `rust=true`;
   `*/Cargo.toml` sets `manifests=true`. Add both cases to
   `ci-tier.sh --self-test`.
5. Downloads (D7): no-overwrite (`name (1).ext`), default to a
   per-profile downloads directory, never `.`.

### 4.2 Process changes (land as one `chore(workflow)` PR plus AGENTS.md edits)

1. **Behavioural acceptance.** Every task's `accept:` must name at
   least one task-specific test that drives the user-visible path
   (the binary, shell or MCP surface), not only crate unit tests.
   `audit-doc-drift.sh` fails a `todo` task whose accept list
   contains only generic commands (`cargo test -p`, `just check`,
   `cargo deny check`).
2. **Wired-or-not-done.** The PR template and task Result gain a
   required "Reachability" line: the call path from `main.rs` to the
   new capability, or "not reachable" plus the id of the task that
   wires it. `ship.mjs` blocks if the Result mentions a leftover or
   deviation without a `tasks/<id>` reference. Extend the
   orphan-exports audit with a `--reachable` report (symbols with no
   path from the `spiral-browser` binary) published each wave.
3. **Enforced phase gates.** Turn each PLAN.md exit criterion into a
   command or checklist row in a `gates/M<n>.md`. Tasks of phase N+1
   can't be claimed (doctor or `agent.mjs run` refuses) until gate N
   is green or a waiver ADR names which criteria are deferred and to
   which task. Record the M2 waiver now, honestly, or reopen M2.
4. **Integration sketch before code** for any task touching a pillar
   or trust boundary: a short section in the task file naming the
   binary-level call path, the boundary it crosses and the policy it
   must go through. The orchestrator checks it before dispatch.
5. **Risk-tiered review.** Flash-tier review stays the first pass.
   Trust-boundary paths also get a frontier-tier or owner review
   against a checklist added to `agents/skills/spiral-review`:
   reachable from the binary? bypasses isolation, `SecurityContext`,
   egress confinement or the trust matrix? new untrusted input? new
   secret in scope?
6. **PR size limit.** Internal task PRs target 800 counted lines (the
   intake counting rules) and must be split above 1,500. The
   orchestrator slices tasks into vertical increments that each end
   in a reachable behaviour.
7. **`owns:` deviations allowed for wiring.** `Cargo.lock` and the one
   dependency edge that wires a capability into its consumer are
   pre-approved deviations, recorded in the Result. "Stop and ask"
   replaces "record a leftover" when security behaviour would
   otherwise ship as data.
8. **Spikes off the main crates.** Spike code lives under `spikes/`
   (outside the workspace gate) or is removed after its ADR decision;
   only the decided outcome enters production crates.
9. **Hygiene.** Triage CodeQL alerts each wave (dismiss test-only ones
   with a reason). `audit-doc-drift.sh` checks the README "Not yet"
   line and SECURITY's "Not enforced yet" paragraph against STATE.

### 4.3 Revised plan and cadence

**Cadence.** Keep 2–3 tasks per wave with an owner checkpoint, but
alternate: a feature wave is always followed by an integration wave
that wires, hardens and measures what the feature wave built. No more
than one feature wave may open while an integration wave's tasks are
outstanding. Each checkpoint digest includes the reachability report,
the harness numbers, and open security leftovers.

**Next waves (proposed order):**

| Wave | Tasks | Exit (behavioural) |
|---|---|---|
| I-1 Stop the line | §4.1 items 2–5, §4.2 workflow PR | Bot can't post the required status on outside PRs; ship needs `owner:approved` |
| I-2 Isolation | **M3-19 shell through renderer** (new): renderer process fetches, parses, lays out and paints; shell receives tiles over IPC; in-process parse removed from `window.rs`. **M3-08** narrowed to macOS confined spawn plus a deny-default Seatbelt profile (measured), then Linux Landlock | Test: shell navigation to a non-trusted URL spawns a confined renderer; the browser process never parses network HTML; a write outside the profile root fails inside the renderer |
| I-3 Policy wiring | **M3-07a** (split out): `SecurityContext` on the shell navigate path. **M3-20 agent trust from origin** (new): per-call trust derived from the current and redirect-final origin. MCP bearer token | Test: HSTS upgrade and mixed-content refusal through the shell; navigate the agent to an untrusted origin, then a mutating tool → Deny |
| I-4 JS in the pipeline | **M3-09a** (split out): page `<script>` execution in the renderer, DOM bindings minimum | M2 exit criterion "JS-driven pages render" on a named fixture |
| I-5 Measurement | **M3-06** (move up): Speedometer baseline plus WPT layout/cascade harness | Numbers in STATE; trajectories tracked per wave |
| Then | M3-07 rest (HTTP/2, PSL), M3-03 workers (rebase #110), M3-10, M3-13, M3-12 GPU, M3-11 filter gate | Each with behavioural accept |
| Later | M3-04 media, M3-05 WebDriver BiDi | After the alpha corpus renders |

The M3 exit stays "a windowed alpha rendering a named corpus …
sandboxed". Waves I-2 and I-3 are what make "sandboxed" true, so they
come before more web-platform surface.
