# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [Unreleased]

### Changed
- **The owner works from the GitHub app.** `scripts/wave.sh sweep` reviews open PRs that have no verdict and merges those labelled `owner:approved`, and `scripts/sweep-timer.sh` runs it hourly with no agent involved, so the owner needs no terminal. A missing `vendor:` label is read from the commits' model credit, for any known maker. It keeps the usage caps, never fixes code and skips drafts and forks.
- **Reviews follow risk (ADR 0029 amendment).** `scripts/wave.sh` sends critical PRs to Gemini or Claude first and says so when only a cheap model reviewed one. The review bot can block a critical PR but no longer pass it, and passes nothing without a `vendor:` label. Claude Code now finds the repository's skills through `.claude/skills`.

### Fixed
- **Malformed HTML no longer crashes the parser (M3-43).** `<p =x>`, a table cell or row opened inside another (`<table><td><td>`), and some stray end tags each ended the renderer. They now parse as the HTML standard says, and content in table cells stays in its cell. WPT parser score: 654 to 693 of 1513.
- **Documentation matches the code again (2026-12-22).** `README.md`, `SECURITY.md`, `docs/architecture.md`, `AGENTS.md`, `gates/M3.md` and `STATE.md` described the browser before HTTPS, the window, renderer processes and the sandbox. They now also say plainly that the default command-line mode is not sandboxed. The provider-support decision moves from the duplicated number 0037 to 0040.
- **Headings and paragraphs stack (M3-40).** Blocks directly inside `body` were placed side by side, and the page title was drawn in the page. `html` and `body` are now blocks, and elements HTML never displays, such as `head`, `style` and `script`, are hidden.
- **Page text no longer overlaps (M3-39).** Text was drawn about 1.7 times wider than the space laid out for it, and long paragraphs were drawn as one line running off the page. Text now takes the width layout gives it and wraps, and inherited font sizes apply.
- **Page text is legible (M3-38).** The software renderer read the bitmap font sideways, so every letter on a page was turned and cut off. Letters are now upright and complete.
- **Renderers no longer see the whole profile (M3-34).** Renderer processes could read and write the profile directory, including browsing history. They now get only `<profile>/renderer/`; an existing `hsts.txt` moves there.
- **Windows renderer scratch directories (M3-34).** Parallel shells in one process shared a scratch directory name, so one renderer's teardown could delete another's live directory and make its spawn fail. Scratch now lives under each host's own runtime directory, as on Unix.
- **Download safety (M3-21).** Downloads never overwrite an existing file (a taken name gets a ` (1)` suffix; placed with an atomic hard-link move, falling back to check-then-rename on filesystems without hard links), no longer default to the working directory (`--downloads-dir`, else `~/Downloads`, else refused), clean up their partial file on any failure, and prefix Windows device names. User downloads now follow the same network policy as user navigation; agent-driven downloads stay egress-confined and ledgered.
- **Stuck `.part` after landing (M3-28).** When a download's hard link into place succeeds but removing its `.part` file fails, the file has landed, so the download is now recorded `Complete` at the path actually written (the stuck `.part` is logged) instead of `Failed` pointing at a path never written. Regression tests cover the interrupted-transfer, numbered agent-download ledger and stuck-`.part` behaviour.
- **Winlaunch CI timeout (M3-15).** The `winlaunch_spawn` integration tests deterministically timed out on GitHub `windows-latest` (helper never signalled readiness within 120s; native Windows passed in ~3s). Trace evidence pinpointed the best-effort traverse grant on the drive root (`grant_acl(C:\)` stalls ~90s+ on CI runners); `ancestors_of` now stops before the root, which is Everyone-traversable by default. The parent now surfaces helper stderr on spawn timeout, the tests enable helper tracing and serialise spawns. `test-windows` passes in CI with this fix (all 4 winlaunch tests ok).

### Added
- **Page JavaScript runs in the renderer (M3-24, ADR 0041).** Classic `<script>` elements (inline and same-origin external, fetched through the renderer's brokered client) execute in Vortex against the live DOM in document order, with lookup, text/attribute mutation, element creation/insertion, `DOMContentLoaded`/`load`, and timers (brought across from PR #110). Mutations re-run layout and paint, so the presented frame is the scripted page. Inline/external/eval decisions honour the document CSP from M3-22; a `script-src 'none'` page presents its original pixels. Module scripts, cross-origin script URLs, and parser-timed execution are deferred to M3-45.
- **`spiral-prose` skill.** Edits public writing (README, CONTRIBUTING, SECURITY, release notes, website copy) with the MIT-licensed humanizer method, in AU English, without changing numbers, limits or claims.
- **Renderer networking through a browser socket broker (M3-34, ADR 0039).** Renderers no longer resolve names or open connections. The browser checks that the tab has a navigation in flight, resolves, applies egress policy, dials, and hands the connected socket to the renderer (`spiral-socket-handoff`: `SCM_RIGHTS` on Unix, `WSADuplicateSocketW` on Windows); TLS and HTTP stay in the renderer. Renderer sandboxes now deny network on macOS, Linux and Windows, and loopback pages load on Windows under AppContainer without an exemption. IPC protocol version 4.
- **Local Network Access (M3-34, ADR 0039).** A page may connect to a more private network than its own only with the user's `local-network` or `loopback-network` permission, asked in a prompt over the page, remembered per site and profile, and limited to `https` sites. The browser decides on the site it assigned and the addresses it dialled, never on what the renderer reports. No page script can open such connections yet (M3-24).
- **Confined renderer spawn on all platforms (M3-08, ADR 0037).** `RendererHost` now spawns every renderer through `spawn_confined` — macOS deny-default Seatbelt, the Windows AppContainer supervisor, and a new Linux Landlock/seccomp supervisor binary (`spiral-sandbox-linuxlaunch`: restricts itself, then execs, so no `unsafe` enters the engine crates) — with a per-renderer scratch root, the profile directory as the only other writable root, and no network access (M3-34: the browser's socket broker makes every connection); a refused spawn is an error, never an unconfined fallback. `tests/renderer_host_confined.rs` proves the real renderer navigates and persists HSTS under confinement per platform and that a probe spawned by the same profile cannot write outside its roots or exec another program; `confined_renderer` now also runs on Linux. This closes wave I-3.
- **Security-policy suite on the navigation path (M3-22, wave I-3).** Renderer fetches now run under a per-document `SecurityContext`: a navigation context first (HSTS upgrades per hop from the per-profile persisted store, recording from `https` responses), then a document context merged from response security headers and `<meta>` CSP/Referrer-Policy installed for subsequent fetches — mixed-content and CSP refusals fire before dialling. The HSTS store persists beside the profile history (`hsts.txt`, wall-clock expiry snapshot/restore in `spiral-network::policy`) and is preloaded by spawned renderers via a `--profile-dir` spawn argument; ephemeral profiles stay in-memory. Inline-script/eval CSP verdicts remain M3-24 (no script execution path yet).
- **Agent trust derived from the page, and an MCP client token (M3-20, ADR 0036).** `McpBridge` no longer carries the fixed trust it was built with: it keeps only the operator's enrolled-origin list and re-derives trust per tool call from the session page (the redirect-final origin governs when redirects settle, so an enrolled origin's open redirector landing on an unenrolled page derives `Untrusted`; unknown, opaque and unparseable origins fail closed). The trust actually used is recorded in each ledger entry's outcome (`complete:trust=<tier>`), and a held operator approval refuses to spend after the page navigates to an unenrolled origin. The loopback Streamable HTTP transport now mints a per-launch 256-bit bearer token at startup (printed once to the operator's stderr, never logged or ledgered) and refuses missing/wrong credentials with 401 before any MCP handling; stdio is unchanged. The trust×mode policy matrix is unchanged.
- **Product feature map and fork decisions (ADR 0035).** `docs/product-feature-map.md` inventories the full post-M3 browser (daily-driver spine, credentials/passkeys, site controls, accessibility/DevTools, agent surfaces, shipping, mobile), honestly tagged ticketed/partial/candidate/ADR-gated; `PLAN.md` points at it. Owner direction recorded 2026-12-21: extensions as a capability-granted subset spike, account-free sync (encrypted backup → device pairing → self-host), Android spike before any iOS work (ADR-only), and OS keychain plus an encrypted vault for credentials. Auto-update — Gate M3's unticketed exit criterion — is now ticketed as M3-31. No M4 work is claimed; per ADR 0033 it waits for Gate M3.
- **Renderer deny-default Seatbelt profile (M3-25, ADR 0034).** The `renderer()` confinement preset now renders a measured `(deny default)` Seatbelt profile on macOS — exec of the literal program only, no fork, scratch-only read/write, the one named IPC unix socket, and the loader/runtime allows traced with `sandbox-exec` + Sandbox logs — instead of M2-13's allow-default blocklist, which left every user file readable. Helper profiles (`ConfinementProfile::new()`) keep the allow-default rendering unchanged, as do the Linux and Windows applicators. `tests/confined_renderer.rs` proves confinement by running a real program under `spawn_confined` (outside reads/writes, TCP and fork+exec fail; scratch and IPC succeed). `sandbox-exec` is retained over `sandbox_init` FFI pending a designated helper-crate task; the failure mode stays fail-closed.
- **Renderer process renders (M3-19 slice 1, wave I-2).** IPC protocol v3 adds `RendererToBrowser::Frame` (finished RGBA pixels with per-type size/dimension caps and exact-length validation in `spiral-core`); `spiral-renderer` now runs the fetch → filter → parse → layout → paint pipeline in its own process and returns the frame plus final URL/title, instead of echoing navigations with an empty title. The windowed shell still renders in-process until slices 2–3 route its navigations through `RendererHost`.
- **Shell routes navigation through the renderer (M3-19 slice 2).** `ShellApp::navigate_to` classifies every URL: fixtures and `about:` stay shared-trusted in-process; everything else goes to that site's renderer process via `RendererHost` on a worker thread, so fetches no longer block the event loop — the shell polls (`about_to_wait`/redraw), validates the returned RGBA frame, presents it, and records history from the renderer's reported URL/title. `classify_url` now treats `spiral-fixture://` as shared-trusted.
- **In-process network path removed from the shell (M3-19 slice 3).** `window.rs` no longer constructs a network client, resolves DNS, or navigates its own `PageSession` to network URLs — that session now serves trusted surfaces (fixtures, `about:`) only. Find-in-page for remote pages runs over IPC against the renderer's DOM (`FindText`/`FindAdvance`/`FindClear` → `FindResult`), history and downloads use renderer-reported URLs, and the shell's `RendererHost` lives on a persistent worker thread (transports are runtime-bound, so per-navigation runtimes broke renderer reuse).
- **Dispatcher hardening + Spiral-voiced bot (M3-18).** Headless opencode launches strip the desktop app's leaked `OPENCODE_CONFIG` (which killed the V1 CLI), the review prompt forbids probing global config outside the worktree, and `agent.sh review` retries once with a strict in-worktree reminder when a verdict is missing (each attempt spend-logged) — the DeepSeek derailments of 2026-12-20. The review bot's prompt and comment template are revoiced to Spiral's ethos (`Spiral review` heading, `Bottom line:` decision line, measured-evidence language) with all verdict/marker/label contracts unchanged; the sibling site repo receives the same revoicing.
- **GitHub App review bot (M3-17, ADR 0029).** `spiral-bot` replaces subscription-CLI review dispatch as the primary reviewer: `pr-review.yml` runs a read-only agent (base-checkout prompt, no token/shell) over a head-pinned context bundle including the claiming task file, posts one structured review comment, maps verdicts to `review:*` labels, and posts the required `review/cross-vendor` status when the routed reviewer maker (DeepSeek V4.1 Flash default, Ember 1.1 for `vendor:deepseek` PRs, one OpenRouter key) differs from the author's. Sensitive-file PRs skip automation to human review; a companion workflow labels merge conflicts. Secrets live in the `pr-review` environment (ADR 0029).
- **Tiered CI (M3-16).** `scripts/ci-tier.sh` classifies each diff and the `changes` job in `ci.yml` exposes it as declared outputs: docs-only diffs run audits only, script-only diffs run audits plus the node script suites, Rust diffs run the full gate, and the platform jobs run their full test suite only for platform-relevant paths (targeted `cargo check` otherwise). Every job still always reports under its existing name, so required-check contexts never go missing; unclassifiable diffs fail toward full.
- **Contributor gate (M3-14, ADR 0027).** Outside PRs now pass deterministic intake before review: size labels, an evidence contract parsed from the PR template (surface proof rows, visual evidence, AI-assistance disclosure), a `contributor-intake` commit status, trust-boundary routing to human review, and an anti-slop ratchet (`scripts/audit-contributor-ratchet.mjs`, `just ratchet`) that fails only on new low-evidence findings over the base. Maintainer PRs on the internal task loop are exempt and unchanged.

### Changed
- **The doc-drift audit checks docs against the code (2026-12-22).** `scripts/audit-doc-drift.sh` now also fails on duplicate, unindexed or missing decision records, gate rows that disagree with their tasks, crates missing from the docs, sentences that call finished work pending, scores that differ from the latest gate row, `unsafe` in an unlisted crate, and `STATE.md` falling more than a wave behind. A task PR may correct any line the audit names.
- **Brandmark adopted from spiralbrowser.com.** The README header and the `--hello` startup logo now use the website's flat spiral mark + "Spiral" wordmark (owner sign-off 2026-12-19) instead of the blue-gold gradient lockup: SVG masters and light/dark PNG lockups under `resources/brand/`, selected on GitHub via `prefers-color-scheme`; a square transparent PNG of the mark replaces `resources/icons/logo.png` for the in-app frame. The old 842 KB photographic PNG is retired.
- **Accept classifier compound entries (M3-28).** `scripts/audit-doc-drift.sh` now splits compound `accept:` entries on shell operators (`&&`, `||`, `;`, `|`) and classes an entry specific only if some segment is specific; value-taking nextest flags (`--retries`, `--profile`, `--test-threads`, `-P`) no longer mistake their values for test-name filters, and bare `just test-fast` is a generic gate.
- **Integration-first process (ADR 0033, design audit 2026-12-21).** Phase exits are enforced through `gates/M<n>.md` (M2 waived to M3-24/M3-06); `audit-doc-drift.sh` now fails `todo`/`claimed` tasks with only generic `accept:` entries or no `## Reachability` section, claimed work whose previous phase gate is open, and retired claims in README/SECURITY. Leftovers must be tasks; `Cargo.lock` and `CHANGELOG.md` are always in scope so security behaviour is never shipped as data to stay inside `owns:`. The M3 backlog is re-sequenced behind integration waves (new tasks M3-19, M3-20, M3-22…M3-27; M3-03…M3-13 rewritten with behavioural acceptance).
- **Local Qwen Tier-0 removed; Strata context packets (2026-12-20).** The LiteRT-LM Qwen4 Tier-0 worker is removed from live routing docs and `bin/spiral-dispatch-local.sh` is deleted: on the owner's 16 GB dev machine it needed a raised GPU wired limit, sat at a measured memory cliff (decode collapse to SSD re-reads near the cap), and wedged after dispatch timeouts. Sessions may instead use `scripts/strata-context.sh` (or the Strata MCP tools) for advisory hybrid-retrieval packets with citations; SSOT files and audit scripts remain authoritative and the wrapper falls back to the SSOT list when Strata is unavailable. Live Ember 1.1 → DeepSeek V4.1 Flash → GLM 5.3 Flash routing is unchanged.
- **OpenRouter model order (2026-12-17, PR #14).** Dispatcher opencode tiers move to OpenRouter in owner order Ember 1.1 > DeepSeek V4.1 Flash > GLM 5.3 Flash (toolchain: Ember standard/review/heavy, DeepSeek light/docs; wave.sh fallback chain adds GLM), with muse = meta maker mapping. OpenRouter is pay-as-you-go: Go-subscription headroom no longer gates the opencode harness (unknown fails closed for `--agent auto`; named runs warn and proceed).
- **Wave update (2026-12-17, PR #12).** M0-05 marked done after the PR #11 auto-merge and green `main` run 49917797384; dispatcher adopted, with the live-dispatch owner setup item (standalone opencode login) recorded in STATE.
- **Wave update (2026-12-17, PR #10).** M0-06 marked done after the PR #9 auto-merge and green `main` run 49821790731; round-3 review nits folded (ADR 0009 file-to-task pairing, scoped per-file provenance checks across all four authorised tasks, sequencing note).
- **Differentiator audit (2026-12-17, PR #9).** Research-backed focused plan: three pillars (agent-safe browsing with egress ledger; hybrid shared-everything memory engine; gated engine policy filtering, default-OFF), ADR 0008 bet dispositions, ADR 0009 Miton salvage grant, audit report under docs/research/, and 17 reissued M2 tasks (M2-02…M2-18) replacing the archived June packet queue.
- **Wave update (2026-12-16, PR #8).** M0-01…M0-03 marked done after the PR #7 auto-merge and green `main` run 49803316768; doc-drift pass over live docs and crate doc comments; drift audit gains a relative-links check; tasks M0-05 (orchestrator adoption) and M1-04 (audit strengthening) added.
- **M0 consolidation (2026-12-16, PR #7).** Repository transferred to the `Foundry-7` org. Agent process consolidated onto the Last Light task loop (`AGENTS.md` + `STATE.md` + `PLAN.md` + `tasks/`); the June 2026 ledger/tracker/rules/bot apparatus is archived under `archive/2026-06-pre-consolidation/`. CI rewritten for the self-hosted `spiral-macos` runner on `main` (the old workflow targeted a nonexistent `master` branch and never ran). `Cargo.lock` now tracked (and updated); toolchain pinned via `rust-toolchain.toml`; `publish = false` workspace-wide; `cargo-deny` config migrated (advisories/bans/licenses/sources all pass); verified-unused dependencies removed (hickory 0.25 line, hyper stack in the stub client, ravif/webp/zune-jpeg, rustls-pemfile) to return with real code in M1-03. Two clippy fixes for cargo 1.100.

### Added
- **Public-facing doc overhaul (2026-06-18).** All eight public-facing root docs — `README.md`, `CODEX.md`, `PLAN.md`, `ROADMAP.md`, `ARCHITECTURE.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md` — received full rewrites. The rewrites:
  - Add a unified brand voice (Gyre, Vortex, Fmt, Filter, Context) throughout.
  - Add explicit project vision, goals, non-goals, and core principles.
  - De-duplicate the eight docs: `README.md` is the front door; `CODEX.md` is the LLM cheatsheet; `PLAN.md` is the strategic plan; `ROADMAP.md` is the one-page phase index; `ARCHITECTURE.md` is the design canon.
  - Document the engine brand identity, the 20-crate workspace structure, the IPC protocol, the render pipeline, the capability-typed context, and the security model in one place.
- **GitHub Actions: 11-job CI pipeline (2026-06-18).** Added `tool-coverage` and `nightly-clippy` jobs to `.github/workflows/ci.yml`. The R5 audit enforcement contract is now uniformly enforced across local (`just verify-rules`) and CI. (Claimed at the time; the workflow targeted a nonexistent `master` branch and never ran — see `STATE.md`.)
- **No-code-agentic workflow refactor (R1–R8, 2026-06-18).** Six-packet refactor of the agent-driven workflow contract:
  - **R1** — Global `~/.config/opencode/AGENTS.md` rewrite (Spiral-specific content stripped into the project tree).
  - **R2** — Project `AGENTS.md` rewrite with the `## Workflow Discipline (Compulsory)` section and `MUST` directive verbs.
  - **R3** — Five rule files self-stand with `MUST` / `MUST NOT` / `MUST RUN` gates.
  - **R4** — Role contracts (`docs/agents/*.md`) cross-reference the rule files.
  - **R5** — `audit-orphan-exports.sh --tool-coverage` and `audit-doc-drift.sh check_stale_rules` enforce the R1–R4 contract.
  - **R6** — Stale crate reference sweep in `docs/agents/architect.md`.
  - **R7** — `tool-coverage` and `nightly-clippy` CI jobs.
  - **R8** — Plan §4 acceptance verified; all 8 items ticked.

### Changed
- **`AGENTS.md`** rewritten per R2. Adds the `## Workflow Discipline (Compulsory)` section with `MUST` directive verbs and the workflow tools table.
- **`bin/spiral-context.sh`** extended with `--quick` and `--rules-check` flags.
- **`bin/spiral-pr.sh`** new entry point for the PR workflow (replaces manual `gh pr create` invocations).
- **`justfile`** split `verify` into `verify-fast` (pre-commit) and `verify-rules` (pre-merge / nightly).

---

## [0.0.0] - 2026-06-16

The bootstrap release. Documentation-only; no public-API changes. Establishes the SSOT hierarchy that all future releases will follow. **Post-bootstrap follow-on packets** (1.6.1, 1.6.3, 1.6.4) shipped later the same day and will appear in the next tagged release.

Full release notes: [`docs/releases/0.0.0-bootstrap.md`](archive/2026-06-pre-consolidation/docs/releases/0.0.0-bootstrap.md).

### Added
- **Phase 1.5 — SSOT Restructure (2026-06-16).** New canonical documents and a Group → Phase → Step → Packet vocabulary. The time-based Month / Sprint / Chunk / Item vocabulary is retired.
  - `docs/implementation_tracker.md` (SSOT for status).
  - `docs/active_context.md` (live state).
  - `docs/progress_ledger.md` (append-only change log).
  - `docs/glossary.md` (engine brand names).
  - `docs/decisions/` (ADRs).
  - `docs/agents/` (role contracts).
  - `docs/architecture/` (per-subsystem stubs).
  - `docs/plans/` (multi-step refactor plans).
- **Phase 0 — Foundation.** 20-crate workspace, IPC shell, hello-world render.
- **Phase 1 Step 1.6 — Vortex GC rewrite (2026-06-15).** Mark-sweep GC for Vortex, replacing the refcount-based cycle detector. Packets 1.6.1 (smoke test), 1.6.3 (mark phase), 1.6.4 (Filter runtime), 1.6.5 (sweep phase).
- **Phase 1 Step 1.2 — Vortex tree-walking interpreter (2026-06-14).** Lexer, parser, AST, tree-walking interpreter, console.log, basic expressions.
- **Phase 1 Step 1.1 — Workspace bootstrap (2026-06-12).** 20-crate workspace, Cargo.toml, CI pipeline.
- **Phase 0 Step 0.4 — Multi-process architecture (2026-06-11).** Browser process, per-tab renderer, network process, GPU process. IPC over Unix domain sockets and named pipes.
- **Phase 0 Step 0.3 — Browser chrome (2026-06-10).** Zen-style sidebar tabs, floating URL bar, single-accent-colour theming.
- **Phase 0 Step 0.2 — Hello-world render (2026-06-09).** Vello + wgpu pipeline, "Hello, World!" output.
- **Phase 0 Step 0.1 — Workspace skeleton (2026-06-08).** Cargo.toml, 20-crate skeleton, CI pipeline.
- **Foundation documents:** `README.md`, `LICENSE`, `CHANGELOG.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`.
- **Multi-model agent definitions** under `~/.config/opencode/agents/`: architect, implementer, reviewer, tester.
- **GitHub CI:** 11-job pipeline (fmt, clippy, test, build, audit, deny, secrets, wiring, tool-coverage, doc-drift, nightly-clippy) across Linux, macOS, Windows. Clippy runs with `-D warnings`. (Claimed then; never ran — the workflow targeted a nonexistent `master` branch. See `STATE.md`.)

### Removed
- **`spiral-html` retired (2026-06-15).** All HTML parsing is in `spiral-fmt` (Fmt). The pre-rename `spiral-html` crate was removed from the workspace.
- **`spiral-layout` → `spiral-gyre` (2026-06-15).** Renamed for the Gyre brand. ADRs 0003 and 0006 document the rename.
- **`spiral-js` → `spiral-vortex` (2026-06-15).** Renamed for the Vortex brand. ADRs 0002 and 0003 document the rename.
- **`html5ever` / `markup5ever` / `tendril` not vendored (2026-06-15).** All HTML parsing is from-spec in `spiral-fmt`.
- **`cssparser` / `selectors` not vendored (2026-06-15).** All CSS parsing is from-spec in `spiral-fmt`.
- **`boa_engine` removed from workspace deps.** `taffy` was never added.

---

## How to read this file

- **Versions are semantic.** Major versions signal a shipped product milestone. Minor versions signal a new user-facing capability. Patch versions signal bug fixes and non-breaking changes.
- **The `[Unreleased]` section** is the canonical "what just landed" feed. Every PR adds a bullet here; the next tagged release moves the bullet into a dated version section.
- **ADRs are the canonical "why" record.** A bullet in the changelog that says "we did X" should have a corresponding ADR in `docs/decisions/` that says "we chose X because Y."
- **The append-only ledger** ([`docs/progress_ledger.md`](archive/2026-06-pre-consolidation/docs/progress_ledger.md), archived December 2026) has the per-packet detail that this changelog summarises.

---

## Earlier history

Pre-bootstrap development (2026-06-08 through 2026-06-15) is documented in the archived `docs/progress_ledger.md` entries (`archive/2026-06-pre-consolidation/docs/progress_ledger.md`). The bootstrap release is the first version that is publicly tagged.
