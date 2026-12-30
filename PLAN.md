# PLAN — Spiral Browser

Strategy only. Live status is `STATE.md`; work items are `tasks/`;
current reality is `docs/architecture.md`; evidence for this plan is
`docs/research/2026-12-differentiator-audit.md` (ADR 0008 records the
decision). Pre-consolidation strategy docs are archived under
`archive/2026-06-pre-consolidation/`.

## Ethos

Spiral is a principled, independent browser engine in safe Rust, built
because the web should not depend on three engines owned by three
companies. The brand promise is *smart and clever*: decisions are
judged by whether they are better than the incumbent answer, not
merely different from it — and by measurements, not adjectives.

Values, in order:

1. **Independent and principled.** Own the engine. Mature upstreams
   (html5ever, Servo components, Taffy, Boa, V8) are test *oracles*,
   never runtime dependencies in shipped engine code.
2. **Private by default.** No telemetry, no phone-home. Partitioned,
   ephemeral-by-default storage. Agent egress is ledgered (Pillar 1).
3. **Minimum memory and maximum speed — measured.** Budgets become
   gates only when a harness exists; kill criteria are pre-registered
   (audit §8) before the work they gate.
4. **Web-compliant and useful, in that order.** Standards-first,
   spec section cited in code. Staged honestly: measured parsers,
   then a vertical slice, then engine depth, then a windowed browser.

## The three pillars (the differentiators)

Everything not listed here is table stakes to reach (sandboxed
isolation, workers/service workers, Wasm, JIT-class JS, media/WebRTC
eventually, auto-update, fuzzing, CVE process) — necessary, never
marketed as novel.

1. **Agent-safe browsing.** Browser-enforced capability grants per
   task (origin × action × data-class × spend/export caps), human
   approval bound to exact parameters at irreversible commits only,
   and an append-only, tamper-evident egress ledger enforced in the
   browser process. Deterministic, not critic-model-based: every
   probabilistic defense measured to date collapses to 71–99% attack
   success under adaptive attackers. Claim the bound ("actions
   outside grant X cannot execute; every egress is ledgered"), never
   prevention. Gate: adaptive ASR, utility, approval counts, and
   ledger completeness per audit §5/§8.
2. **Shared-everything memory engine (hybrid).** One process with N
   per-origin typed contexts sharing one origin-tagged heap and
   per-origin GC for trusted/local/agent workspaces; isolated
   processes remain the default for arbitrary untrusted web content.
   Page-exact per-origin accounting feeds soft budgets and
   degradation. This is the one genuinely novel engine combination
   found (no shipped browser equivalent, Dec 2026) — and it lives or
   dies by the 1.5× marginal-tab slope gate (audit §8); the proven
   fallback is Ladybird-style per-site processes.
3. **Engine policy filtering — default-OFF until gated.** "Worst
   offenders only" enforced engine-side with no extension API in the
   way, fail-closed to untransformed fetch for SRI-pinned,
   CSP-hashed, and Signed-Exchange content. No wired byte transform
   exists today (network blocking + unwired cosmetic only), so the
   feature ships default-OFF behind the audit §10 gate (Corpus-A
   conformance 100% pass-or-fail-closed, breakage panel vs the
   network-only baseline); a default-on claim is scoped to passing
   that gate. Known technique (uBlock-on-Firefox, Brave's
   adblock-rust are prior art).

## Bet status (June 2026 bets, as revised by ADR 0008)

| Bet | Status |
|---|---|
| 1 Shared-everything | **Kept, hybridised** (Pillar 2). Capability types are internal discipline, never a security boundary or marketing claim. |
| 2 JIT-optional bytecode-first | **Demoted to posture.** Bytecode+feedback foundation, then a Cranelift baseline-JIT spike with differential fuzzing. JIT go/no-go is a measured gate (p95 long tasks + profile shape), not ideology. Ladybird's Oct 2026 JIT is the calibration. |
| 3 Parse-time filter | **Kept, reframed and gated** (Pillar 3): default-OFF until the §10 conformance/breakage gate passes; fail-closed correctness requirements the June plan lacked. |
| 4 Persistent renderer | **Spike only.** Checkpoint/restore benchmark gate (restore p50 ≤500 ms, write ≤2× heap) before any product commitment; freeze/discard/bfcache-style retention is the baseline lifecycle. |

## Phases and exit metrics

No dates are promised. Targets are set from baselines (M1), never
invented in planning docs — the June 2026 documents contained
invented targets with no harness capable of measuring them.

Exit criteria are enforced, not advisory (ADR 0033): each phase's
criteria live as a checklist in `gates/M<n>.md`, and no M<n+1> task
may be claimed until that gate is `passed` or `waived` by an ADR that
names the task inheriting each unmet criterion. M2 is waived
(`gates/M2.md`): JS-driven pages → M3-24, Speedometer → M3-06.

- **M0 — Foundation (complete; live dispatcher proof on M1-01).** Org
  move, CI green on `main` (then self-hosted; GitHub-hosted since
  2026-12-18), process consolidated, M0-05
  agent dispatcher adopted; live end-to-end proof landed with
  M1-01 (PR #16; see `STATE.md`).
  _Exit: dispatcher runs a wave end-to-end (dispatch → cross-vendor
  review → auto-merge) without hand-holding._
- **M1 — Measurement + vertical slice.** WPT parser baseline,
  Test262 smoke baseline, bench baselines; then one honest
  end-to-end path (real fetch → filter → parse → layout → paint →
  PNG) from the binary.
  _Exit: baselines recorded in `STATE.md`; slice renders a fetched
  fixture page; measurement corpus for the Pillar 2 gates exists (M2-17); the Pillar 1 evaluation harness is owned by M2-18._
- **M2 — Engine depth, ordered by measured failures.**
  URL/IDNA single-owner parser, `<template>`/DOM IDL, JS language
  completion, bytecode VM, flex/grid/inline layout, cascade
  completion, storage suite, networking completion, security-policy
  suite, text/i18n with Dec-2026 crate pins, hybrid sandbox/process
  isolation, tiled rendering. Spike gates: Cranelift baseline JIT,
  Wasm embed decision (Wasmtime-behind-trait vs wasmi), Bet-1
  slope/accounting measurement, Bet-4 checkpoint benchmark — each
  decided by its pre-registered metric and recorded in an ADR.
  Includes M2-01 (crate consolidation) as sequencing context. Pillar 1 lands via M2-18 (the `spiral-agent` crate) in the same phase.
  _Exit: WPT/Test262 trajectories climbing from baseline with no
  regressions; JS-driven pages render; Speedometer baseline recorded
  against Ladybird/Chrome references on the same machine._
- **M3 — Windowed browser.** `winit` shell (macOS first, screenshot
  gate on the GitHub-hosted macOS runner), real browsing plumbing (history,
  downloads, find-in-page); then integration waves before more
  platform surface (ADR 0033): the shell renders through sandboxed
  per-site renderers (M3-19, M3-25, M3-08), navigation applies the
  security-policy suite (M3-22), agent trust comes from the page
  (M3-20, M3-27), page JavaScript runs (M3-24) and measurement closes
  (M3-06); then workers/service workers, media stack evaluation,
  WebDriver support.
  _Exit: a windowed alpha rendering a named corpus of real sites,
  with their own styles, images and fonts, with a published pass
  rate; a person can scroll, resize, click links and go back;
  sandboxed, auto-updated._

## Product feature map (M4+)

`docs/product-feature-map.md` is the full user-facing inventory
beyond the M3 queue above: daily-driver spine (profiles, settings,
bookmarks, tabs/sessions, reader/print, spellcheck, import),
credentials and passkeys, permission/site controls, accessibility
and minimal DevTools, agent settings/grants/ledger surfaces, and
shipping (installers, default browser). The four shaping forks —
extensions (subset spike), account-free sync, mobile (Android
spike first; iOS ADR-only), and the credential store (OS keychain
plus encrypted vault) — are recorded in ADR 0035, with per-fork
implementation ADRs still required before any task is claimed.
Gate M3 passed on 2026-12-31 (`gates/M3.md`), so M4 tickets are open:
`gates/M4.md`, `gates/M5.md` and `gates/M6.md` hold the platform rows. The
2026-12-31 plans file M4-01..M4-51 (media/motion/typography, HTML/DOM
application platform, modern CSS, workers/storage, Intl/Temporal/ES2026,
HTTP/3/fetch streams, accessibility tree, conformance dashboard and the
M4-38..M4-46 desktop spine), M5-01..M5-26 (Web Animations/View Transitions,
HDR/CSS Color HDR, WebCodecs/MSE, WebGPU evaluation, MathML, PWA, WebAudio,
WebTransport, WebAssembly/JSPI, accessibility bridge, WebAuthn/FedCM/
Payments, DevTools/WebDriver, extension/sync/Android/PDF spikes, CSS `if()`)
and M6-01..M6-07 (WebRTC/WebXR/device APIs/WebNN/HTML-in-Canvas/grid lanes/
next-gen codecs evaluation). M5 tasks wait on Gate M4 and M6 tasks on Gate
M5 (ADR 0033). Auto-update, the one Gate M3 exit criterion the map found
unticketed, is ticketed as M3-31.

## Decision gates (explicit, dated by phase not calendar)

_This list summarizes audit §8, which is normative._

- **JIT go/no-go** (end of M2-06): profile data decides; baseline
  Cranelift spike (M2-15) only on a go.
- **Wasm engine** (M2-16): GC/exceptions required at launch ⇒ embed
  Wasmtime behind a trait; MVP-only ⇒ wasmi interim. Own engine only
  after a shared bytecode DSL exists.
- **Bet 1 slope gate** (M2-17): <1.5× marginal-tab win ⇒ per-site
  process fallback becomes the architecture; accounting residual
  >20% ⇒ hard budgets dropped permanently.
- **Bet 4 spike** (M2-17): restore/write gates ⇒ ship or abandon
  checkpointing; no third outcome.
- **Filter pillar gate** (M2): default stays OFF until Corpus-A
  conformance passes 100% (pass-or-fail-closed) and the breakage
  panel clears its thresholds (audit §10); failure keeps it opt-in.
- **Agent pillar thresholds** (M2-18): adaptive ASR, utility,
  approval-count and ledger-completeness limits in audit §5/§8 are
  normative; any trigger stops the pillar claim.
- **Bet 1 speed gate** (M2-17): >5% Speedometer regression from
  tagging/barriers kills the design (page-header-only tagging at
  >2% already fails the speed budget).
- **Media/DRM** (M3): MSE/ClearKey before any Widevine conversation;
  Widevine requires a legal/trust ADR — default is no.
- **Provider support breadth** (ADR 0040): supported models are
  those reachable through the three shipped adapter shapes
  (Anthropic Messages; OpenAI-compatible endpoints, including
  Ollama; on-device voices); a models.dev listing never implies
  support. New shapes need a spike, harness measurement, and an
  ADR first.
- **Adviser claim language** (ADR 0038): prevent/block/stop verbs
  belong to deterministic gates at their measured bounds; the
  adviser warns and cites. Pattern-family detection claims
  (e.g. MFA fatigue) need a corpus gate per family before they
  may be stated as capabilities.

## Measurement rules

No compliance, performance, memory, or security claim enters
`STATE.md`, `README.md`, or an ADR without a harness that produced
it, with method and date attached. Vendor numbers (including ours,
once we have them) are labelled vendor numbers. Every phase exit
above is a number recorded in `STATE.md`, not an adjective.

## Repository shape

Custom engines are the product: Fmt (parsers), Vortex (JS), Gyre
(layout), Filter (policy), Context (capabilities). Everything else is
plumbing and should stay boring and small. New crates are created
only when a task's acceptance requires them (`spiral-storage` in
M2-09; `spiral-media` not before M3). If a plumbing crate grows, it
must justify itself against the betrayal test: does this decision
make Spiral more Chromium-shaped, or more itself?
