# Spiral Browser

![Spiral Browser Logo](resources/icons/logo.png)

Spiral is a browser engine written from scratch in Rust. It is not based on Chromium, WebKit or Gecko, and it does not ship parts borrowed from other browser engines.

Most of the web now depends on three engines. That concentrates risk. A serious bug in one engine can affect a large part of the browser market, and browser behaviour increasingly follows whichever implementations dominate. Spiral is an attempt to build a smaller, independent alternative that can be read and tested properly.

We also think browsers need a better answer for automated agents. Giving an agent a normal browser profile gives it broad access and usually leaves no useful record of what it sent or changed. Spiral's longer-term design is to make agent access explicit: grants limited by origin and action, approval for irreversible steps, and a tamper-evident record of network egress. That work is in design. It is not finished, and this README will say so where relevant.

## What exists now

Spiral is pre-alpha. It is not yet a usable everyday browser.

The main pieces are:

- **Fmt** (`spiral-fmt`): HTML and CSS parsers written against the relevant specifications.
- **Vortex** (`spiral-vortex`): a JavaScript engine with a lexer, parser, tree-walking interpreter, garbage collector and a bytecode VM for a subset of the language.
- **Gyre** (`spiral-gyre`): layout for block, inline, flex and grid content, floats, positioning and the CSS cascade features needed by those layouts.
- **Filter** (`spiral-filter`): content policy hooks. Network rules are used by the current binary path. Cosmetic filtering and response rewriting are not wired up yet.
- **Storage** (`spiral-storage`): Local Storage, Session Storage and subsets of IndexedDB and OPFS. Storage is partitioned by origin; third-party storage is also partitioned by the embedding site.
- **Networking:** real HTTP/1.1 through Hyper. HTTPS and DNS are still to come.

The binary can fetch a page from a local HTTP server, parse and lay it out, paint the result and write it as a PNG. It does not yet run pages in a window, and it does not run JavaScript in that path.

We measure the parsers and JavaScript engine against standard test suites. The current published results are 654/1513 (43.2%) for the Web Platform Tests parser harness and 148/326 (45.4%) for a Test262 smoke subset. Layout does not have a published WPT score yet. We would rather leave a number out than present an estimate as a measurement.

## Design choices

**Safe Rust.** The engine crates are written without `unsafe`. An audit in December 2026 found no `unsafe` in `crates/*/src`; that is a dated audit result, not a promise that no issue could exist. Keeping unsafe code out of the engines removes some common memory-safety failures by construction.

**No borrowed engines.** We use other projects as references and test oracles, including for differential testing, but we do not ship their parser, layout or JavaScript engines. Ordinary libraries, such as Hyper for HTTP, are of course used where they are the right tool.

**Privacy by default.** Spiral is not designed to send telemetry or browsing history to a vendor. Storage partitioning is meant to stop third-party storage from becoming a cross-site identifier. If we add features that send data anywhere, that needs to be visible and justified.

**Agents under human control.** The planned agent model is deliberately narrower than "give the agent a browser profile". An agent would get specific permissions for specific origins and actions. Irreversible steps would need approval tied to the exact action proposed. Network sends would be recorded in an append-only ledger. We also have a separate design for an adviser that can explain or warn about a page, but cannot approve actions or act on its own. Neither feature should be treated as available today.

**Measure first.** Some bets did not survive measurement. For example, our pre-registered test of a shared-memory browser design failed its performance gate, so per-site process isolation remains the default direction for untrusted content. We keep those results in `PLAN.md` and the ADRs because they affect what we build next.

## Try it

You need Rust. The version is pinned in `rust-toolchain.toml`.

```bash
git clone https://github.com/Foundry-7/spiral-browser.git
cd spiral-browser

cargo build
cargo test --workspace

# Render the built-in demo frame:
cargo run -p spiral-browser -- --hello

# Or render a page served locally on port 8123:
# python3 -m http.server 8123
cargo run -p spiral-browser

just check
```

The second command fetches `http://127.0.0.1:8123/`, renders it and writes `target/m1-03-slice.png`, assuming a server is already running there.

## Limitations

The important ones are worth stating directly:

- There is no windowed browser yet. The current binary is a headless rendering path.
- It speaks HTTP/1.1. HTTPS and real DNS are not finished.
- JavaScript is not executed by the binary's page-rendering path yet.
- The OS sandbox does not apply restrictions yet.
- Capability types exist in `spiral-context`, but they are not runtime enforcement. Do not rely on them as a security boundary.

[`PLAN.md`](PLAN.md) gives the phase plan, and [`docs/architecture.md`](docs/architecture.md) describes the current code in more detail.

## Contributing and security

Contributions are welcome, especially fixes backed by a failing test or a harness result. See [`CONTRIBUTING.md`](CONTRIBUTING.md).

If you find a security problem, please use the private reporting process in [`SECURITY.md`](SECURITY.md) rather than opening a public issue.

Spiral is released under the Mozilla Public License 2.0. See [`LICENSE`](LICENSE).
