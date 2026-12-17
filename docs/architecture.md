# Architecture — what exists today

_Accuracy over aspiration: this file describes the code as of the
December 2026 consolidation audit. Planned components are labelled as
such. Strategy lives in `PLAN.md`; live status in `STATE.md`._

## Pipeline reality

```text
network ── hyper HTTP/1.1 (real dialling; https pending)
  │
filter ── rule engine works; default policy on the slice fetch path
  │
spiral-fmt ── HTML/CSS parsers (subset; WPT baseline 43.2%)
  │
spiral-dom ── arena DOM (basics)
  │
spiral-gyre ── box model + block layout only (no flex/grid code)
  │
spiral-paint ── display list types
  │
spiral-render ── software rasteriser + 5×7 bitmap font (ASCII only)

spiral-vortex ── JS tree-walker; not invoked by the binary
spiral-browser binary ── M1-03 slice by default: fetch → filter →
                        parse → layout → paint → PNG (`--hello`
                        retains the Phase 1 hello-world frame)
```

The M1-03 vertical slice (PR #23) replaced the stub path with this real one: fetch → filter → parse → layout → paint → PNG.

## Crate status

| Crate | Status |
|---|---|
| `spiral-fmt` | **Works, subset.** Tokeniser + tree builder over a strict subset of WHATWG insertion modes (Initial…AfterAfterBody plus table modes from foster parenting); CSS Syntax 3 tokenizer/parser/selectors/specificity. No `var()`/`calc()` resolution. Measured WPT baseline: 43.2% (M1-01). |
| `spiral-vortex` | **Partial.** Lexer, Pratt parser, AST, tree-walking interpreter (HashMap environment chains; closures capture by copy — a known semantic deviation), mark-sweep GC types not on the execution path, four small builtin modules (array/console/math/object). No bytecode VM, no Promise/async/classes surface yet. Measured Test262 smoke baseline: 11.3% (M1-02). |
| `spiral-gyre` | **Partial.** Box model, margin collapsing, block flow, selector matching + a small style resolver. No flex, grid, inline formatting, floats, or positioning algorithms. |
| `spiral-filter` | **Works, slice-wired.** Rule model, network-rule matching, cosmetic rules, default "worst offenders" policy, runtime. Consumed via a `FilterHook` trait in `spiral-core`; the default policy is installed on the M1-03 slice fetch path. |
| `spiral-context` | **Types only.** Branded capability tokens (`FsCap`, `NetCap`, …) and per-origin `Context`. Nothing enforces capabilities at runtime; `run_script` is a hardcoded placeholder (fixed string for one exact input, error otherwise) — the crate does not depend on `spiral-vortex`, and no pipeline calls it. |
| `spiral-dom` | **Works, basic.** Arena `Vec<Node>` + indices, iterators, fragment transplant helpers. IDL surface (NodeList, collections, dataset, URL) largely absent. |
| `spiral-network` | **Partial.** Real hyper HTTP/1.1 dialling since M1-03 (wire status/headers/body, faithful non-200 passthrough, loopback-proven); `https://` rejected explicitly pending rustls wiring. Filter hook consulted before dialling. |
| `spiral-net` | **Types + stub resolver.** `Resolver` trait and a `DnsResolver` stub. The rustls/hickory/webpki deps were removed in the consolidation PR — nothing in `src/` ever used them, and the 0.25 hickory line carries 17 open advisories. Real DNS still pending (the M1-03 slice used IP-literal/loopback test resolvers). Overlaps `spiral-network` (M2-01 decides merges). |
| `spiral-render` | **Works, software only.** `SoftwareRenderer` draws the `DisplayList` to RGBA8, PNG-encodes. Text is a built-in 5×7 ASCII bitmap font. `vello`/`wgpu` are workspace deps but unused in `src/` today. |
| `spiral-paint` | **Types.** `DisplayList`/`RenderOp` shared by browser and render. |
| `spiral-gpu` | **Skeleton.** 49-line device wrapper; only `log`/`thiserror` declared (both unused — its `wgpu`/`spiral-core` deps were removed as unused in the consolidation PR). |
| `spiral-browser` | **Slice-wired.** Binary defaults to the M1-03 slice (fetch → filter → parse → layout → paint → PNG via the `slice` module); `--hello` retains the Phase 1 hardcoded frame as a non-default mode. Shell/tab registry/theme + IPC event loop over mock/unix transports. No windowing (`winit` is not a dependency). |
| `spiral-ui` | **Skeleton.** Tab/chrome state types. No rendering or windowing. |
| `spiral-theme` | **Works, small.** Colour tokens, light/dark modes. |
| `spiral-core` | **Works, small.** Shared types (`BrowserConfig`, `TabId`, colours), the `IPCMessage` enum, `FilterHook`/`Decision`/`Party`, error types. |
| `spiral-ipc` | **Works.** Length-prefixed postcard framing over Unix sockets/named pipes + mock transport. Decode bounds-checks frame length before deserialising. |
| `spiral-crypto` | **Works.** Thin wrappers over `sha2` + `getrandom`. No hand-rolled primitives. |
| `spiral-imagedecoder` | **Partial.** PNG decode implemented via the `png` crate; JPEG/WebP/AVIF arms are Phase-2 stubs (their crates were removed as unused in the consolidation PR). |
| `spiral-sandbox` | **Placeholder — applies nothing.** `init()` logs the platform name and sets `active = true`. `caps`/`rustix` are declared but unused. Planned design: Landlock + seccomp-bpf on Linux, Seatbelt on macOS, restricted tokens on Windows. Do not describe this crate as sandboxing anything until M2 gives it behaviour. |
| `spiral-css` | **Deprecated shim.** Forwards to `spiral-fmt::css`; exists so `spiral-gyre` imports needn't churn. Retires in M2-01. |

Workspace dependencies declared in the root table but inherited by no
member crate today (staged on purpose; `deny.toml` allows unused
workspace deps explicitly and M2-01 owns pruning/wiring):
`hickory-resolver`, `hickory-proto`, `rustls`, `rustls-pemfile`,
`webpki-roots`,
`harfrust`, `swash`, `cosmic-text`, `zune-jpeg`, `webp`, `ravif`,
`anyhow`. (`vello`/`wgpu` are inherited by `spiral-render` but unused
in its `src/`.)

## Security posture (honest version)

- Zero `unsafe` in `crates/*/src` (verified by grep, 2026-12-16 audit).
- No custom cryptography.
- IPC framing length-checks before `postcard` deserialisation, and both
  socket and pipe recv paths reject frames over 64 MiB. `decode_message`
  itself takes a pre-sliced buffer and defers bounds to callers, so any
  new transport must cap peer-supplied lengths before reading.
- `spiral-sandbox` enforces nothing. `spiral-context` capabilities are
  compile-time types with no runtime enforcement. Neither must be
  presented as a security boundary (see the hybrid-isolation adjustment in `PLAN.md` / ADR 0008).
- CI runs on the owner's self-hosted `spiral-macos` runner and **never**
  executes fork-PR code (workflow guard, same-repo events only).

## Process architecture

One agent harness-agnostic loop (`AGENTS.md`): task files in `tasks/`
with `owns:`/`accept:`, one branch/worktree/agent per task, draft-PR
claims, cross-vendor review status, orchestrator-owned `STATE.md`.
Gates: `scripts/doctor.sh` (environment), `just check` (fmt/clippy/
test/build/audits — identical to CI), `scripts/audit-orphan-exports.sh`
(orphan `pub` items across all module files, any letter case: the
default gate fails on items referenced nowhere outside their
declaration, with a small stale-checked baseline naming the known
dead stubs; `--strict` additionally requires a consumer outside the
home crate and reports the surface-test-only backlog (candidate
crates cleared by M2-01, the remainder per-crate by their owning
tasks); `--self-test` exercises both gates on a fixture workspace),
`scripts/audit-doc-drift.sh` (live-SSOT invariants). The June 2026 process lives in
`archive/2026-06-pre-consolidation/` and the archived bot branch.
