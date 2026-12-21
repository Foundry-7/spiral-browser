---
id: M3-22
title: Security-policy suite on the navigation path
status: claimed
branch: task/M3-22
agent: opencode/muse-ember-1.1
depends_on:
  - M3-19
owns:
  - crates/spiral-browser/src/bin/spiral-renderer.rs
  - crates/spiral-browser/tests/shell_security_policy.rs
  - crates/spiral-network/src/policy.rs
  - crates/spiral-network/src/lib.rs
  - crates/spiral-fmt/src/
  - tasks/M3-22-shell-security-context.md
  - docs/decisions/
  - CHANGELOG.md
accept:
  - "cargo test -p spiral-browser --test shell_security_policy"
  - "just check"
---

# M3-22 — Security-policy suite on the navigation path

Integration wave I-3 (ADR 0033; audit finding D5). Split out of
M3-07. M2-11 built HSTS, mixed-content, CSP, Referrer-Policy and
the CORS family behind an opt-in `SecurityContext`; nothing the
user drives installs one.

## Goal

The renderer's navigation fetch (after M3-19) runs with a
`SecurityContext` per document: HSTS upgrade and recording, mixed
content refusal for subresources, `<meta>`/header CSP parsed and
applied to fetch decisions, Referrer shaping. HSTS state is
per-profile and survives restart (persist beside history; the
ephemeral profile keeps it in memory). CSP checks for inline
script and eval wait for M3-24 and are recorded there, not here.

## Integration sketch

`ShellApp::navigate_to` → renderer `Navigate` → renderer builds
the document's `SecurityContext` (from the profile's HSTS store and
the response's policy headers) → `Client::set_security_context` →
per-hop checks before dialling. Boundary: network. Policy: M2-11
suite, unchanged semantics.

## Reachability

As the integration sketch. `shell_security_policy.rs` drives the
shell navigate path against loopback fixtures: an `http://` URL for
a host with a recorded HSTS entry is fetched as `https://`; an
`https` page's `http` subresource is refused; a CSP `default-src
'self'` page cannot load a cross-origin subresource.

## Result

_Not started._
