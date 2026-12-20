# ADR 0030 — Windowed shell slice: winit + softbuffer over the tile seam

- **Date:** 2026-12-21
- **Status:** Accepted (implemented by M3-01)
- **Task:** M3-01

## Context

PLAN M3 is the windowed browser, and M3-01 is its gate: a
winit shell on macOS presenting the retained display list
through the tile seam M2-14 built, plus the live-wiring
leftovers the M2 agent programme recorded but could not land
without a shell — ADR 0018's open items are explicit:
"shell supply of `redirect_final_url` and of any ask-budget
cap", signals extraction from the live pipeline into
`PageSignals`, and the settings surface over models.dev
(M2-20) and Bonsai (M2-25). ADR 0010 froze `spiral-ui`
`pub(crate)` until exactly this consumer existed.

Three presentation options were on the table: wgpu
directly (the vello/wgpu deps are declared in
`spiral-render` but untouched since consolidation), winit +
softbuffer presenting the existing software framebuffer, or
deferring the window. M3-12 already owns GPU rasterisation
behind the tile seam, so the shell slice should prove the
window/event-loop/chrome seam now and swap the presenter
later, not block the shell on the GPU decision.

## Decision

1. **winit 0.30 + softbuffer 0.4** (`crates/spiral-browser`,
   ADR-0030-local deps in its own `Cargo.toml`). The window
   loop presents the `SoftwareRenderer` framebuffer from the
   same parse→layout→paint→tile pipeline the PNG slice uses
   (`render_html_frame` shares one core with `render_html`),
   blitted top-left at native size over the slice's white
   canvas. No new rendering path: window and PNG cannot
   diverge, by construction.
2. **Screenshot gate = regenerated-fixture byte gate.**
   The committed `alpha-slice.png`/`beta-slice.png` were
   M1-03-era bytes (5662/6416 B) already recorded stale by
   M2-14 — layout/paint evolved underneath them
   (alpha 5509 B, beta 6092 B current, identical to M2-14's
   recorded sizes). M3-01 regenerates them from current
   output through the slice binary and pins them in
   `window::tests::screenshot_gate_matches_committed_fixtures`.
   A deliberate rendering change regenerates deliberately;
   accidental drift fails CI.
3. **`spiral-ui` unfrozen.** Tabs/URL-bar chrome state is
   `pub` and consumed by `spiral-browser`'s window module —
   ADR 0010's recorded consumer condition. `BrowserUi`
   drives the shell's initial tab/URL bar; interactive
   chrome editing is M3-02 browsing plumbing.
4. **Navigate-seam live wiring (the M2 leftovers):**
   - `PageSession::navigate` fetches streaming and stores
     the resolved final URL; the MCP bridge supplies it as
     `AuthorizeCall::redirect_final_url` alongside the
     already-supplied `current_origin`. The buffered POST
     path supplies its target as-is (documented on the
     field — the buffered client reports no final URL, and
     inventing one would fabricate a resolution).
   - `PageSession::page_signals()` extracts structural
     `PageSignals` from the stored DOM: origin host/scheme,
     form shapes (action host, password/payment-field
     presence, field count, POST). No values, no names
     beyond the password/payment distinction. Recorded
     honest gaps: certificate is `Valid` iff fetched over
     HTTPS (rustls validated the chain or the fetch failed;
     the extractor does not inspect chains), `Absent` on
     HTTP; `redirect_chain_len` is a lower bound (1/0), not
     a hop count; permission prompts and dark patterns are
     unobserved and stay empty; domain age is `None`.
   - **Ask budget default: off.** `DEFAULT_ASK_BUDGET =
     None` in `spiral-browser::agent`, with
     `AgentRuntime::open_with_ask_budget` exposing the cap
     as an operator choice. ADR 0018 priced the cap under
     modelled approvers (ASR restored at a measured utility
     price) but left human pricing of the approval UX open;
     a numeric default invented by the shell would be
     exactly the unmeasured claim the measurement rules
     forbid. Off is the recorded shell decision, not an
     omission.
   - **Settings surface data** (`spiral-browser::settings`):
     `provider_picker` maps a models.dev `RefreshOutcome`
     to picker rows preserving `source` and any
     worked-around `refresh_error` verbatim (stale data is
     labelled stale, per M2-20's contract);
     `bonsai_component_status` reports pinned-candidate
     component *presence* — size/digest verification stays
     in `spiral-agent`'s `verify_bonsai_file` at voice
     construction.
5. **Scope honesty.** The window opens on a named fixture
   corpus page (`--window [--fixture alpha|beta]`); live
   fetch-on-navigate, URL-bar editing, history and the rest
   are M3-02. The window loop needs a display (manual
   exercise); CI gates the identical pixels headlessly.
   No performance claim is made for CPU presentation —
   M3-12 owns the GPU path and its measurement.

## Consequences

- M3-02…M3-06 and M3-12 are unblocked (their `depends_on`
  M3-01 is satisfiable).
- Two new external dependencies (`winit`, `softbuffer`)
  enter the lockfile via `spiral-browser` only; `cargo deny`
  gates their licences/advisories like every other dep.
- When M3-12 lands GPU rasterisation, it replaces the
  blit present step behind the same seam; the screenshot
  gate's software-path bytes stay the reference the GPU
  path must match (M3-12's own accept already requires
  the M1-03 fixture PNGs byte-identical on the software
  path).
