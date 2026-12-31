---
id: M4-47
title: JavaScript Intl, Temporal and ES2026 built-ins
status: todo
branch:
agent:
depends_on:
  - M3-80
  - M3-81
  - M3-82
  - M3-83
owns:
  - crates/spiral-vortex/
  - tests/test262-smoke/
  - docs/research/
  - tasks/M4-47-js-intl-temporal-es2026.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-vortex intl_"
  - "cargo test -p spiral-vortex temporal_"
  - "cargo run --release --manifest-path tests/test262-smoke/Cargo.toml"
  - "just check"
---

# M4-47 — JavaScript Intl, Temporal and ES2026 built-ins

## Goal

1. `Intl` foundation via ICU4X/vetted crates with locale negotiation: `NumberFormat`, `DateTimeFormat`, `Collator`, `PluralRules`, `RelativeTimeFormat`, `ListFormat`, `Segmenter`, `DisplayNames`/`Locale` (including Baseline 2026 `Intl.Locale` info) and canonical locale/extension handling.
2. Temporal API (ES2026): Instant/ZonedDateTime/PlainDate/PlainTime/PlainDateTime/Duration/Calendar/TimeZone with timezone database source and deterministic rules; interoperability with `Date` and `Intl.DateTimeFormat`.
3. ES2025/2026 built-ins: Iterator helpers, Set methods, `Promise.try`, `RegExp.escape`, `Float16Array`, typed-array base64/hex, `Map.getOrInsert`, `Math.sumPrecise`, `Array.fromAsync`, `Error.isError`, explicit resource management (`using`/`await using`), import attributes/JSON modules; note stage 4 items landing in 2027 as tracked follow-ups.
4. Add targeted Test262 cases/baseline coverage for each area and keep the expanded baseline regression-gated; no feature claimed without passing tests.

## Reachability

Renderer page script → Vortex built-ins/parser/interpreter/VM → DOM/page output; Intl/Temporal data from vetted crates in the engine process, no network. Prove with Vortex tests and Test262 harness.

## Result

_Not started._
