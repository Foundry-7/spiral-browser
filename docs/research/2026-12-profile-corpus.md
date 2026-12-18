# Profile corpus — M2-06 artefact for the M2-15 JIT gate

Profiling input recorded by the M2-06 bytecode-VM foundation
task. The M2-15 spike (Cranelift baseline JIT) gates on this
data: its pre-registered metric is p95 long-task improvement
with zero differential mismatches. This document records the
corpus, the method, and the measured shape so the gate
decision uses numbers, not hopes.

## Corpus

Four small deterministic scripts, chosen to span the shapes
the tree-walker and the VM both execute:

| Label | Script | Shape |
|---|---|---|
| `fib(18)` | `function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); } fib(18)` | recursion + calls |
| `loop-sum-200k` | `var s = 0; for (var i = 0; i < 200000; i++) { s += i; } s` | tight loop, name loads/stores |
| `string-build-20k` | `var s = ''; for (var i = 0; i < 20000; i++) { s += 'x'; } s.length` | string concatenation churn |
| `object-churn-20k` | `var o = {a: 1, b: 2}; var s = 0; for (var i = 0; i < 20000; i++) { s += o.a + o.b; } s` | property loads in a loop |

Reproduce with the ignored profile test (prints p50/p95 per
engine):

```sh
cargo test -p spiral-vortex profile_corpus -- --ignored --nocapture
```

Method: 15 runs per script per engine, fresh `Interpreter`
per run (globals installation included in both), median
(p50) and p95 wall time, debug test profile (`cargo test`
default). Machine: Apple M5, 16 GiB unified memory,
Darwin 27.0.0, 2026-12-18.

## Results (debug build, wall time)

| Script | Tree-walker p50 | Tree-walker p95 | Bytecode VM p50 | Bytecode VM p95 |
|---|---|---|---|---|
| fib(18) | 46.7 ms | 47.4 ms | 49.4 ms | 49.9 ms |
| loop-sum-200k | 406.5 ms | 410.6 ms | 496.3 ms | 514.2 ms |
| string-build-20k | 76.0 ms | 76.7 ms | 76.7 ms | 80.0 ms |
| object-churn-20k | 52.9 ms | 53.0 ms | 62.9 ms | 64.6 ms |

## Interpretation

The M2-06 VM is a correctness-first foundation, and the
profile says so plainly:

- **Call-shaped work is at parity** (fib recursion within
  ~6%, string building within ~1–4%). Dispatch overhead per
  call is comparable once functions are compiled once at
  creation instead of per call.
- **Name-heavy loops regress ~19–22%.** The bottleneck is
  name-based environment access: every `LoadName`/
  `StoreName` is a `HashMap<String>` lookup (plus scope-chain
  walks and the `globalThis` mirror on stores), and the VM
  pays it per instruction on top of its own dispatch.
  Tree-walking pays analogous costs inside expression
  evaluation but with less per-node overhead to amortise.
- **Object property loads regress ~19%.** The `GetProp`
  inline cache validates against the holder's current own
  descriptor each hit, which is a hash lookup of similar
  cost to the walk it saves for own-data properties; the
  win case is inherited/method loads and future shape
  caching, not measured here.

Recorded next optimisation (post-M2-06, pre-M2-15):
**local slots** — compile function locals to slots in a
frame array (names resolved at compile time, environment
materialised only at calls/closures/deopt points), and
intern name strings to `u32` ids for the remaining named
loads. That attacks the measured bottleneck directly;
compiling today's name-based ops to machine code would
mostly JIT the hashmap.

## JIT gate input (for M2-15)

- Longest task in the corpus: loop-sum-200k (p95 ≈ 411 ms
  tree / 514 ms VM, debug). Even allowing for release-build
  speedups, the shape is loop-dominated.
- A baseline JIT that accelerates the current instruction
  mix without local slots is expected to reproduce most of
  the interpreter's name-resolution cost in machine code.
  The gate recommendation recorded here: land local slots
  first (own task), re-measure this corpus, then let the
  M2-15 spike gate on the updated p95 numbers.
- Per-op execution counts and inline-cache hit/miss ratios
  are available from `CompiledFunction` feedback (the
  ignored profile test exercises the corpus; feedback is
  exercised by the `stack_vm` unit tests).
