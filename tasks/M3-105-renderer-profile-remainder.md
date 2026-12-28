---
id: M3-105
title: Renderer profile remainder — style clone churn, selector re-parsing, rule indexing
status: todo
branch:
agent:
depends_on:
  - M3-86
owns:
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-render/
  - tests/large-page-profile/
  - docs/research/
  - tasks/M3-105-renderer-profile-remainder.md
  - CHANGELOG.md
accept:
  - "cargo run --release --manifest-path tests/large-page-profile/Cargo.toml"
  - "cargo run --release --manifest-path tests/layout-wpt/Cargo.toml"
  - "just check"
---

# M3-105 — Renderer profile remainder (from M3-86)

M3-86 profiled the renderer at Wikipedia-article scale
(`tests/large-page-profile/`, numbers in
`docs/research/2026-12-renderer-profile.md`): layout was
18.1 s of a 19.0 s pipeline because every style query
recomputed the whole ancestor chain against every rule.
M3-86 fixed that with a per-pass `StyleCache` (layout
13.1 s → 0.13 s at `--reps 1` on the development machine).
This task owns what the follow-up sample (`sample(1)`,
5,578 worker samples over the fixed build) still ranks
next, in order:

1. **Clone churn on cache hits.** `String` clone and
   `ComputedStyle` clone dominate the post-fix sample
   (in-stack counts 416 + 144 and ~180 respectively,
   alongside malloc/free). Every cache hit clones the
   whole `ResolvedStyle`; `text_metrics_for_with_cache`
   clones it again per ancestor per text node. Options
   to measure first: field-slice accessors on the cache
   (font metrics without the full clone), or returning
   compact borrowed views where the borrow cannot span
   a recursive resolve.
2. **Functional pseudo-class re-parsing.**
   `:not()`/`:is()`/`:where()` arguments are re-parsed
   from their string form on every match attempt
   (`parse_selector_list_str`, ~51 in-stack samples).
   Memoise parsed selector lists per pass (keyed by the
   argument string) or keep the parsed form from
   `spiral-fmt` if its representation grows one.
3. **Linear rule scan per element.** Collecting an
   element's declarations still walks every rule in
   every sheet once per element (`collect_rules` is
   small in the post-fix sample at this fixture's
   1,718 rules, but a live MediaWiki sheet is larger).
   Index qualified rules by a necessary condition of
   their rightmost compound (id, then class, then tag,
   else universal) inside the cache, preserving layer
   registration order and declaration sequencing
   exactly. Take this only if a re-profile at larger
   rule counts ranks it first.

Re-profile on the live-fetched corpus variant when it
lands (M3-99): the M3-86 fixture is synthetic at article
scale, and selector/rule shapes on a real Wikipedia
snapshot may reorder this list. Iterative (non-recursive)
layout itself stays with M3-78's backlog item; this task
must not run concurrently with M3-78 on `spiral-gyre/`.

## Reachability

Renderer load path: broker fetch → parse → style →
layout → paint → first frame. Any win here shows up as
layout/paint time in `tests/large-page-profile/` on the
same fixture, with `layout-wpt` proving rendering outcomes
unchanged.

## Result

_Not started._
