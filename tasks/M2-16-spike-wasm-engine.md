---
id: M2-16
title: "SPIKE: Wasm engine decision — embed behind a trait"
status: done
branch: task/M2-16
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M1-02
owns:
  - crates/spiral-vortex/
  - Cargo.toml
  - Cargo.lock
  - deny.toml
  - docs/decisions/
accept:
  - "cargo test -p spiral-vortex"
  - "cargo deny check"
  - "just check"
---

# M2-16 — SPIKE: Wasm engine decision — embed behind a trait

Decision spike producing an ADR plus a working embed: if Wasm GC/exceptions are required at launch, embed Wasmtime (current 51 train) behind a Spiral-owned trait and prove JS-to-Wasm interop for numeric kernels and externref values; if MVP+SIMD suffices, wasmi interim with the same trait. Spectre mitigations and instantiation limits are part of the report. Writing an own Wasm engine is out of scope until a shared bytecode DSL exists.

## Result

**Outcome: wasmi interim ships behind the Spiral trait; Wasmtime
deferred.** Decision recorded in
`docs/decisions/0015-wasm-engine-spike.md` (index updated).
The dispatched Ember run died during API research (an
external-directory permission rejection while reading the
wasmtime sources) before writing code; the orchestrator
completed the spike manually in the same worktree on the
dispatched run's own evidence base (wasmi 2.0.6 / Wasmtime
51.0.2 APIs verified against the pinned sources).

What changed (all inside `owns:`):

- **`crates/spiral-vortex/src/wasm/mod.rs`** (new): the
  Spiral-owned `WasmEngine` trait (`instantiate`, `call`,
  `externref_new`, `externref_payload`), `WasmLimits` (fuel
  per call, memory/table/instance caps, module-size cap),
  `WasmValue` (i32/i64/f32/f64/externref), typed `WasmError`s,
  and the wasmi backend (`WasmiEngine`): one store per engine
  with `StoreLimits` (trap-on-grow-failure), fuel granted per
  call, the single allowlisted host import `spiral.echo_ref`,
  and an engine-side externref payload table (handles are
  engine-scoped; foreign handles are rejected, never confused).
- **Interop proofs (tests):** numeric kernels host→guest
  (`add`, iterative `fib`); `externref` round-trip through
  guest code and the host echo import recovering the exact
  payload; JS→Wasm through Vortex natives (`wasm_add(20, 22)`
  === 42; `wasm_echo_label({label})` round-trips a JS object's
  label through an externref); typed errors for fuel
  exhaustion (no hang), memory-growth refusal, oversized
  modules, unknown instances/functions, and arity mismatch.
  An ignored timing probe (`wasm_kernel_timing`) records
  steady-state release numbers for ADR 0015.
- **Manifests:** workspace `wasmi = { version = "2.0",
  features = ["simd"] }`, wired into `spiral-vortex`;
  `Cargo.lock` refreshed. No other dependency changes.

Decisions (detail in ADR 0015):

- MVP+SIMD suffices at launch — no Wasm GC/exception consumers
  exist — so the task's wasmi-interim branch applies. Wasmtime
  51's MSRV (1.97) is satisfied by the pinned toolchain; the
  deferral reasons are its GC-rooted externref API surface
  even when GC types are unused and its large default feature
  set, against measured wasmi parity on launch kernels.
- Spectre posture: interpreter backend generates no guest
  native code (no JIT speculation surface); residual timing
  isolation is the per-site process boundary (M2-13). Any
  future JIT backend re-opens the question explicitly.
- Unmodelled values (`v128`, `funcref`, null `externref`) are
  typed errors, never silent truncation.

Commands run (orchestrator completion, exact):

- `bash scripts/doctor.sh` — healthy.
- `cargo test -p spiral-vortex wasm::` — 6 passed, 1 ignored
  (timing probe), after fixing compile-time API mismatches
  (Engine::new infallible in wasmi 2.0, `Nullable<ExternRef>`
  host-fn params, `F32::from_float`/`to_float`, data-downcast
  externref reverse lookup) and a test-helper name shadow.
- `cargo test --release -p spiral-vortex wasm_kernel_timing
  -- --ignored --nocapture` — steady state (first cold run
  discarded): wasmi fib(30) 28.1–31.3µs vs Vortex JS
  42.3–57.2µs over three runs.
- `cargo deny check` — advisories/bans/licenses/sources ok.
- `just check` — first failures fixed in place (fmt;
  clippy `wrong_self_convention` on `from_val`, renamed).
  Re-run: **ALL GREEN** (orphan audit: `spiral-vortex` 188
  symbols wired; doc-drift 0 findings).

Left open (recorded, not claimed):

- The JS-facing `WebAssembly` global (registration belongs to
  the task wiring builtins into `install_globals`); this spike
  proves interop through in-test natives over the trait.
- Wasm GC / exception-handling / component-model support
  (Wasmtime re-gate conditions in ADR 0015).
- `v128`/`funcref`/null-`externref` value modelling in the
  trait, and multi-store/session engine topologies.

### Review fix round (cross-vendor subagent review, REQUEST CHANGES)

- **Blocker fixed — cross-engine handle collision:**
  handle ids were per-engine counters, so a foreign handle
  with a colliding id silently resolved to a local payload
  (reproduced by the reviewer: `b.externref_payload(a_handle)`
  returned B's payload). Ids are now process-global
  (`AtomicUsize`), payloads live in an id-keyed side table,
  and the regression test covers both engines' first handles
  in both directions (payload lookup and call rejection).
- **Should-fix — limit semantics:** `WasmLimits` memory/table
  caps are per-memory/per-table (wasmi `StoreLimits`
  semantics), not store totals; field docs, the backend doc,
  and ADR 0015 reworded accordingly (instance counts remain
  cumulative across the shared store).

Commands run (fix round): `cargo test -p spiral-vortex
wasm::` — 6 passed / 1 ignored; `just check` — ALL GREEN
(fmt, clippy, workspace tests, audits).
