# Spiral Browser

![Spiral Browser Logo](resources/icons/logo.png)

> **A fourth browser engine — written from scratch in safe Rust, and built to be inspected.**
> Not Chromium. Not WebKit. Not Gecko. No borrowed engine code anywhere in the tree.

---

## The web runs on three engines. That's a problem worth fixing.

Blink, WebKit, and Gecko carry the entire web. When one of them has a bad year, everyone has a bad year: shared vulnerabilities, shared standards drift, shared assumptions baked so deep that "the web platform" quietly means "whatever those three do."

Meanwhile, a second shift is arriving: AI agents that browse the web on our behalf. Today's browsers were never designed to answer the obvious questions — *what is this agent allowed to do, on which origins, with what data, and where did everything it sent actually go?* Bolting a chatbot onto an inherited engine doesn't answer them either.

**Spiral is the alternative: an independent browser engine, written from scratch in safe Rust, where the trust boundary is designed in — and where every claim is backed by a measurement you can rerun.**

## Why Spiral is different

- **No inherited attack surface.** There is no Blink, WebKit, Gecko, Servo, html5ever, or V8 code in the tree. Every parser, the layout engine, and the JavaScript engine are ours, written in Spiral-native Rust. Mature upstream engines are used the way they should be: as *test oracles* to check our work against, never as runtime dependencies.
- **Memory safety is the architecture, not a patch.** Engine code is safe Rust — our December 2026 audit found zero `unsafe` in our crates, and CI enforces the discipline (clippy with warnings denied, full test suite, licence/advisory gating on every change). Whole classes of parser and renderer bugs are eliminated by construction rather than patched after the fact.
- **Private by architecture, not by settings page.** No telemetry. No phone-home. No browsing-history lookups. Storage shipped in the engine today is partitioned by origin — and third-party storage additionally by embedding site, so one tracker can't correlate across unrelated sites — under unified per-partition quotas.
- **Built for the agent era, with the human in command.** This is the design goal that shapes the roadmap: browser-enforced capability grants for agent actions (per origin, action, data class, and spend/export caps), human approval bound to the exact parameters at irreversible steps, and an append-only, tamper-evident ledger of everything an agent sends. Deterministic enforcement in the browser process — the model stays outside the trust boundary, and no claim is made to "prevent" prompt injection; the guarantee is the bound, and the ledger to prove it. An advisory copilot follows the same rule: it may warn, explain, and propose on-device — it never permits, blocks, or acts.
- **Numbers, not adjectives.** Conformance is measured against the Web Platform Tests and Test262 harnesses, baselines are published, and regressions fail the gate. Our own favourite architectural bet was killed by its pre-registered measurement — and we published that too. If a number matters here, a harness produced it.

## Meet the engines

| Engine | What it is |
|---|---|
| **Fmt** (`spiral-fmt`) | From-spec HTML5 and CSS parsers, following the WHATWG and CSS Syntax specifications section by section, with the spec cited in the code. |
| **Vortex** (`spiral-vortex`) | A JavaScript engine written from scratch: lexer, parser, interpreter, mark-sweep GC, and a bytecode VM with a verified instruction format and whole-unit fallback. |
| **Gyre** (`spiral-gyre`) | Layout: block, inline, flexbox, grid, floats, and positioning, driven by a CSS cascade with origins, layers, inheritance, `var()`, and `calc()`. |
| **Filter** (`spiral-filter`) | Engine-side content policy — network rules run on the fetch path today; richer transforms stay off by default until they pass a strict conformance and breakage gate. |
| **Context** (`spiral-context`) | Per-origin identity and branded capability types — the foundation the agent-safety grants will be enforced with. Types today; runtime enforcement is the roadmap item, and we don't claim otherwise. |

Everything else — networking, storage, IPC, crypto wrappers, the shell — is plumbing in service of the engines, kept deliberately boring.

## Proof it runs

This is a pre-alpha engine, not a daily driver — but it is real, measured software:

- **End-to-end slice:** the binary fetches a page over HTTP, applies policy, parses it, lays it out, paints it, and writes a PNG. One honest path from wire to pixels.
- **Web Platform Tests (parser):** 654/1513 (43.2%) on the measured WPT parser harness — tokeniser near-complete, tree construction the known frontier.
- **Test262 (smoke subset):** 148/326 (45.4%), up from an 11.3% first baseline — functions, classes, promises, Proxy/Reflect, and the bytecode VM all landed through measured failure clusters.
- **Layout & cascade:** flex, grid (including subgrid), floats, positioning, layers, and `var()`/`calc()` working, with the WPT layout harness as the next measurement to earn a number.
- **Storage suite:** Local/Session Storage and IndexedDB/OPFS subsets, partitioned as described above.

Not yet, and we say so plainly: no windowed shell (the slice is headless today), HTTPS and real DNS wiring (HTTP/1.1 today), JavaScript execution in the binary path, and OS sandbox profiles. That's the roadmap, in roughly that order — see [`PLAN.md`](PLAN.md) for phases and the design reasoning in [`docs/architecture.md`](docs/architecture.md).

## Try it

```bash
git clone https://github.com/Foundry-7/spiral-browser.git
cd spiral-browser

cargo build                 # all 20 crates — Rust is pinned by rust-toolchain.toml
cargo test --workspace      # the full suite

# Render the built-in demo frame to a PNG:
cargo run -p spiral-browser -- --hello

# Or render a real local page: serve any directory, then point the slice at it:
#   python3 -m http.server 8123        (in the directory you want to render)
cargo run -p spiral-browser           # fetches http://127.0.0.1:8123/ → target/m1-03-slice.png

just check                  # fmt + clippy + tests + build + audits — the same gate CI runs
```

## Who Spiral is for

Engine hackers who want a parser, layout, or JS problem with a measurable frontier. Standards readers who've always wanted to implement the spec, section by section. Security-minded engineers who'd rather audit a safe-Rust tree than fuzz a legacy one. Builders working on agent infrastructure who need a browser whose trust boundary is a mechanism, not a promise.

If that's you — [`CONTRIBUTING.md`](CONTRIBUTING.md) is the two-minute version of how to land a change. Found something scary? [`SECURITY.md`](SECURITY.md) — please use the private channel there, not a public issue.

Spiral is **MPL-2.0**, public from day one, with no private fork. Decisions are recorded as architecture decision records in [`docs/decisions/`](docs/decisions/); progress is measured in the open with the standard test suites.

There's never been a better time to build a browser from scratch — the specs are complete, the test suites are excellent, and the language finally makes the memory-safety part boring. Spiral is doing it in the open. Come measure things with us.
