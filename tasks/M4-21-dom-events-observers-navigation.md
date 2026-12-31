---
id: M4-21
title: DOM events, observers, animation frames and Navigation API
status: todo
branch:
agent:
depends_on:
  - M3-71
  - M3-91
  - M3-54
owns:
  - crates/spiral-vortex/
  - crates/spiral-dom/
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/page_web_apis.rs
  - tasks/M4-21-dom-events-observers-navigation.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-vortex events"
  - "cargo test -p spiral-browser --test page_web_apis"
  - "just check"
---

# M4-21 — DOM events, observers, animation frames and Navigation API

## Goal

1. Complete DOM event dispatch: capture/target/bubble phases, `stopPropagation`/`stopImmediatePropagation`/`preventDefault`, passive listeners, `once`/`capture`, listener ordering/removal, `composedPath()` through shadow trees, and pointer/mouse/keyboard/wheel/touch/focus/blur/composition events with correct coordinates/buttons/modifiers.
2. Observers and frame callbacks: `MutationObserver` (childList/attributes/characterData/subtree), `ResizeObserver` (content-box/border-box), `IntersectionObserver` (root/rootMargin/threshold), `requestAnimationFrame`/`cancelAnimationFrame`, `requestIdleCallback`/`cancelIdleCallback`, and `queueMicrotask` ordering alongside M3-71's retained loop.
3. History and Navigation APIs: `history.pushState`/`replaceState`/`back`/`forward`/`go`, `popstate`/`hashchange`, `history.state` and scroll restoration; `navigation.navigate`/`intercept` with `precommitHandler` (Interop 2026), `NavigateEvent` abort handling and same-document URL updates through the browser's navigation policy.
4. Tests cover observer delivery order, event propagation/inert/top-layer interactions, rAF timing, and history/navigation round-trips without breaking M3-54's initiator/history invariants.

## Reachability

Renderer event-loop pump (M3-71/M3-91) → Vortex DOM bindings → observers/rAF callbacks → renderer/browser navigation IPC. Browser remains the authority for URL history and policy checks. Prove with `page_web_apis.rs` loopback pages and Vortex `events` tests.

## Result

_Not started._
