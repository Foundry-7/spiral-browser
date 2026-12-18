# Spiral Browser

![Spiral Browser Logo](resources/icons/logo.png)

> **A fully independent web browser, built from scratch in Rust.**
> Not based on Chromium. Not based on WebKit. Not based on Gecko.
> Every engine we ship carries the Spiral brand.

---

## What is Spiral?

The modern web runs on three browser engines — Blink (Chromium), WebKit (Safari), Gecko (Firefox). The result is a monoculture: shared vulnerabilities, shared standards drift, shared design assumptions. A serious bug in one is a serious bug in all.

**Spiral exists to be a fourth engine, written from scratch in safe Rust, with no vendored browser-engine code anywhere in the tree.**

The bet is straightforward: building a from-scratch browser in 2026 is feasible, the engineering work is tractable, and the result is a system that the people who depend on it can actually inspect. We are not building a faster Chromium. We are building a different thing entirely.

### Goals

- **Engine independence.** No `html5ever`, no Servo layout, no Blink, no WebKit, no Gecko, no Boa/V8 in shipped engine code. Every parser, layout engine, and JavaScript engine that touches a web page is written by us in Spiral-native Rust; mature upstreams serve only as test *oracles*.
- **Memory safety end-to-end.** Engine code is safe Rust: the 2026-12-16 audit found zero `unsafe` in `crates/*/src`, and keeping it that way is a standing rule (`AGENTS.md` §6).
- **From-spec implementations.** Our HTML5 parser follows the WHATWG HTML Living Standard section-by-section. Our CSS parser follows CSS Syntax Level 3. Layout follows the CSS Display and Box Model specifications. Comments in the code cite the spec section.
- **Deterministic agent safety, honestly scoped.** The differentiator is browser-enforced capability grants for agent actions (Pillar 1 below, landing with M2-18). The branded capability types in `spiral-context` are internal discipline only — per ADR 0008 they are *not* a security boundary and are never marketed as one; no runtime enforcement exists yet.
- **A working browser, eventually.** Spiral is a real product, not a research project. M1 delivered measured parsers and the vertical slice (fetch → parse → layout → paint); M2 deepens the engines by measured WPT/Test262 failures; M3 ships the windowed browser. See `PLAN.md`.
- **Open source, MPL-2.0.** All code is published. Decisions are ADRs in `docs/decisions/`. Live progress is `STATE.md` plus the `tasks/` queue and their Result sections.

### Non-goals

- **Not a Chromium competitor on performance.** A from-scratch engine will not match V8 in 2026. The aim is *correctness* and *independence*, not benchmark leadership.
- **Not a drop-in Chrome replacement.** Sites that depend on Chrome-only Web Platform features will not work. We track the standards, not the implementation shortcuts.
- **Not an autonomous-agent browser.** The human drives. Agents act on the web only inside browser-enforced grants with human approval bound to the exact parameters at irreversible steps (Pillar 1, planned); an advisory copilot (ADR 0013) may warn, explain, and propose, but never permits, blocks, or acts on the user's behalf.
- **Not a proprietary codebase.** Everything is public from day one. There is no private fork.

### Ethos

From [`PLAN.md`](PLAN.md) — values in order, judged by measurements, not adjectives:

1. **Independent and principled.** Own the engine. Mature upstreams are test oracles, never runtime dependencies in shipped engine code. A slower browser you can inspect beats a faster browser you cannot.
2. **Private by default.** No telemetry, no phone-home, no lookups that leak browsing history. Storage is origin-partitioned and ephemeral by default (`spiral-storage` keys third-party storage by embedding top-level site as well as origin). When agents act (Pillar 1), every egress is ledgered in the browser process.
3. **Minimum memory and maximum speed — measured.** Budgets become gates only when a harness exists, and kill criteria are pre-registered before the work they gate (see the M2-17 programme, ADR 0011).
4. **Web-compliant and useful, in that order.** Standards-first, spec section cited in code. If the spec is ambiguous, we file an issue rather than quietly diverging.

### The three pillars

Everything not listed here — sandboxed isolation, workers, Wasm, media, auto-update, fuzzing — is table stakes to *reach*, necessary and never marketed as novel. The pillars are the differentiators (ADR 0008), and their status is stated plainly:

1. **Agent-safe browsing (planned, M2-18).** Browser-enforced capability grants per task (origin × action × data-class × spend/export caps), human approval bound to exact parameters at irreversible commits only, and an append-only, tamper-evident egress ledger. Deterministic, never critic-model-based: the claim will be the bound ("actions outside grant X cannot execute; every egress is ledgered"), never prevention of prompt injection. Nothing in `spiral-context` enforces anything today.
2. **Shared-everything memory engine, hybrid (measured; default changed).** One process with per-origin contexts over one origin-tagged heap was the bet. The pre-registered M2-17 measurement programme (ADR 0011) **failed** its slope gate (1.0003× against a 1.5× kill criterion) and killed hard per-origin budgets (accounting residual 28.82% against a 20% kill), so per-site process isolation remains the architecture default for untrusted content and budgets are soft only. The checkpoint/restore spike passed scoped to the string/shape tier, with product commitment a NO-GO.
3. **Engine policy filtering — default-OFF until gated.** "Worst offenders only", enforced engine-side, fail-closed to untransformed fetch for SRI-pinned, CSP-hashed, and Signed-Exchange content. Today the network rule engine runs on the slice fetch path, but no byte transform is wired and cosmetic filtering is unwired; the feature stays default-OFF behind the audit's conformance/breakage gate. It is a known technique (uBlock on Firefox, Brave's adblock-rust are prior art), not a novelty claim.

A related direction, recorded in ADR 0013 (spike-gated as M2-19): an **advisory copilot** — deterministic facts plus a classifier in-binary, with an on-device model voice where the OS provides one. The human drives; the adviser warns, explains, and proposes and holds no authority at any tier. Model output is untrusted input, never a permission boundary.

Two working rules cut across all of the above: **per-task completeness** — a `pub` symbol is not done when it compiles, but when a consumer outside its crate uses it (`audit-orphan-exports.sh` enforces this); and **the brand belongs to the engine** — a new engine gets a name, a wire protocol does not.

---

## The Spiral brand identity

Three engines in the Spiral stack bear the brand. Each is fully in-house Rust.

| Brand | Crate | One-liner | Replaces |
|-------|-------|-----------|----------|
| **Gyre** | `spiral-gyre` | Layout — block, inline, flex, grid, floats/BFC, and positioning (M2-07), behind the completing cascade (M2-08); no WPT layout-harness number yet | Taffy, Servo layout |
| **Vortex** | `spiral-vortex` | JavaScript — lexer, parser, AST, tree-walking interpreter plus the M2-06 bytecode VM (subset compiler, whole-unit tree-walker fallback) | V8, JSC, SpiderMonkey |
| **Fmt** *(the "Forge")* | `spiral-fmt` | From-spec HTML5 + CSS Syntax Level 3 parsers | html5ever, cssparser |

Two more are in design and partial shipping:

| Brand | Crate | One-liner |
|-------|-------|-----------|
| **Filter** | `spiral-filter` | Engine policy (Pillar 3): network rules run on the default slice fetch path today; cosmetic rules and any byte transform are unwired, and the feature stays default-OFF until its conformance/breakage gate passes | uBlock-class blockers, adblock-rust |
| **Context** | `spiral-context` | Branded capability types (`Context<'brand, Mode>`, `CapabilitySet<'brand>`) and per-origin identity — internal discipline only, no runtime enforcement (ADR 0008); Pillar 1 grants land separately in M2-18 | — |

Everything else (`spiral-core`, `spiral-ipc`, `spiral-dom`, `spiral-render`, `spiral-paint`, `spiral-network`, `spiral-net`, `spiral-crypto`, `spiral-imagedecoder`, `spiral-sandbox`, `spiral-storage`, `spiral-ui`, `spiral-theme`, `spiral-browser`, the frozen `spiral-css` shim) is plumbing. It wires the engines together. The brand belongs to the engine, not the wire.

The full canonical mapping is archived at [`archive/2026-06-pre-consolidation/docs/glossary.md`](archive/2026-06-pre-consolidation/docs/glossary.md); live status is [`STATE.md`](STATE.md).

---

## Status

**Pre-alpha engine, not yet a usable browser.** Verified position at the M2-09 merge (the storage suite, PR #55; [`STATE.md`](STATE.md) is the live record, updated per wave):

- **Fmt** — from-spec HTML/CSS parsers over a strict subset of the WHATWG insertion modes. Measured WPT parser baseline **654/1513 (43.2%)**, recorded in M1-01.
- **Vortex** — tree-walking interpreter plus the M2-06 bytecode VM (subset compiler with whole-unit fallback). Measured Test262 smoke **148/326 (45.4%)**, refreshed at M2-05. Vortex is a library today; the binary does not invoke it yet.
- **Gyre** — block, inline, flex, grid, float, and positioning layout (M2-07) with the M2-08 cascade: origins, layers, inheritance, `var()` and `calc()`. No WPT layout/cascade-harness number yet — no compliance claim is made for layout.
- **Storage** — `spiral-storage` (M2-09): Local/Session Storage and IndexedDB/OPFS subsets, origin-partitioned with third-party partitioning by embedding top-level site, under unified per-partition quotas.
- **Networking** — real hyper HTTP/1.1 exchanges (https and real DNS pending M2-10); the binary's default path is the M1-03 vertical slice, fetch → filter → parse → layout → paint → PNG, loopback-proven.

Honest gaps, stated rather than smoothed over: `spiral-sandbox` applies nothing yet, `spiral-context` capabilities enforce nothing at runtime, rendering is a software PNG path with a 5×7 bitmap font, and there is no windowed shell (M3). The 2026-12-16 audit counted zero `unsafe` in `crates/*/src` (a dated audit, not a timeless claim); the workspace is 20 crates, `spiral-storage` included.

The repository moved to the `Foundry-7` org in December 2026 and CI runs on GitHub-hosted runners (free for public repositories; migrated from the self-hosted `spiral-macos` runner on 2026-12-18). The previous agent-workflow apparatus (progress ledger, implementation tracker, `.spiral/rules/`, bot workflows) is archived under [`archive/2026-06-pre-consolidation/`](archive/2026-06-pre-consolidation/); the live process is `AGENTS.md` + `STATE.md` + `tasks/`.

---

## Quickstart

```bash
# Clone
git clone https://github.com/Foundry-7/spiral-browser.git
cd spiral-browser

# Environment + repo invariants (Rust is pinned by rust-toolchain.toml)
bash scripts/doctor.sh

# Build all 20 crates
cargo build

# Run the full test suite
cargo test --workspace

# Lint
cargo clippy --workspace -- -D warnings

# Format check
cargo fmt --all -- --check
```

The canonical gate is `just check` (fmt + clippy + test + build + audits), the same commands CI runs on GitHub-hosted runners. See `AGENTS.md` for the task loop.

Detailed build instructions: [`BUILD.md`](archive/2026-06-pre-consolidation/root/BUILD.md).
Test strategy and conventions: [`TESTING.md`](archive/2026-06-pre-consolidation/root/TESTING.md).
Common errors: [`ERRORS.md`](archive/2026-06-pre-consolidation/root/ERRORS.md).

---

## Architecture at a glance

Target shape (PLAN.md): fetch -> Filter policy -> Fmt parse -> DOM/CSSOM -> Gyre layout -> Paint display list -> Render. Per-origin contexts share the Vortex heap and engine state; untrusted content gets process isolation.

Today ([`docs/architecture.md`](docs/architecture.md) has the full, honest map): the parsers, a layout engine covering block/inline/flex/grid/float/positioning, the storage suite, and Vortex (tree-walker plus bytecode VM) exist as libraries; networking performs real hyper HTTP/1.1 exchanges (https/DNS pending); Vortex is not yet invoked by the binary; and rendering is a software PNG path with a bitmap font. The binary's default path is the M1-03 vertical slice (fetch → filter → parse → layout → paint → PNG); `--hello` retains the Phase 1 frame.

Current architecture (what exists today, including known stubs): [`docs/architecture.md`](docs/architecture.md). Strategy, ethos, and pillars: [`PLAN.md`](PLAN.md).

The 20-crate workspace is described in [`docs/architecture.md`](docs/architecture.md) and [`PLAN.md`](PLAN.md).

---

## Workflow

Work follows the Last Light task loop: pick a task in `tasks/`, claim it with a `task/<id>` branch and draft PR, work in a worktree touching only the task's `owns:` paths, and land it when every `accept:` command passes and a different-maker model has posted the `review/cross-vendor` status. `STATE.md` is the only live status doc and is edited by the orchestrator once per wave. Full contract: [`AGENTS.md`](AGENTS.md).

| Command | What it runs | When |
|---------|-------------|------|
| `bash scripts/doctor.sh` | Environment checks (toolchain, system git, repo invariants). Fails with fix commands. | **Session start.** |
| `just check` | `cargo fmt --check` + clippy `-D warnings` + `cargo test --workspace` + `cargo build --workspace` + audits (orphan-exports, tool-coverage, doc-drift). | **Before claiming a task done.** |
| `just test-fast <crate> [pattern]` | One crate's tests, no full-workspace build. | Mid-task iteration. |
| `./scripts/audit-orphan-exports.sh` | Confirms capitalised `pub` items in each `lib.rs` are named by a consumer outside its home crate (scope limits tracked in M1-04). | Part of `just check`. |
| `./scripts/audit-doc-drift.sh` | Checks the live SSOT invariants (AGENTS size, task frontmatter, org URL, no tracked `node_modules`, relative-link resolution). | Part of `just check`. |

CI runs on GitHub-hosted standard runners (free for public repositories): required jobs `check` (macOS) and `deny` (Linux), plus the `review/cross-vendor` status posted by a different-maker reviewer (branch protection requires all three), and informational `test-linux` and `test-windows` platform jobs. The workflow is at [`.github/workflows/ci.yml`](.github/workflows/ci.yml); a weekly scheduled workflow (`.github/workflows/scheduled.yml`) re-runs the compliance harnesses and `cargo deny`. CodeQL code scanning and secret scanning/push protection are enabled.

---

## Project documents

### Front door

| Document | Purpose |
|----------|---------|
| [`README.md`](README.md) | This file. Project vision, status, quickstart, brand identity. |
| [`PLAN.md`](PLAN.md) | Strategy: ethos, the three pillars, phases, and measurement gates. |
| [`STATE.md`](STATE.md) | Live status: verified, in flight, next. The only status doc. |
| [`AGENTS.md`](AGENTS.md) | The single instruction file for every agent harness, plus the task loop. |
| [`tasks/`](tasks/) | The task queue (one file per task, with `owns:`/`accept:`). |
| [`docs/architecture.md`](docs/architecture.md) | What exists today, crate by crate, including known stubs. |
| [`docs/decisions/`](docs/decisions/) | New ADRs (pre-consolidation ADRs are archived, see its README). |
| [`CHANGELOG.md`](CHANGELOG.md) | Release history. |
| [`SECURITY.md`](SECURITY.md) | Vulnerability disclosure policy and supported versions. |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | How to land a task (superseded in details by `AGENTS.md` where they disagree). |
| [`LICENSE`](LICENSE) | MPL-2.0 licence terms. |

Everything from the June 2026 process (ledger, tracker, rules, agent contracts, research, innovations backlog, gap analysis, old root docs) is preserved under [`archive/2026-06-pre-consolidation/`](archive/2026-06-pre-consolidation/) for traceability. It is not live state.

---

## Contributing

Read [`AGENTS.md`](AGENTS.md) for the task loop. The short version: claim a task with a `task/<id>` branch and draft PR, work in a worktree, run `just check`, and land only with every `accept:` command passing and a cross-vendor review posted. CI runs the same commands on GitHub-hosted runners.

If you are an AI agent landing work, start with [`AGENTS.md`](AGENTS.md), then [`STATE.md`](STATE.md), then `bash scripts/doctor.sh`.

---

## Security

Read [`SECURITY.md`](SECURITY.md) for the supported versions and the disclosure process. Security issues go to the private channels listed there, **not** to GitHub issues.

---

## License

MPL-2.0. See [`LICENSE`](LICENSE).
