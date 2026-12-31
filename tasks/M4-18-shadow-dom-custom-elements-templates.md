---
id: M4-18
title: Shadow DOM, custom elements and templates
status: todo
branch:
agent:
depends_on:
  - M3-24
  - M3-45
owns:
  - crates/spiral-dom/
  - crates/spiral-gyre/
  - crates/spiral-paint/
  - crates/spiral-vortex/
  - crates/spiral-browser/tests/page_components.rs
  - tasks/M4-18-shadow-dom-custom-elements-templates.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-vortex component"
  - "cargo test -p spiral-browser --test page_components"
  - "just check"
---

# M4-18 — Shadow DOM, custom elements and templates

## Goal

1. `<template>` content fragments with inert parsing/cloning, `<slot>` assignment (named/default slots, fallback content) and declarative shadow DOM (`<template shadowrootmode>`).
2. `Element.attachShadow()`/`ShadowRoot` (open/closed, mode, delegatesFocus, slot assignment), shadow-scoped selector matching and style encapsulation (including `:host`, `:host()`, `:host-context()`, `::slotted()` and inherited/custom-property crossing) in Gyre.
3. Custom elements: `customElements.define`/`get`/`whenDefined`, `connectedCallback`/`disconnectedCallback`/`attributeChangedCallback`/`adoptedCallback`, `observedAttributes`, lifecycle upgrade order, `CEState`, and **scoped custom element registries** (`CustomElementRegistry()` constructor) as Interop 2026.
4. Custom element DOM/events/paint work through the existing renderer path; malformed/cyclic templates and recursive custom element upgrades are bounded and fail closed.

## Reachability

`main.rs --window` → renderer DOM/template parsing → Vortex custom elements/ShadowRoot bindings → Gyre scoped style resolution → paint/Frame. Prove with `page_components.rs` and Vortex `component` tests for slotting, style encapsulation, lifecycle and scoped registries.

## Result

_Not started._
