# ADR 0010 — Crate consolidation: net/network contracts, gpu retirement, css/ui freeze

- **Date:** 2026-12-18
- **Status:** Accepted
- **Task:** M2-01 (this PR implements it)

## Context

The December 2026 audit named six candidate crates whose public
surfaces were justified by surface tests rather than consumers.
Evidence measured this session (`bash scripts/audit-orphan-exports.sh
--strict`, workspace total 174 orphans, 169 of them outside the
candidates and left as the owning M2 tasks' backlog per the M2-01
rescoping):

| Crate | Strict orphans | Real consumers found by inspection |
|---|---|---|
| `spiral-net` | 1 (`TlsConfig`) | `Resolver`/`DnsResolver` are load-bearing: `spiral-network::Client<R: Resolver>` bounds on the trait, and the M1-03 slice constructs `spiral_net::DnsResolver` (`crates/spiral-browser/src/slice.rs`). `TlsConfig` is referenced nowhere: no TLS code exists (`https://` is rejected explicitly in `spiral-network`). |
| `spiral-network` | 2 (`HttpClient`, `HttpResponse`) | `Client<R>` is the slice fetch path. `HttpClient` is a legacy init-then-use duplicate of the same wire exchange with no consumer outside its own tests. `HttpResponse` *is* consumed — the slice reads `response.status`/`response.body` — but no file outside the crate ever writes its name, so the text audit cannot see the field-access consumption. |
| `spiral-css` | 0 | Deprecated re-export shim over `spiral-fmt::css`; sole consumer is `spiral-gyre` (`Stylesheet`/`Value`/selector types, available identically at the `spiral-fmt` crate root). |
| `spiral-gpu` | 1 (`GpuDevice`) | None. `spiral-render` declares the dependency but never names it in `src/`; the 49-line type claims a "Software Renderer" GPU device. |
| `spiral-ui` | 1 (`BrowserUi`) | None. `spiral-browser` declares the dependency but its own shell/tab types do the work; no `spiral_ui` path appears in its `src/`. |
| `spiral-paint` | 0 | Live slice seam: `PaintEngine` builds the display list the software renderer draws; `DisplayList`/`RenderOp` are shared by browser and render. |

## Decision

1. **`spiral-net` — merge the contract down, retire the dead type.**
   The `Resolver` trait moves to `spiral-core` (the contract crate,
   per the ADR 0005 `FilterHook` precedent: traits shared between a
   consumer and its implementers live in core; implementers stay in
   their crates). `spiral-net` keeps `DnsResolver` and re-exports
   `spiral_core::Resolver` so the existing `spiral_net::Resolver`
   path keeps working. `TlsConfig` is deleted: a TLS configuration
   type with no TLS anywhere is dead surface, not a seam; the rustls
   work (M2-10) will introduce its real config shape with its code.
2. **`spiral-network` — merge the contract down, retire the duplicate.**
   `HttpResponse` moves to `spiral-core` alongside `Resolver` (it is
   the value contract between the client and its consumers) and is
   re-exported as `spiral_network::HttpResponse`, preserving the
   existing path. The legacy `HttpClient` surface is deleted with
   its tests; `Client<R: Resolver>` is the sole client surface.
   This also clears the `HttpResponse` strict orphan honestly: the
   type's consumers name it where the contract now lives, instead of
   a token annotation being added to a consumer outside this task's
   `owns:` (the browser slice).
3. **`spiral-css` — freeze as a narrowed shim (retirement
   deferred, recorded deviation).** Gyre's production code now
   imports the CSS types from `spiral_fmt` directly
   (`crates/spiral-gyre/src/` and its `Cargo.toml` swap
   `spiral-css` for `spiral-fmt`, and carry the shim as a
   dev-dependency only so those tests keep compiling
   unchanged), completing the migration ADR 0001 staged for
   `src/`. Full crate retirement is
   blocked inside this task's `owns:`: `crates/spiral-gyre/tests/`
   (outside `owns:`) still imports `spiral_css::CssParser` and
   `spiral_css::Stylesheet`. The shim is therefore frozen to
   exactly that consumed surface (`CssParser` adapter +
   `Stylesheet` re-export; all other re-exports removed) and
   retires together with migrating those two test files to
   `spiral_fmt::parse_css` — a follow-up for the task that next
   owns `crates/spiral-gyre/tests/`.
4. **`spiral-gpu` — retire the crate.** `GpuDevice` has no consumer
   and misdescribes the software renderer as a GPU device. The
   crate, its workspace entries, and `spiral-render`'s unused
   dependency are removed; a future GPU backend designs its device
   types inside `spiral-render` with the real `wgpu` code.
5. **`spiral-ui` — freeze for Phase M3.** The tab/chrome state types
   stay (M2-14 tiled rendering/windowed-shell work owns this crate
   next), but the crate drops to `pub(crate)` visibility behind this
   note: it exposes no unconsumed public surface until a windowed
   shell consumes it. `spiral-browser`'s unused dependency is
   removed; its surface integration test goes with the public API.
6. **`spiral-paint` — retain unchanged.** Already strict-green with
   real slice consumers on both sides (browser builds via
   `PaintEngine`, render draws its `DisplayList`). Merging or
   freezing it would break a working seam for no benefit; recorded
   here as an explicit retain rather than a silent skip.

Dependency direction after the change is unchanged or strictly
downward: `spiral-net → spiral-core`, `spiral-network → spiral-core`
(+ `spiral-net` for `DnsResolver` in its binary/tests), and
`spiral-gyre → spiral-fmt` replaces `spiral-gyre → spiral-css →
spiral-fmt`, removing one layer. No new upward edge is introduced.

## Consequences

- Workspace goes from 20 to 19 member crates (`spiral-gpu`
  removed; `spiral-css` remains as the frozen shim of decision
  3); `Cargo.lock` regenerated accordingly.
- Downstream task paths are preserved where they were load-bearing:
  M2-10's `crates/spiral-net/src/egress_policy.rs` home still exists,
  and M2-14 still owns a (frozen) `crates/spiral-ui/`.
- `spiral-core` gains the `Resolver`/`HttpResponse` contracts; its
  two pre-existing strict orphans (`DomOp`, `RenderNodeId`) are not
  candidates and remain the owning tasks' backlog.
- Known stale mentions outside this task's `owns:` are left for the
  orchestrator wave update: `README.md`'s crate list still names
  the retired shim/`spiral-gpu`, and `STATE.md` is wave-owned.

## Wiring

Implemented by task M2-01 in this PR. Verification: `cargo test
--workspace`, the per-candidate `--strict` audit loop from the task
`accept:` list, and `just check`.
