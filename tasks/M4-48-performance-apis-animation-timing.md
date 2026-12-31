---
id: M4-48
title: Performance APIs and animation timing
status: todo
branch:
agent:
depends_on:
  - M4-21
owns:
  - crates/spiral-vortex/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_web_apis.rs
  - tasks/M4-48-performance-apis-animation-timing.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-vortex performance"
  - "cargo test -p spiral-browser --test page_web_apis performance"
  - "just check"
---

# M4-48 — Performance APIs and animation timing

## Goal

1. `performance.now()` monotonic high-resolution clock, `performance.timeOrigin`, `performance.mark()`, `measure()`, `getEntries`/`getEntriesByName`/`getEntriesByType`, `clearMarks`/`clearMeasures` and `PerformanceEntry` types; `performance.toJSON()`/timing basics.
2. `PerformanceObserver` with buffered/subscribed entry types and `takeRecords`, plus Navigation/Resource/FCP timing entry emission from renderer/browser observations where available (M4-21's rAF/observers share the retained loop clock; no fake timings).
3. `requestAnimationFrame`/`cancelAnimationFrame` timing surfaces (owned by M4-21) use the same monotonic clock so Speedometer probe surfaces `requestAnimationFrame`, `raf-callback`, `performance`, `performance-mark-startTime` report ok; monotonic clock is not affected by wall-clock changes.
4. Prove mark/measure arithmetic, observer delivery, monotonically increasing timestamps and rAF ordering via Vortex `performance` tests and `page_web_apis` performance cases.

## Reachability

Renderer Vortex `performance`/`PerformanceObserver` built-ins over the retained-loop clock → page script; navigation/resource entries supplied by browser/renderer timing records. Prove with tests.

## Result

_Not started._
