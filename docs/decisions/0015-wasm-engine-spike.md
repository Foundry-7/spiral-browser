# ADR 0015 — Wasm engine: wasmi interim behind a Spiral trait

## Context

WebAssembly content needs an embedding decision before any JS-facing
`WebAssembly` surface can exist. The launch requirements are narrow:

- MVP + SIMD modules (numeric kernels) — no Wasm GC and no
  exception-handling proposal consumers exist or are planned at
  launch.
- `externref` round-tripping of host (JS) objects through guest
  code back to host imports is required from day one.
- Execution of untrusted guest code must be bounded (fuel,
  memory/instance limits) and must not gain ambient host authority.
- The engine must sit behind a Spiral-owned trait so the backend
  can be swapped without touching callers. Writing an own Wasm
  engine is out of scope until a shared bytecode DSL exists
  (task text).

Candidates evaluated (December 2026 pins):

- **wasmi 2.0.6** — interpreter. MSRV 1.86. Default features:
  `stable`, `std`, `wat`, `validate`, `memory64`, `auto-dispatch`;
  `simd` enabled by this embedding. MIT/Apache-2.0. `externref` is
  a plain opaque handle (`ExternRef::new(store, value)` /
  `data()`), no GC-rooted API.
- **Wasmtime 51.0.2** — JIT (Cranelift) with GC, component model,
  pooling allocator, coredump and profiling in its default feature
  set. MSRV 1.97 (satisfied by the pinned 1.100 toolchain — not a
  blocker). Its `externref` surface is GC-rooted
  (`Rooted<ExternRef>`, root scopes, GC-heap OOM handling) even
  when no Wasm GC types are used, and the default feature surface
  is very large (trimmable, but a real audit/configuration burden
  to carry today for capabilities nothing consumes).

## Decision

**Embed wasmi 2.0.x interim behind the Spiral-owned trait**
`spiral_vortex::wasm::WasmEngine` (this spike, M2-16), and defer
Wasmtime until a re-gate condition below fires.

The shipped backend (`WasmiEngine`) proves, with tests:

- Numeric-kernel interop in both directions: host calls guest
  exports (`add`, iterative `fib`) through the trait, and JS
  numbers round-trip through a native `wasm_add` in Vortex tests.
- `externref` interop: a JS object's label is registered as a
  host payload, wrapped in an `externref`, passed through guest
  code to the sole host import (`spiral.echo_ref`, identity), and
  recovered host-side — including cross-engine handle rejection.
- Bounds: per-call fuel (`FuelExhausted` is a typed error, never
  a hang), store limits on memory bytes / table elements /
  instances with trap-on-grow-failure, and a module-size
  pre-check before parsing.

### Spectre and isolation posture

wasmi executes guest code in an interpreter: no guest native code
is ever generated, so there is no JIT speculation surface for a
Spectre-class attack to train or mistrain, and no
speculation-barrier configuration burden. Residual risks are the
honest ones for any embedder: interpreter timing behaviour is
data-dependent (co-residency isolation is the per-site process
boundary from M2-13, not the engine's job), and host imports are
authority — hence exactly one allowlisted import (identity on
`externref`), validation left on, a single-threaded single store,
and no shared memories exposed by this embedding. A future
Wasmtime/JIT backend re-opens the Spectre question explicitly:
JIT mitigations (speculation barriers and related Cranelift
settings) would need their own evaluation and measurement before
any JIT backend ships, per ADR 0014's precedent for the JS JIT.

### Re-gate conditions for Wasmtime

Revisit this decision when any of these fires:

- Target content actually uses Wasm GC or the exception-handling
  proposal (wasmi's interim surface cannot run them).
- A measured kernel profile shows the interpreter (not the host
  boundary) as the bottleneck on realistic workloads.
- Component-model embedding is required.
- wasmi maintenance/feature gaps block a needed proposal.

## Consequences

- `spiral-vortex` gains one dependency (`wasmi`, MIT/Apache-2.0;
  `cargo deny check` green) and a `wasm` module; the JS-facing
  `WebAssembly` global is *not* registered by this spike — tests
  prove interop through natives registered in-test, and the
  global registration belongs to the task that wires the
  `WebAssembly` object (recorded in the M2-16 Result).
- Unmodelled today (typed errors, never silent truncation):
  `v128` values, `funcref` values, and null `externref`s.
- Engine sessions are single-store: instances share one store.
  Memory/table caps are per-memory/per-table (wasmi
  `StoreLimits` semantics) with instance counts cumulative
  across the store, while fuel is granted fresh per call.
  Handles carry process-unique ids and are rejected by any
  engine that did not mint them.
- Measurement (release, this Mac, ignored `wasm_kernel_timing`
  test; first cold run discarded): iterative `fib(30)` steady
  state wasmi 28.1–31.3µs vs Vortex JS 42.3–57.2µs over three
  runs — the interim interpreter is not the bottleneck for
  launch-shaped kernels, which is consistent with deferring the
  JIT decision. Single-shape microbenchmark; not a gate.

## Wiring

Implemented by M2-16 (`crates/spiral-vortex/src/wasm/`). The
`WebAssembly` JS global and any Wasmtime backend are future tasks
gated on the re-gate conditions above.
