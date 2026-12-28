---
id: M3-86
title: Profile the renderer on large real-world pages and fix the top hotspots
status: claimed
branch: task/M3-86
agent: opencode/openrouter/meta/muse-ember-1.1
depends_on:
  - M3-13
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - tests/large-page-profile/
  - docs/research/
  - tasks/M3-86-renderer-profiling-large-pages.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/large-page-profile/Cargo.toml"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-86 — Profile the renderer on large real-world pages

Found live 2026-12-26: loading the desktop Wikipedia
article for Akira (film) in the release shell never
presents a frame. The renderer fetched and parsed the
page and its subresources, then sat at 100% CPU for over
2½ minutes (2:38 CPU time observed) with no first frame;
the window's 30-second navigation wait fired long before.
Mobile Wikipedia timed out identically. The fixture corpus
and authored reftests are all small pages, so nothing in
the gate suite exercises this scale.

Prime suspects from the existing backlog, to confirm or
clear with measurement (not intuition):

- Per-element recursive `ResolvedStyle::resolve` walking
  the ancestor chain (O(N·depth) per query; the same
  recursion behind finding #183's non-blocker and the
  M3-52 Windows stack overflow). M3-78 already tickets
  iterative style resolution — if M3-78 lands first, this
  task profiles what remains; the two tasks share
  `spiral-gyre/` and must not run concurrently.
- Cascade selector matching over MediaWiki's large
  author sheets.
- Layout passes over a multi-thousand-node DOM, and
  harfrust shaping volume in paint preparation.

## Goal

1. Reproduce the slow load hermetically (snapshot corpus
   or loopback fixture at Wikipedia-article scale; no
   dependence on live wikipedia.org in the gate).
2. Profile it (sampling profiler or instrumented timings
   per phase: parse, style, layout, paint, raster) and
   publish `docs/research/2026-12-renderer-profile.md`
   with the method, per-phase numbers, and a ranked
   hotspot list. No performance claim without a number
   measured in this task (AGENTS.md §6).
3. Fix the top bounded hotspots inside `owns:` and record
   before/after timings for the same fixture. Anything
   larger becomes a follow-up task naming the hotspot.

## Reachability

Renderer load path: broker fetch → parse → style →
layout → paint → first frame. The profile artefact is
the deliverable a user/orchestrator reads to see the
path's cost split; `layout-wpt` staying green proves the
fixes did not change rendering outcomes.

## Result

_Not started._
