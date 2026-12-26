<p align="center">
  <a href="https://spiralbrowser.com">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="resources/brand/spiral-lockup-dark.png">
      <img alt="Spiral Browser" src="resources/brand/spiral-lockup-light.png" width="340">
    </picture>
  </a>
</p>

> **A fourth browser engine, written from scratch in safe Rust, and built to be inspected.**
> Not Chromium. Not WebKit. Not Gecko. No borrowed engine code anywhere in the tree.

---

## The web runs on three engines

Blink, WebKit, and Gecko carry the entire web. When one of them has a bad year, everyone has a bad year: shared vulnerabilities, shared standards drift, shared assumptions baked so deep that "the web platform" quietly means "whatever those three do."

Meanwhile, a second shift is arriving: AI agents that browse the web on our behalf. Today's browsers were never designed to answer the obvious questions such as *what is this agent allowed to do, on which origins, with what data, and where did everything it sent actually go?* Bolting a chatbot onto an inherited engine doesn't answer them either.

Spiral is an independent browser engine written from scratch in safe Rust. The trust boundary is part of the design from the start, and claims here are backed by measurements you can rerun.

## Why Spiral is different

- **No inherited attack surface.** There is no Blink, WebKit, Gecko, Servo, html5ever, or V8 code in the tree. Every parser, the layout engine, and the JavaScript engine are ours, written in Spiral-native Rust. Mature upstream engines are used the way they should be: as *test oracles* to check our work against, never as runtime dependencies.
- **Memory safety is the architecture, not a patch.** Engine code is safe Rust with no `unsafe`; the only exceptions in the tree are two small Windows system-call wrappers, and CI enforces the discipline (an audit for `unsafe`, clippy with warnings denied, full test suite, licence/advisory gating on every change). Whole classes of parser and renderer bugs are eliminated by construction rather than patched after the fact.
- **Private by architecture, not by settings page.** No telemetry. No phone-home. No browsing-history lookups. Storage shipped in the engine today is partitioned by origin and third-party storage additionally by embedding site, so one tracker can't correlate across unrelated sites, under unified per-partition quotas.
- **Built for the agent era, with the human in command.** This is the design goal that shapes the roadmap: browser-enforced capability grants for agent actions (per origin, action, data class, and spend/export caps), human approval bound to the exact parameters at irreversible steps, and an append-only, tamper-evident ledger of everything an agent sends. Deterministic enforcement in the browser process so the model stays outside the trust boundary, and no claim is made to "prevent" prompt injection; the guarantee is the bound, and the ledger to prove it. An advisory copilot follows the same rule: it may warn, explain, and propose on-device, it never permits, blocks, or acts.
- **Numbers, not adjectives.** Conformance is measured against the Web Platform Tests and Test262 harnesses, baselines are published, and regressions fail the gate. Our own favourite architectural bet was killed by its pre-registered measurement, and we published that too. If a number matters here, a harness produced it.

## The engines

| Engine | What it is |
|---|---|
| **Fmt** (`spiral-fmt`) | From-spec HTML5 and CSS parsers, following the WHATWG and CSS Syntax specifications section by section, with the spec cited in the code. |
| **Vortex** (`spiral-vortex`) | A JavaScript engine written from scratch: lexer, parser, interpreter, mark-sweep GC, and a bytecode VM with a verified instruction format and whole-unit fallback. |
| **Gyre** (`spiral-gyre`) | Layout: block, inline, flexbox, grid, floats, and positioning, driven by a CSS cascade with origins, layers, inheritance, `var()`, and `calc()`. |
| **Filter** (`spiral-filter`) | Engine-side content policy: network rules run on the fetch path today; richer transforms stay off by default until they pass a strict conformance and breakage gate. |
| **Context** (`spiral-context`) | Per-origin identity and branded capability types: the foundation the agent-safety grants will be enforced with. Types today; runtime enforcement is the roadmap item, and we don't claim otherwise. |

Everything else (networking, storage, IPC, crypto wrappers, the shell) is plumbing. We try to keep it small.

## Current status

This is a pre-alpha engine, not a daily driver:

- **End-to-end slice:** the binary fetches a page over HTTP, applies policy, parses it, lays it out, paints it, and writes a PNG. This command-line mode runs in one unsandboxed process, so use it only on pages you trust.
- **Web Platform Tests (parser):** 851/1513 (56.2%) on the measured WPT parser harness. Tree construction now covers the full insertion-mode set, including framesets and SVG/MathML foreign content with namespaces; the remaining failures are mostly cases the harness dump itself cannot render.
- **Test262 (smoke subset):** 164/326 (50.3%), up from an 11.3% first baseline, functions, classes, promises, Proxy/Reflect, and the bytecode VM all landed through measured failure clusters.
- **Layout & cascade:** flex, grid (including subgrid), floats, positioning, layers, and `var()`/`calc()` working. An authored layout reftest subset passes fully (M3-06); upstream WPT layout scoring is M3-46.
- **Storage suite:** Local/Session Storage and IndexedDB/OPFS subsets, partitioned as described above.

- **Windowed shell (macOS first):** a winit window with a URL bar, find-in-page, history and downloads. It loads pages over HTTPS with real DNS.
- **Isolation (in the window):** each site is fetched, parsed and drawn in its own sandboxed process on macOS, Linux and Windows. Those processes cannot open network connections; the browser connects on their behalf.

The window scrolls, follows links with back/forward/reload, and takes form input with submission (M3-53 to M3-55); page stylesheets apply (`<style>` blocks M3-50, external sheets M3-51) and images draw in PNG, JPEG, GIF, WebP, JPEG XL, AVIF and SVG (M3-52). (Page JavaScript runs in the renderer process — M3-24; agent/MCP page sessions run there too — M3-27; the snapshot real-site corpus publishes 8/8 — M3-06, with live fetching deferred to M3-46.) [`SECURITY.md`](SECURITY.md) lists exactly what is and isn't enforced, [`gates/M3.md`](gates/M3.md) what this phase still needs, and [`docs/architecture.md`](docs/architecture.md) how the pieces fit.

## Try it

```bash
git clone https://github.com/Foundry-7/spiral-browser.git
cd spiral-browser

cargo build                 # all 23 crates, Rust is pinned by rust-toolchain.toml
cargo test --workspace      # the full suite

# Render the built-in demo frame to a PNG:
cargo run -p spiral-browser -- --hello

# Or render a real local page: serve any directory, then point the slice at it:
#   python3 -m http.server 8123        (in the directory you want to render)
cargo run -p spiral-browser -- --window --url https://example.com   # open a page in a window
cargo run -p spiral-browser           # fetches http://127.0.0.1:8123/ → target/m1-03-slice.png

just check                  # fmt + clippy + tests + build + audits, the same gate CI runs
```

## Who might be interested

People working on parsers, layout, JavaScript engines, web security or agent infrastructure will probably find something familiar here. Spiral is not a daily-driver browser yet.

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for how to land a change. For security problems, use the private channel in [`SECURITY.md`](SECURITY.md), not a public issue.

Spiral is **MPL-2.0**, public from day one, with no private fork. Decisions are recorded as architecture decision records in [`docs/decisions/`](docs/decisions/); progress is measured in the open with the standard test suites.

The specifications and test suites needed for this work are in good shape now. If you are interested, look at the work areas in [`CONTRIBUTING.md`](CONTRIBUTING.md).
