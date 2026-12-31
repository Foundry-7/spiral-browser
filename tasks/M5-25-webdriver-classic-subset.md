---
id: M5-25
title: WebDriver Classic subset
status: todo
branch:
agent:
depends_on:
  - M3-88
  - M3-89
owns:
  - crates/spiral-browser/src/webdriver.rs
  - crates/spiral-browser/src/bidi.rs
  - crates/spiral-browser/src/main.rs
  - crates/spiral-browser/tests/webdriver_classic.rs
  - docs/decisions/
  - tasks/M5-25-webdriver-classic-subset.md
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test webdriver_classic"
  - "just check"
---

# M5-25 — WebDriver Classic subset

## Goal

1. WebDriver Classic HTTP subset compatible with common Selenium/CI clients: new/delete session, navigate/get/back/forward/refresh, title/URL/source, find element(s) by CSS selector/link text/id/xpath-lite, click/send keys/clear, get text/attribute/property, screenshot (PNG), window size/position and timeouts; loopback-only server behind the existing MCP/automation gate and token.
2. W3C WebDriver wire protocol error codes/capabilities (acceptInsecureCerts refused, proxy unsupported listed) and session lifecycle matching M3-05/M3-88/M3-89 BiDi model; commands act through the binary's windowed shell/renderer path, not a parallel engine.
3. Trust-boundary: disabled by default, explicit start flag/approval, bearer token required, loopback only, logged actions through agent gate/trust/ledger where an agent drives; remote bindings refused; no secrets in logs.
4. Prove session/navigation/input/read/screenshot round-trip against a loopback HTTP fixture via `webdriver_classic`; document unsupported commands with explicit errors.

## Integration sketch

Loopback WebDriver HTTP server in browser process → existing automation gate/token check → browser shell navigation/input actions → renderer IPC → results. Same gating/token/origin discipline as M3-05/M3-88; no unauthenticated port, no new network egress.

## Reachability

`spiral-browser --webdriver` (explicit opt-in) → loopback WebDriver server → shell/renderer automation. Prove with `webdriver_classic` tests.

## Result

_Not started._
