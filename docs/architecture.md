# Architecture — what exists today

_Accuracy over aspiration: this file describes the code as of
2026-12-22 (after waves I-4/I-5: page scripts and agent
sessions in the renderer, measurement harnesses). Planned
components are labelled as such. Strategy lives in `PLAN.md`; live
status in `STATE.md`._

## Two ways the binary runs

**In a window (`--window`).** The browser process owns the window,
history, downloads and every network connection. Each site gets its
own sandboxed `spiral-renderer` process:

```text
browser process                      renderer process (one per site)
───────────────                      ───────────────────────────────
window, URL bar, find, history
  │  Navigate ───────────────────▶   ask the broker for a connection
  │                                    │
broker: policy → DNS → connect  ◀──────┘
  │  connected socket ───────────▶   TLS + HTTP (spiral-network)
  │                                  spiral-filter → spiral-fmt → spiral-dom
  │                                  spiral-gyre → spiral-paint → spiral-render
  ◀──────────────── finished pixels, final URL, title
show the frame, record history
```

**As a one-shot command (the default).** The same engines run inside
one unsandboxed process and write a PNG (`slice.rs`). `--hello` draws
a built-in demo frame. Neither uses the renderer, broker or sandbox.

Page JavaScript runs in the windowed renderers (M3-24) but not in the
one-shot slice above: that path still fetches, parses and draws
without executing scripts.

## Crate status

| Crate | Status |
|---|---|
| `spiral-fmt` | **Works, subset.** HTML tokeniser and tree builder covering the WHATWG insertion modes (initial through after-after-frameset, in-table foster parenting, in-select-in-table, in-template) with SVG/MathML foreign content in its own namespaces (M3-58); CSS Syntax 3 parser with selectors, custom properties, `var()` and `calc()` values; encoding detection with a windows-1252 fallback for undeclared non-UTF-8 pages. WPT parser harness: 851/1513 (56.2%). Malformed-markup crashes fixed (M3-43). |
| `spiral-vortex` | **Partial.** JavaScript lexer, parser, tree-walking interpreter and bytecode VM (whole-unit fallback), Promise/async, classes, Proxy/Reflect. Garbage-collector types are not on the execution path. Test262 smoke: 164/326 (50.3%). Renderer pages run classic scripts through it (M3-24; subset limits in M3-45). |
| `spiral-gyre` | **Partial.** Block, inline, flex, grid (with subgrid), float and positioned layout; cascade with origins, layers, inheritance, `var()` and `calc()`; Unicode line breaking. Layout reftest harness: 40/40 (M3-113); upstream WPT import M3-46. |
| `spiral-dom` | **Works, basic.** Arena tree, fragments, document types, `NodeList`, `HTMLCollection`, attributes, `classList`, `dataset`. |
| `spiral-paint` | **Works.** Builds the retained display list from layout, DOM and styles, painting stacking contexts in CSS2.1 Appendix E layer order (negative, in-flow, stack-level-0 and positive layers across non-stacking ancestors; fixed escapes overflow clips but not opacity groups; in-flow block/float/inline stages share one tree-order stream). |
| `spiral-render` | **Works, software only.** Tiled rasteriser to RGBA8 and PNG; page text draws as outline glyphs from Gyre's bundled Noto faces (M3-57, ADR 0047) and COLRv0/CPAL colour emoji layer in palette colours at the shaped baseline (M3-130, ADR 0058), with the built-in 5×7 bitmap font kept only for browser-chrome prompts. `vello`/`wgpu` are declared but unused (M3-12). |
| `spiral-filter` | **Works.** Rule engine; the default "worst offenders" network rules run on every page fetch. Content transforms stay off until their gate passes (M3-11). |
| `spiral-network` | **Works.** HTTP/1.1 and HTTP/2 (by ALPN, M3-07) client over rustls: redirects, pooling, partitioned cookies, streaming, WebSockets, automatic CORS preflight, and the security-policy suite (HSTS, mixed content, CSP, CORS and others). Takes its connections from a `Connector`, which is how renderers use the broker. |
| `spiral-net` | **Works.** DNS (hickory), the TLS connector, and egress policy by address class. |
| `spiral-browser` | **Works, pre-alpha.** The window, per-site renderer host, socket broker, Local Network Access prompt, history, downloads, find-in-page, and the MCP server over the agent gate. The binary starts the MCP server only on an explicit `--mcp-stdio` or `--mcp-http` option (off by default): the window shows a running status and Stop MCP action, approval prompts for the person at the browser, and headless runs refuse asks with nobody to ask (M3-61, ADR 0053). External stylesheets (M3-51) and page `<style>` blocks (M3-50) apply; images in PNG, JPEG, GIF, WebP, JPEG XL, AVIF and SVG draw (M3-52, ADR 0045) with `srcset`/`sizes` candidate selection (M3-65); the window scrolls, follows links and accepts form input (M3-53 to M3-55); downloads run off the window thread with progress, cancel and close cleanup (M3-63). |
| `spiral-agent` | **Works, partly wired.** Enforcement gate, trust from page origin, parameter-bound approvals, hash-chained egress ledger, spend limits, model providers, advisory copilot. The shell shows only the provider picker data (`--agent-settings`). |
| `spiral-sandbox` | **Works, fail-closed.** Seatbelt on macOS, Landlock and seccomp on Linux (through the `spiral-sandbox-linuxlaunch` helper), AppContainer and Job Object on Windows. If it can't confine a program, it doesn't start it. |
| `spiral-sandbox-winlaunch` | **Works.** The Windows helper that starts a confined program. One of two crates allowed `unsafe` (ADR 0028). |
| `spiral-socket-handoff` | **Works.** Passes a connected TCP socket to another process: `SCM_RIGHTS` on Unix, `WSADuplicateSocketW` on Windows. The other crate allowed `unsafe`, in its Windows file only (ADR 0039). |
| `spiral-ipc` | **Works.** Checksummed, length-capped messages over Unix sockets and named pipes. |
| `spiral-storage` | **Works.** Partitioned Local/Session Storage, IndexedDB (indexes, cursors, inline key paths, transactions) and OPFS subsets with quotas, plus history. Page scripts reach storage through the browser-mediated page storage channel (M3-10, ADR 0055); WPT storage harnesses are M3-95. |
| `spiral-context` | **Types only.** Origins, storage keys and capability tokens. Nothing enforces the capabilities at runtime, and `run_script` is a placeholder. |
| `spiral-core` | **Works, small.** Shared types, the single URL parser, IPC messages and the network traits. |
| `spiral-ui` | **Works, small.** Tab list and URL bar state for the window (ADR 0030). |
| `spiral-theme` | **Works, small.** Colour tokens, light and dark, following the system setting. |
| `spiral-crypto` | **Works.** Thin wrappers over `sha2` and `getrandom`. |
| `spiral-imagedecoder` | **Works.** PNG, JPEG, GIF, WebP, JPEG XL, AVIF and SVG through vetted pure-Rust decoders behind one pre-allocation size gate (ADR 0045). |
| `spiral-css` | **Frozen shim.** Used only by the `spiral-gyre` tests (ADR 0010). |

Declared in the root manifest but used by no crate (staged on
purpose; `deny.toml` allows it): `hickory-proto`, `rustls-pemfile`,
`swash`, `cosmic-text`, `zune-jpeg`, `webp`, `ravif`, `anyhow`.

## Security posture (honest version)

- No `unsafe` in the engine crates. Only `spiral-sandbox-winlaunch`
  and `spiral-socket-handoff` contain any, for Windows system calls
  (ADRs 0028 and 0039); the drift audit fails on any other crate.
- No custom cryptography.
- IPC framing length-checks before `postcard` deserialisation, and both
  socket and pipe recv paths reject frames over 64 MiB. `decode_message`
  itself takes a pre-sliced buffer and defers bounds to callers, so any
  new transport must cap peer-supplied lengths before reading.
- `SECURITY.md` is the list of what is and isn't enforced; keep the
  two in step. In short: window renderers are sandboxed with no
  network of their own, and the command-line mode is not isolated.
- `spiral-context` capabilities are compile-time types, not a security
  boundary (`PLAN.md`, ADR 0008).
- CI runs on GitHub-hosted standard runners (free for public
  repositories since 2026-12-18, PR #48/#52), never on a self-hosted
  runner: fork-PR code executes only on ephemeral GitHub VMs, with
  `contents: read` permissions and no persisted credentials. CodeQL
  code scanning and secret scanning/push protection are enabled
  (free public-repo tier, PR #53 settings batch).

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
