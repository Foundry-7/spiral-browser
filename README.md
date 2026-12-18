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
- **Capability-typed page context (planned enforcement).** The goal: every cross-origin or sensitive operation gated by a compile-time-checked capability, so a page cannot reach the network without one. Today these are types only with no runtime enforcement (see `docs/architecture.md`) — this is the *Filter* and *Context* work, research-grade in 2026, with the design as end-state.
- **A working browser, eventually.** Spiral is a real product, not a research project. M1 delivers measured parsers and a vertical slice (fetch → parse → layout → paint); M2 deepens the engines by measured WPT/Test262 failures; M3 ships the windowed browser. See `PLAN.md`.
- **Open source, MPL-2.0.** All code is published. Decisions are ADRs in `docs/decisions/`. Live progress is `STATE.md` plus the `tasks/` queue and their Result sections.

### Non-goals

- **Not a Chromium competitor on performance.** A from-scratch engine will not match V8 in 2026. The aim is *correctness* and *independence*, not benchmark leadership.
- **Private by default.** No telemetry, no phone-home, no Safe-Browsing lookups that leak browsing history. The capability types are the enforcement mechanism, not a settings page.
- **Not a drop-in Chrome replacement.** Sites that depend on Chrome-only Web Platform features will not work. We track the standards, not the implementation shortcuts.
- **Not a proprietary codebase.** Everything is public from day one. There is no private fork.

### Core principles

1. **Independence over performance.** A slower browser you can inspect beats a faster browser you cannot.
2. **From-spec over upstream.** If the spec says so, we do what the spec says. If the spec is ambiguous, we file an issue.
3. **Memory safety as architecture, not patch.** No `unsafe` in the engines. No `unsafe` in the parser. `unsafe` only at the FFI boundary, and every `unsafe` block has a safety comment.
4. **Per-task completeness.** A `pub` symbol is not done when it compiles; it is done when an external consumer uses it. The `audit-orphan-exports.sh` gate enforces this.
5. **The brand belongs to the engine.** A new engine gets a name. A wire protocol does not.

---

## The Spiral brand identity

Three engines in the Spiral stack bear the brand. Each is fully in-house Rust.

| Brand | Crate | One-liner | Replaces |
|-------|-------|-----------|----------|
| **Gyre** | `spiral-gyre` | Layout — box model and block layout today; flex/grid are planned tasks | Taffy, Servo layout |
| **Vortex** | `spiral-vortex` | JavaScript — lexer, parser, AST, tree-walking interpreter, GC; bytecode VM is planned | V8, JSC, SpiderMonkey |
| **Fmt** *(the "Forge")* | `spiral-fmt` | From-spec HTML5 + CSS Syntax Level 3 parsers | html5ever, cssparser |

Two more are in design and partial shipping:

| Brand | Crate | One-liner |
|-------|-------|-----------|
| **Filter** | `spiral-filter` | Planned compile-time HTML/CSS policy: decide at parse time whether a request or selector is allowed. Today a rule engine not yet in the document path. |
| **Context** | `spiral-context` | Planned capability-typed page context (`Context<'brand, Mode>`, `CapabilitySet<'brand>`) — the "Bet 1" runtime-to-be. Today: branded types only, nothing enforces them. |

Everything else (`spiral-core`, `spiral-ipc`, `spiral-dom`, `spiral-render`, `spiral-paint`, `spiral-network`, `spiral-net`, `spiral-crypto`, `spiral-imagedecoder`, `spiral-sandbox`, `spiral-ui`, `spiral-theme`, `spiral-browser`, the deprecated `spiral-css` shim) is plumbing. It wires the engines together. The brand belongs to the engine, not the wire.

The full canonical mapping is archived at [`archive/2026-06-pre-consolidation/docs/glossary.md`](archive/2026-06-pre-consolidation/docs/glossary.md); live status is [`STATE.md`](STATE.md).

---

## Status

**Pre-alpha research engine, not yet a usable browser.** As of the December 2026 consolidation: the Fmt HTML/CSS parsers are the most substantial crates (a strict subset of the WHATWG insertion modes; measured WPT baseline 43.2% in M1-01); Vortex is a tree-walking interpreter plus a bytecode VM for a core subset (M2-06; measured Test262 smoke baseline 45.4% at M2-05); Gyre does block, inline, flex, grid, float and positioning layout (M2-07) with a completing CSS cascade (M2-08); networking performs real hyper HTTP/1.1 exchanges; and the binary's default path is the M1-03 vertical slice. The end-to-end fetch → parse → layout → paint path now exists (loopback-proven) — see [`STATE.md`](STATE.md).

The repository moved to the `Foundry-7` org in December 2026 and CI runs on GitHub-hosted runners (free for public repositories; migrated from the self-hosted `spiral-macos` runner on 2026-12-18). The previous agent-workflow apparatus (progress ledger, implementation tracker, `.spiral/rules/`, bot workflows) is archived under [`archive/2026-06-pre-consolidation/`](archive/2026-06-pre-consolidation/); the live process is `AGENTS.md` + `STATE.md` + `tasks/`.

---

## Quickstart

```bash
# Clone
git clone https://github.com/Foundry-7/spiral-browser.git
cd spiral-browser

# Build all 19 crates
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

Today (docs/architecture.md has the full, honest map): the parsers and a block-only layout engine exist as libraries, networking performs real hyper HTTP/1.1 exchanges (https/DNS pending), Vortex is a tree-walking interpreter not yet invoked by the binary, and rendering is a software PNG path with a bitmap font. The binary's default path is the M1-03 vertical slice (fetch → filter → parse → layout → paint → PNG); `--hello` retains the Phase 1 frame.

Current architecture (what exists today, including known stubs): [`docs/architecture.md`](docs/architecture.md). Strategy and bets: [`PLAN.md`](PLAN.md).

The 19-crate workspace is described in [`docs/architecture.md`](docs/architecture.md) and [`PLAN.md`](PLAN.md).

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

CI runs on GitHub-hosted standard runners (free for public repositories): required jobs `check` (macOS) and `deny` (Linux), plus informational `test-linux` and `test-windows` platform jobs. The workflow is at [`.github/workflows/ci.yml`](.github/workflows/ci.yml); a weekly scheduled workflow (`.github/workflows/scheduled.yml`) re-runs the compliance harnesses and `cargo deny`. CodeQL code scanning and secret scanning/push protection are enabled.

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
