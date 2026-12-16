# PLAN — Spiral Browser

Strategy only. Live status is `STATE.md`; work items are `tasks/`;
current reality is `docs/architecture.md`. Pre-consolidation strategy
docs are archived under `archive/2026-06-pre-consolidation/`.

## Ethos

Spiral is a principled, independent browser engine in safe Rust, built
because the web should not depend on three engines owned by three
companies. The brand promise is *smart and clever*: decisions are judged
by whether they are better than the incumbent answer, not merely
different from it.

Values, in order:

1. **Independent and principled.** Own the engine. Mature upstream
   projects (html5ever, Servo components, Taffy, Boa, V8) are used as
   test *oracles* — correctness references — never as runtime
   dependencies in shipped engine code.
2. **Private by default.** No telemetry, no phone-home, no browsing
   history leaked to safety services. Partitioned, ephemeral-by-default
   state where the platform allows it.
3. **Minimum memory and maximum speed.** Both axes, measured. Budgets
   become gates only when a harness exists to measure them (M1).
4. **Web-compliant and useful.** Standards-first, spec section cited in
   code. "Useful" is staged honestly: a measured parser, then a vertical
   slice, then a windowed browser. No date is promised for v1.

## The four bets (with December 2026 adjustments)

1. **Shared-everything contexts.** One renderer, N typed-isolated
   per-origin contexts sharing the Vortex heap, Gyre, parsers, and font
   system — memory savings without per-tab duplication. Adjustment:
   capability types are an internal API discipline, **not** a security
   boundary. Untrusted web content gets process isolation (the Ladybird
   alpha direction); shared-everything governs trusted/local rendering
   and engine internals. Spectre-class risk is accepted only inside
   that boundary.
2. **Vortex is bytecode-first, JIT-optional.** Tree-walker (today) →
   bytecode VM with inline caches → baseline JIT only if real-world
   profiling demands it. The bytecode format is designed JIT-friendly
   from the start so a future JIT is a compiler, not a rewrite.
3. **Filter is a parse-time policy engine.** Worst-offender ads, popups,
   and autoplay are removed between network and parser so the page the
   renderer sees never contained them. Default policy stays "worst
   offenders only", user-tunable, no third-party tracking.
4. **Persistent renderer / warm caches.** Checkpoint and mmap-restore of
   renderer state. **Deferred**: a research spike only, after the M1
   vertical slice works. No design-doc-only progress counts.

## Phases

- **M0 — Foundation (in flight).** Org move (done), self-hosted
  `spiral-macos` CI actually running, process consolidated to the Last
  Light task loop. Exit: green `check`/`deny` on `main`, on the runner.
- **M1 — Measurement + vertical slice.** WPT parser baseline, Test262
  smoke baseline, bench baselines; then one honest end-to-end path
  (fetch → filter → parse → style/layout → paint → PNG) exercised by
  the binary and a fixture test. Exit: numbers in `STATE.md`, slice
  renders real content.
- **M2 — Engine depth, ordered by measured failures.** Parser insertion
  modes and CSS features by WPT failure clusters; Vortex features and
  bytecode VM by Test262 failures; Gyre flex then grid; crate
  consolidation (`spiral-net` into `spiral-network`, retire the
  `spiral-css` shim, fold or freeze sub-200-line crates). Oracles
  (html5ever, V8) stay dev-only.
- **M3 — Windowed browser.** `winit` shell on macOS first, screenshot
  gate on `spiral-macos` (the Last Light GPU-job pattern), then other
  platforms. Real networking (redirects, cookies, cache) replaces the
  stub. Media stack (decoders exist; demux/EME later) only after the
  text web works.

## Measurement gates

No compliance or performance claim enters `STATE.md`, `README.md`, or an
ADR without a harness that produced it. Baselines land with the harness;
regressions block the task that caused them. Targets are set from
baselines, not invented in planning docs — the June 2026 documents
contained invented targets (memory budgets, WPT percentages) with no
harness capable of measuring them, and they are archived as a warning.

## Repository shape

Custom engines are the product: Fmt (parsers), Vortex (JS), Gyre
(layout), Filter (policy), Context (capabilities). Everything else is
plumbing and should stay boring and small. If a plumbing crate grows,
it must justify itself against the betrayal test: does this decision
make Spiral more Chromium-shaped, or more itself?
