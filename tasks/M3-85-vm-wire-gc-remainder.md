---
id: M3-85
title: Bytecode VM remainder — wire-format templates, arena GC on the execution path
status: todo
branch:
agent:
depends_on:
  - M3-09
owns:
  - crates/spiral-vortex/
  - docs/research/
  - docs/decisions/
  - tasks/M3-85-vm-wire-gc-remainder.md
accept:
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M3-85 — Bytecode VM remainder

The two M2-06 engine deferrals carried in the M3-09 backlog
(the M3-09 Result records the split; both were deferred with
reasons in M2-06):

- **Wire-format encoding of function templates.** Compiled
  functions live as in-memory `CompiledFunction` templates
  attached at creation (`UserFunction.compiled`); there is no
  serialised form. Encode templates in the `SPBC` wire format
  (the bytecode module already owns section framing and the
  verifier) so compiled code can be persisted, checkpointed
  (the M2-17 checkpoint tier) and shipped between processes —
  with the verifier running on decode, never trusting bytes.
- **Arena GC on the execution path.** The tracing arena GC
  (`gc/` module) is not driven by the interpreter/VM:
  `MaterializedFrame` is the recorded seam where execution
  state becomes GC-visible, and the M2-06 reason for deferral
  stands in that task's Result. Wire allocation accounting
  and collection into the execution path (safe points at
  materialisation), keeping the shared-object semantics the
  interpreter relies on; measure with the M2-17 harness
  conventions before claiming any pause/budget number.

## Reachability

Both items are inside Vortex execution (renderer page
scripts via M3-24). The wire format's consumer is the
checkpoint/persistence path; until it lands, templates stay
in memory and this task says so.

## Result

_Not started._
