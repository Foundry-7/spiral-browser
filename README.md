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

- **Engine independence.** No `html5ever`, no `Servo`, no Blink, no WebKit, no Gecko. Every parser, layout engine, and JavaScript engine that touches a web page is written by us in Spiral-native Rust.
- **Memory safety end-to-end.** The render path is 100% safe Rust. The only `unsafe` in the tree is in audited dependencies and in FFI shims with narrow surface area.
- **From-spec implementations.** Our HTML5 parser follows the WHATWG HTML Living Standard section-by-section. Our CSS parser follows the CSS Syntax Level 3 module. Our layout engine is the CSS Display + Box Model specs. Comments in the code cite the spec section.
- **Capability-typed page context.** Every cross-origin or sensitive operation is gated by a compile-time-checked capability. A page cannot reach the network unless it holds a `Network` capability. This is the *Filter* and *Context* work — research-grade in 2026, but the design is end-state.
- **A working browser, eventually.** Spiral is a real product, not a research project. The Phase 1 line delivers a browser that can render HTML+CSS and run trivial JavaScript. The Phase 2 line delivers DOM depth. The Phase 5 line delivers the capability-typed runtime. The Phase 9 line ships the production browser.
- **Open source, MPL-2.0.** All code is published. All decisions are ADRs. All progress is in the public ledger.

### Non-goals

- **Not a Chromium competitor on performance.** A from-scratch engine will not match V8 in 2026. The aim is *correctness* and *independence*, not benchmark leadership.
- **Private by default.** No telemetry, no phone-home, no Safe-Browsing lookups that leak browsing history. The capability types are the enforcement mechanism, not a settings page.
- **Not a drop-in Chrome replacement.** Sites that depend on Chrome-only Web Platform features will not work. We track the standards, not the implementation shortcuts.
- **Not a proprietary codebase.** Everything is public from day one. There is no private fork.

### Core principles

1. **Independence over performance.** A slower browser you can inspect beats a faster browser you cannot.
2. **From-spec over upstream.** If the spec says so, we do what the spec says. If the spec is ambiguous, we file an issue.
3. **Memory safety as architecture, not patch.** No `unsafe` in the engines. No `unsafe` in the parser. `unsafe` only at the FFI boundary, and every `unsafe` block has a safety comment.
4. **Per-packet completeness.** A `pub` symbol is not done when it compiles; it is done when an external consumer uses it. The `audit-orphan-exports.sh` gate enforces this.
5. **The brand belongs to the engine.** A new engine gets a name. A wire protocol does not.

---

## The Spiral brand identity

Three engines in the Spiral stack bear the brand. Each is fully in-house Rust.

| Brand | Crate | One-liner | Replaces |
|-------|-------|-----------|----------|
| **Gyre** | `spiral-gyre` | Layout — box model and block layout today; flex/grid are planned packets | Taffy, Servo layout |
| **Vortex** | `spiral-vortex` | JavaScript — lexer, parser, AST, tree-walking interpreter, GC; bytecode VM is planned | V8, JSC, SpiderMonkey |
| **Fmt** *(the "Forge")* | `spiral-fmt` | From-spec HTML5 + CSS Syntax Level 3 parsers | html5ever, cssparser |

Two more are in design and partial shipping:

| Brand | Crate | One-liner |
|-------|-------|-----------|
| **Filter** | `spiral-filter` | Compile-time HTML/CSS policy. Decides at parse time whether a request or selector is allowed. |
| **Context** | `spiral-context` | Capability-typed page context. `Context<'brand, Mode>`, `CapabilitySet<'brand>`. The "Bet 1" runtime. |

Everything else (`spiral-core`, `spiral-ipc`, `spiral-dom`, `spiral-render`, `spiral-paint`, `spiral-gpu`, `spiral-network`, `spiral-net`, `spiral-crypto`, `spiral-imagedecoder`, `spiral-sandbox`, `spiral-ui`, `spiral-theme`, `spiral-browser`, the deprecated `spiral-css` shim) is plumbing. It wires the engines together. The brand belongs to the engine, not the wire.

The full canonical mapping is archived at [`archive/2026-06-pre-consolidation/docs/glossary.md`](archive/2026-06-pre-consolidation/docs/glossary.md); live status is [`STATE.md`](STATE.md).

---

## Status

**Pre-alpha research engine, not yet a usable browser.** As of the December 2026 consolidation: the Fmt HTML/CSS parsers are the most substantial crates (a strict subset of the WHATWG insertion modes, no WPT score yet); Vortex is a tree-walking interpreter with a small builtin set; Gyre does box-model/block layout only; networking is a stub that returns an empty 200 without dialling; and the binary still renders a hardcoded hello-world frame. None of this is wired into an end-to-end fetch → parse → layout → paint path yet — that is the M1 work in [`STATE.md`](STATE.md).

The repository moved to the `Foundry-7` org in December 2026 and CI now runs on the owner's self-hosted `spiral-macos` runner (the same fleet pattern as Last Light and Miton). The previous agent-workflow apparatus (progress ledger, implementation tracker, `.spiral/rules/`, bot workflows) is archived under [`archive/2026-06-pre-consolidation/`](archive/2026-06-pre-consolidation/); the live process is `AGENTS.md` + `STATE.md` + `tasks/`.

---

## Quickstart

```bash
# Clone
git clone https://github.com/Foundry-7/spiral-browser.git
cd spiral-browser

# Build all 20 crates
cargo build

# Run the full test suite
cargo test --workspace

# Lint
cargo clippy --workspace -- -D warnings

# Format check
cargo fmt --all -- --check
```

The canonical gate is `just check` (fmt + clippy + test + build + audits), the same commands CI runs on the `spiral-macos` runner. See `AGENTS.md` for the task loop.

Detailed build instructions: [`BUILD.md`](BUILD.md).
Test strategy and conventions: [`TESTING.md`](TESTING.md).
Common errors: [`ERRORS.md`](ERRORS.md).

---

## Architecture at a glance

Spiral uses a multi-process architecture with separate processes for browsing, rendering, networking, and GPU operations. Each renderer is isolated per-tab for security.

```
┌──────────────────────────────────────────────────────────┐
│                    Browser Process                        │
│  ┌─────────┐ ┌──────────┐ ┌──────────┐ ┌──────────────┐ │
│  │ Tab Mgr │ │ IPC Rtr  │ │ UI Chrome│ │ Config Mgr   │ │
│  └─────────┘ └──────────┘ └──────────┘ └──────────────┘ │
├──────────────────────────────────────────────────────────┤
│                     IPC Layer                            │
│  Unix Domain Sockets (Linux/macOS) · Named Pipes (Win)   │
│  bincode length-prefixed framing · tokio async runtime   │
├────────┬────────┬────────────┬──────────────────────────┤
│Render-1│Render-2│  Network   │         GPU              │
│ (Tab1) │ (Tab2) │  Process   │       Process            │
│  Fmt   │  Fmt   │   HTTP/1.1 │     wgpu Device/Queue    │
│  Gyre  │  Gyre  │   HTTP/2   │     Vello Renderer       │
│  Vortex│  Vortex│   DNS/TLS  │     Texture Management   │
│  Paint │  Paint │   Cookies  │     Swap Chain           │
└────────┴────────┴────────────┴──────────────────────────┘
```

The renderer pipeline:

```
Network Response (HTML bytes)
    → Fmt (HTML tokeniser + tree builder) → DOM
    → Fmt (CSS parser) → Stylesheet
    → Style Resolution → Computed Styles
    → Gyre (layout) → Layout Tree
    → Paint (display list construction) → Display List
    → Render (Vello + wgpu) → GPU texture → screen
```

Current architecture (what exists today, including known stubs): [`docs/architecture.md`](docs/architecture.md). Strategy and bets: [`PLAN.md`](PLAN.md).

The 20-crate workspace is described in [`docs/architecture.md`](docs/architecture.md) and [`PLAN.md`](PLAN.md).

---

## Workflow

Work follows the Last Light task loop: pick a task in `tasks/`, claim it with a `task/<id>` branch and draft PR, work in a worktree touching only the task's `owns:` paths, and land it when every `accept:` command passes and a different-maker model has posted the `review/cross-vendor` status. `STATE.md` is the only live status doc and is edited by the orchestrator once per wave. Full contract: [`AGENTS.md`](AGENTS.md).

| Command | What it runs | When |
|---------|-------------|------|
| `bash scripts/doctor.sh` | Environment checks (toolchain, system git, repo invariants). Fails with fix commands. | **Session start.** |
| `just check` | `cargo fmt --check` + clippy `-D warnings` + `cargo test --workspace` + `cargo build --workspace` + both audits. | **Before claiming a task done.** |
| `just test-fast <crate> [pattern]` | One crate's tests, no full-workspace build. | Mid-task iteration. |
| `./scripts/audit-orphan-exports.sh` | Confirms every `pub` symbol is named by a consumer outside its home crate. | Part of `just check`. |
| `./scripts/audit-doc-drift.sh` | Checks the live SSOT invariants (AGENTS size, task frontmatter, org URL, no tracked `node_modules`). | Part of `just check`. |

CI runs two jobs (`check`, `deny`) on the owner's self-hosted `spiral-macos` runner — the same fleet pattern as Last Light (`ll-macos`) and Miton (`miton-macos`). The workflow is at [`.github/workflows/ci.yml`](.github/workflows/ci.yml) and never runs on fork PRs.

---

## Project documents

### Front door

| Document | Purpose |
|----------|---------|
| [`README.md`](README.md) | This file. Project vision, status, quickstart, brand identity. |
| [`PLAN.md`](PLAN.md) | Strategy: ethos, the four bets, phases, and measurement gates. |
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

Read [`AGENTS.md`](AGENTS.md) for the task loop. The short version: claim a task with a `task/<id>` branch and draft PR, work in a worktree, run `just check`, and land only with every `accept:` command passing and a cross-vendor review posted. CI runs the same commands on `spiral-macos`.

If you are an AI agent landing work, start with [`AGENTS.md`](AGENTS.md), then [`STATE.md`](STATE.md), then `bash scripts/doctor.sh`.

---

## Security

Read [`SECURITY.md`](SECURITY.md) for the supported versions and the disclosure process. Security issues go to the private channels listed there, **not** to GitHub issues.

---

## License

MPL-2.0. See [`LICENSE`](LICENSE).
