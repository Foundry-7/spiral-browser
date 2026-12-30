---
id: M4-37
title: Minimal DevTools: console, view-source and element inspector
status: todo
branch:
agent:
depends_on:
  - M3-72
  - M3-45
owns:
  - crates/spiral-browser/src/window.rs
  - crates/spiral-browser/src/devtools.rs
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-vortex/
  - crates/spiral-browser/tests/devtools.rs
  - tasks/M4-37-minimal-devtools.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test devtools"
  - "just check"
---

# M4-37 — Minimal DevTools: console, view-source and element inspector

## Goal

1. View-source (fetched document source with safe escaping and no script execution) and a minimal console surface (console API messages, errors/uncaught exceptions from M3-72, clear/copy) attached to the current tab.
2. Element picker/inspector over the renderer's stored DOM: hover highlight box, selected element breadcrumb, attributes/computed styles readout, and open-in-view-source; reads cross IPC read-only and never mutates page state.
3. Console/inspector are per-tab, origin-labelled and disabled on private/agent-controlled surfaces where policy requires; page scripts cannot read DevTools state or spoof console output beyond normal console APIs.
4. Prove console messages, error reporting, view-source escaping and inspector selection via `devtools.rs`; full network/debugger panels are M5-20/M3-88/M3-89.

## Reachability

`main.rs --window` → window DevTools panel → renderer read-only DOM/computed-style query + console event stream over IPC → panel UI. Prove with `devtools` tests on loopback pages.

## Result

_Not started._
