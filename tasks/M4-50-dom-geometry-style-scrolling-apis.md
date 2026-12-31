---
id: M4-50
title: DOM geometry, style and scrolling APIs
status: todo
branch:
agent:
depends_on:
  - M4-21
  - M3-53
owns:
  - crates/spiral-dom/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-vortex/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_web_apis.rs
  - tasks/M4-50-dom-geometry-style-scrolling-apis.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-vortex geometry"
  - "cargo test -p spiral-browser --test page_web_apis geometry"
  - "just check"
---

# M4-50 — DOM geometry, style and scrolling APIs

## Goal

1. Document/node properties needed by real pages and Speedometer: `ownerDocument`, `defaultView`, `document.baseURI`/`documentURI`/`URL`, `firstChild`/`lastChild`/`previousSibling`/`nextSibling`/`children` basics, `window.innerWidth`/`innerHeight`/`outerWidth`/`outerHeight`/`devicePixelRatio`.
2. Geometry APIs backed by real layout: `getBoundingClientRect()`, `getClientRects()` (per line fragment using M3-111 where available), `clientWidth/Height/Top/Left`, `offsetWidth/Height/Top/Left/Parent`, `document.elementFromPoint`/`elementsFromPoint` hit-testing (honours top layer/stacking/overflow clips), `scrollWidth/Height`, `scrollTop/scrollLeft` get/set, `scrollIntoView()` and `window.scrollTo`/`scrollBy` hooks into M3-53's clamped scroll.
3. Programmatic interaction: `focus()`/`blur()` with focus events, `click()` synthesised activation, `Element.style` `CSSStyleDeclaration` get/set/property enumeration/inline style mutation and `getComputedStyle()` read path; geometry invalidates on layout/resize/scroll and never returns stale rectangles.
4. Prove rects/clients/offsets, scroll mutation, hit-testing, focus/click and style get/set via Vortex `geometry` tests and `page_web_apis` geometry cases.

## Reachability

Renderer DOM ↔ Gyre layout/scroll/hit-testing ↔ Vortex bindings; `window` viewport data from renderer geometry. Prove with tests.

## Result

_Not started._
