---
id: M3-22
title: Security-policy suite on the navigation path
status: done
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

Deviation recorded per AGENTS §4 (outside `owns:`, wiring only):
persisting/reloading the HSTS store needs the profile directory
to reach the renderer process, which today receives only
socket/tab/viewport at spawn. Minimal plumbing: a
`--profile-dir` spawn argument threaded through
`RendererHost::new` (renderer_host.rs) and the shell's host
worker (window.rs), plus the one test call site updated.
No IPC wire change, no behaviour change for callers that pass
no profile directory (in-memory store, as today).

## Integration sketch

`ShellApp::navigate_to` → renderer `Navigate` → renderer builds
the document's `SecurityContext` (from the profile's HSTS store and
the response's policy headers) → `Client::set_security_context` →
per-hop checks before dialling. Boundary: network. Policy: M2-11
suite, unchanged semantics.

## Reachability

As the integration sketch. `shell_security_policy.rs` drives the
shell navigate path for the HSTS case (a seeded store upgrades an
`http://` navigation to `https://` with no plain request sent);
the mixed-content and CSP refusals are proven at the client the
renderer installs the document context on (there is no
subresource loader yet — see Result).

## Result

Done 2026-12-21 (wave I-3; implemented directly by the
orchestrator after I-2, following the repo skills read in-session).

- `spiral-network`: HSTS snapshot/restore with wall-clock expiry
  + strict text encoding (no new dependency); `Client` gains
  `install_hsts_store`/`hsts_snapshot`; `navigation_security_context`
  and `document_security_context` builders (header+meta CSP merge,
  header referrer wins).
- `spiral-renderer`: the browser-process `PageSession` is replaced
  by a renderer-owned client+DOM session so the security state is
  reachable: navigation context installed pre-fetch (HSTS/filter
  per hop), document context (response headers + `<meta>` policies
  via `spiral-fmt`) installed post-parse for later fetches, HSTS
  store preloaded from `--profile-dir/hsts.txt` and re-persisted
  atomically after each successful navigation.
- Deviations outside `owns:` (recorded above before coding):
  `renderer_host.rs` (`profile_dir` param + `--profile-dir` spawn
  arg), `window.rs` (thread profile dir/ephemeral choice into the
  host worker), `tests/renderer_host_spawn.rs` (call-site arg).
- Commands: `cargo test -p spiral-browser --test
  shell_security_policy` — 3 passed (seeded HSTS upgrades http→https
  with zero plain GETs and a TLS ClientHello observed; unseeded
  http control presents; mixed-content and CSP (header + meta)
  refusals dial nothing). `cargo test -p spiral-network --lib --
  hsts` — 9 passed. `shell_isolation` (3) and
  `renderer_host_spawn` (1) still pass on the rewritten renderer.
  `just check` — ALL GREEN.
- Review fix (bot BLOCKED on first head): HSTS persistence was
  last-writer-wins across renderer processes. Fixed with
  read-merge-write (`merge_hsts_snapshots`, later expiry wins),
  a refresh-from-disk before each navigation, per-pid temp
  files, and persisting also after failed navigations (an https
  error response can still carry HSTS). Shell navigations are
  single-flight via the host worker, so writes cannot interleave
  on the shell path. `--profile-dir` writes will need an explicit
  allowlist when M3-08 confinement lands (noted for that task).
- Left over: none new. Mixed-content/CSP enforcement is proven at
  the client the renderer installs the document context on; there
  is no subresource loader yet, so the reachable wiring is the
  context installation itself (inline/eval verdicts stay M3-24 per
  the task). Live HSTS *recording* from a real https response is
  covered by the M2-11 unit tests + snapshot round-trips; the
  loopback upgrade proof covers preload→upgrade end to end.
