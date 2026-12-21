# ADR 0033 — Integration-first process, enforced phase gates, and the M2 exit waiver

- **Date:** 2026-12-21
- **Status:** Accepted (owner agreed the audit proposal, 2026-12-21)
- **Source:** `docs/audits/2026-12-21-design-and-process-audit.md`

## Context

The 2026-12-21 design and process audit found that the components
are mostly sound but the user-facing paths built since M3-01 bypass
them: the shell renders in the browser process instead of through
`RendererHost`, no OS sandbox is applied anywhere, the shell has no
`SecurityContext`, and the agent bridge's trust level is fixed
rather than derived from the page. It traced this to process:
generic `accept:` lists that pass whether or not a task's exit is
reached; leftovers recorded as prose instead of blocking work;
phase exits that were advisory (M3 started with the M2 exit unmet);
PRs (median 2,033 lines) merged faster than review can judge
system-level effects; and a merge gate that the agent tooling
satisfied by itself.

The PLAN.md M2 exit asks for: WPT/Test262 trajectories climbing from
baseline with no regressions; JS-driven pages rendering; and a
Speedometer baseline. At the M2 close-out (STATE.md, 2026-12-20) WPT
parser was flat at 654/1513 since M1, Test262 smoke flat at 148/326
since M2-05, Speedometer NOT MEASURED, and Vortex not invoked by the
binary. No regression was recorded, so the "no regressions" half
passed; the rest did not.

## Decision

1. **The M2 exit is waived, not passed, and the waiver names where
   each unmet criterion went.** `gates/M2.md` records `status:
   waived` with this ADR as its waiver:
   - *JS-driven pages render* → M3-24 (page script execution in the
     renderer), scheduled in integration wave I-4.
   - *Speedometer baseline* → M3-06, moved up to wave I-5.
   - *Trajectories climbing* → not claimed. M3-06 adds the layout,
     cascade, URL and security harnesses; the M3 gate tracks the
     numbers per wave.
   Work already merged under M3 (M3-01, M3-02, M3-14…M3-18) stands;
   PR #110 (M3-03) is parked as draft until its prerequisites land.

2. **Phase gates are enforced by the audit.** `gates/M<n>.md` holds
   each PLAN.md exit criterion as a checklist row with the command
   or evidence that proves it. `scripts/audit-doc-drift.sh` (check
   `gates`) fails when a task of phase M<n> (n ≥ 3) is claimed,
   blocked or done while `gates/M<n-1>.md` is neither `passed` nor
   `waived` with an existing waiver ADR. A waiver always names the
   task that inherits each unmet criterion.

3. **Behavioural acceptance and reachability.** Every `todo` or
   `claimed` task's `accept:` includes at least one task-specific
   check (a named test or command that proves the stated exit), not
   only generic gates; and the task file carries a `## Reachability`
   section naming the call path from the `spiral-browser` binary to
   the new capability, or "not reachable" plus the task that wires
   it. The `accept` check of the doc-drift audit enforces both.

4. **Leftovers are tasks.** A Result that records a leftover,
   deviation or unwired piece links a `tasks/<id>` file that owns
   it. A security behaviour is never shipped as data to stay inside
   `owns:`: `Cargo.lock` and the one dependency edge that wires a
   capability into its consumer are pre-approved deviations; beyond
   that, stop and ask.

5. **Integration sketch first** for tasks that touch a pillar or a
   trust boundary (sandbox, IPC, network policy, agent gate, MCP,
   workflows): the task file names the binary-level call path, the
   boundary crossed and the policy the path goes through, and the
   orchestrator checks it before dispatch.

6. **Cadence.** Waves stay at 2–3 tasks with an owner checkpoint,
   and alternate: a feature wave is followed by an integration wave
   that wires, hardens and measures what it built. Task PRs target
   800 counted lines (contributor-intake counting rules) and are
   split above 1,500. Each checkpoint digest includes the harness
   numbers and the open security leftovers.

7. **Owner-gated merge.** `ship` requires the owner-only
   `owner:approved` label, removed on every push (PR #112). Agents
   never apply it.

8. **Spikes stay out of production crates.** Spike code lives under
   `spikes/` (outside the workspace gate) or is removed once its ADR
   decides; only the decided outcome lands in a production crate.
   M3-26 moves the decided M2 advisory spikes out of `spiral-agent`.

## Consequences

- The next waves are integration waves I-1…I-5 (STATE.md → Next):
  isolation (M3-19, M3-25), policy wiring (M3-22, M3-20), page
  JavaScript (M3-24), measurement (M3-06). Feature tasks (M3-03,
  M3-04, M3-05, M3-10, M3-12) wait behind them via `depends_on`.
- Throughput drops by design: smaller PRs, an owner merge step, and
  integration waves between feature waves.
- `gates/M3.md` stays `pending` until its criteria hold; no M4 task
  may be claimed before then.
