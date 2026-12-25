---
id: M3-82
title: JS engine depth 3c — execution semantics (TDZ, async granularity, eval/Date)
status: todo
branch:
agent:
depends_on:
  - M3-09
owns:
  - crates/spiral-vortex/
  - docs/research/
  - docs/decisions/
  - tasks/M3-82-js-execution-semantics.md
accept:
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M3-82 — JS engine depth 3c — execution semantics

Remainder of the M3-09/M2-05/M2-06 backlog not covered by
M3-80/M3-81 (the M3-09 Result records the split):

- **Derived-`this` TDZ.** Accessing `this` before `super()`
  in a derived constructor must throw `ReferenceError`; the
  frame tracks `super_called` for field initialisation but
  plain `this` reads/writes pre-super are not guarded.
- **Statement-granular async suspension.** The async driver
  restarts at statement granularity, so side effects inside
  the suspending statement can repeat on resume (recorded
  since M2-05). Expression-granular suspension (or proof the
  statement form is unobservable for the supported grammar)
  closes it.
- **Per-statement microtask draining.** Microtasks drain once
  per script/run today, not between statements or timer
  callbacks the way the event loop requires (M3-71 owns the
  retained loop; this task owns the Vortex-side drain points
  so script-observable ordering matches).
- **`Function.prototype.toString` source.** Returns a
  synthetic `function name() { [native code] }` for every
  function. User functions need their source text (span-based
  slice of the original source, spec-normalised), natives keep
  the `[native code]` form.
- **`Reflect.construct` `newTarget` threading.** The current
  implementation constructs with the target and then swaps
  the prototype; spec threads `newTarget` through
  construction (instance-prototype source, bound-function and
  Proxy `construct` trap arguments, class `this` allocation).
- **Unbounded array-like length loops.** `array_len` and
  friends convert `length` to `usize` without the spec's
  ToLength cap behaviour being observable-safe: a hostile
  `{length: 2**53}` can spin element loops. Cap iteration
  work the way the length-validation rules require.
- **`eval` and `Date` globals.** Both are absent
  (`ReferenceError: eval/Date is not defined` across the
  smoke set). Direct/indirect eval goes through the existing
  CSP `eval_allowed` gate (M3-24); `Date` needs a
  constructor + prototype surface over `std::time` with the
  spec's parsing subset stated honestly.

## Reachability

Execution semantics reach pages through M3-24 (renderer →
Vortex). Microtask/timer ordering is observable from page
scripts and from the M3-45 timer pumps.

## Result

_Not started._
