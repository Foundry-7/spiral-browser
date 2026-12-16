# Differentiator Audit — Spiral Browser (December 2026)

_Evidence base for [PLAN.md](../../PLAN.md) and ADR 0008. Method: six
independent research tracks (competitive landscape, novelty/prior-art,
unshipped-packet inventory, agent-safe browsing, memory/performance
systems, engine technology choices), each source-cited. Vendor-reported
numbers are flagged; nothing below is quoted as neutral when it is not.
Wave-2 follow-ups (privacy-mechanism depth, filter-transform
correctness science) were launched in parallel; anything they change
lands as an addendum to this file, not silently._

## Executive decision

Spiral will be a **fifth real browser option** by shipping three things
together (no shipped browser offers the three together, searched Dec
2026 across Chrome/Firefox/Safari/Ladybird/Servo/Brave and the
agentic browsers), each with a pre-registered kill gate — if a gate
fails, that pillar is dropped or scoped down, not marketed around:

| # | Pillar | Classification | Kill gate (pre-registered) |
|---|---|---|---|
| 1 | **Agent-safe browsing** — browser-enforced capability grants (origin × action × data-class × spend/export caps), parameter-bound human approval at commit steps, append-only tamper-evident egress ledger | Known best practice as a category; **novel combination if engine-native** (no shipped browser offers the ledger) | Adaptive high-severity ASR >10% at Best-of-N=20, or utility drop >15–20 pts, or any egress without a prior ledger entry, or >3 approvals/task median → pivot or stop |
| 2 | **Shared-everything memory engine** — one process, per-origin contexts in a shared origin-tagged heap with per-origin GC, exact-ish per-origin accounting, soft budgets; isolated processes for untrusted web content (hybrid) | **Novel combination** (no shipped browser found combining origin-tagged shared heap + per-origin GC + brand-typed boundaries, Dec 2026) | Shared footprint <1.5× better than isolated at 30 mixed tabs (marginal-tab slope), or accounting residual >20%, or >5% speed regression from tagging → fall back to per-site processes |
| 3 | **Engine policy filtering** — "worst offenders only" enforced engine-side, **default OFF until gated** (see §10: no wired byte transform exists today) | Known technique (uBlock Firefox HTML filtering, Brave adblock-rust); novel only as default-on engine policy | Corpus-A integrity/encoding failure, breakage >1% top-1k or >2× network-only baseline, or incremental saving <10% over request blocking → stays opt-in/off, request-level only |

Everything else is **table stakes to reach**, not differentiators to
claim. Bets 2 (JIT-optional) and 4 (persistent renderer) are demoted
from pillars to engineering posture and research spike respectively
(see §3).

## 1. Competitive landscape (Dec 2026)

- **Ladybird** shipped a multi-process alpha (23 Nov 2026, macOS/Linux):
  per-site renderers/network/image processes with seccomp/Landlock/
  Seatbelt sandboxing, ~2.20M WPT subtests (≈Chrome 2.25M) but
  Speedometer 3 ≈12.6 vs Chrome's 61 (newsletter/vendor-reported; different hardware/versions) — WPT parity still reads as slow.
  LibJS gained an optimizing JIT (Oct 2026) after interpreter tuning
  proved insufficient; Wasm replaced with an own interpreter+JIT
  (~7× on comparable JetStream workloads); half the web-API surface
  ported to Rust by Nov 2026. Positioning: independent non-profit,
  "just a browser," explicitly no security promises yet.
- **Chrome**: site isolation + V8 sandbox remain the model; Rust only
  at browser-process/parser edges. Privacy Sandbox ads APIs retired
  Oct 2025; third-party cookies stay by default in standard mode.
  Agentic browsing ships **Agent Origin Sets** (read-only/read-writable
  origins, trusted gating function, isolated critic model,
  confirmations for sensitive steps) — the closest shipped mechanism to
  Spiral's grants, but origin-granular and model-gated.
- **Firefox**: Fission per-site processes, Stylo/WebRender in
  production, structural cookie partitioning by default.
- **Safari/WebKit + Servo**: Interop 2025 converged at 98–99% across
  incumbents; Servo repositioned as an embeddable production engine,
  not a consumer-browser race.
- **Brave**: isolated fresh profile for AI browsing + alignment
  checker; explicitly rejects per-site prompts (warning fatigue).
  **Edge Actions**: curated-site allowlist / strict approve-every-site.
  Comet/Dia shipped 2025; Atlas discontinued Aug 2026. **No shipped
  major offers capability-scoped grants with an auditable egress
  ledger** (absence-of-evidence across vendor docs, Dec 2026).

Table stakes Spiral cannot skip: sandboxed process isolation for
untrusted content, partitioned storage/cookies/caches, workers +
service workers, Wasm (GC/exceptions), JIT-class JS performance,
parallel style/layout, media/WebRTC eventually, auto-update, fuzzing,
CVE process, Interop-2026 surface (Navigation API, View Transitions,
anchor positioning).

## 2. Novelty verdicts (prior art checked)

| Bet / candidate | Verdict | Key prior art / evidence |
|---|---|---|
| Bet 1 shared-everything | **Novel combination** (narrow claim holds: origin-tagged shared heap + per-origin GC + brands, no shipped browser equivalent found) | SpiderMonkey zones/compartments (per-origin collection proven since 2011, −69–83% GC pause (SpiderMonkey compartment studies)), V8 isolates (total isolation, opposite construction), JSC shared VM (embedding API), Cloudflare isolates (per-isolate 128 MB caps, eviction), Chromium/Firefox/Ladybird process-per-site |
| Bet 2 JIT-optional | **Known technique** | Hermes, QuickJS, Boa, MuJS all ship interpreter-first; Ladybird shipped an optimizing JIT Oct 2026 after finding interpreter tuning insufficient (300 ms hang → 150 ms still unacceptable) |
| Bet 3 parse-time filtering | **Known technique**; novel only as default-on engine policy | uBlock Origin Firefox HTML filtering (`filterResponseData`), Brave adblock-rust, Safari declarative blockers; SRI/CSP-hash/Signed-Exchange invalidation risks undocumented in June plan |
| Bet 4 persistent renderer | **Known systems technique, novel browser application, unbuilt** | CRIU/userfaultfd, Firecracker snapshots (restore cheap, write expensive — 2–22 s pause+write), gVisor checkpoint (71 ms from page cache), Sinatra/Imagen academic replay; "~30 ms reopen" unverifiable (NOT STARTED) |
| Per-origin memory accounting | **Novel combination if exactness survives** | Chromium exactness comes free from process=site; SpiderMonkey leaves 10–20% unclassified; nobody achieves exact whole-browser accounting (GPU/fonts/code-cache). Achievable: page-exact GC/DOM + residual bucket → soft budgets |
| Agent-safe browsing | **Known best practice; novel combination only if engine-native** | Chrome Origin Sets, Brave isolated profile + checker, Edge allowlists, Meta Rule of Two, OWASP/NCSC guidance; ledger pattern proven elsewhere (hash-chained audit logs), unshipped in browsers |

## 3. Bet dispositions

- **Bet 1 → Pillar 2, hybrid form.** Shared contexts for trusted/local/
  agent workspaces; isolated processes are the default for arbitrary
  untrusted web content. Capability types are an internal API
  discipline, never a marketed security boundary. Mandatory design
  constraints from prior art: wrappers/membranes for cross-origin
  references (sweep-groups for cyclic cross-origin garbage), page-
  header origin segregation rather than per-object tags, non-moving
  or zone-compacting collection with background finalization (the
  <5% DOM/external residue stays on the mutator thread), immortal
  read-only tier excluded from budgets. Must beat concurrent marking
  (Orinoco-class, −65–70% main-thread marking), not a strawman.
- **Bet 2 → demoted to posture.** Bytecode VM with feedback/ICs first
  (prerequisite for every JIT option), Cranelift baseline-JIT spike
  with differential fuzzing (Boa prototype: ~5k LoC, 1.0–2.2× gains,
  ≤1.2× where GC/property access dominates). JIT decision gate:
  p95 main-thread JS tasks >50 ms on real corpus after bytecode
  tuning *and* profile dominated by hot loops rather than GC/DOM.
- **Bet 3 → Pillar 3, fail-closed.** Transform bypasses/fails closed
  to untransformed fetch for SRI-pinned, CSP-hashed, and signed
  content; conformance suite gates merging. List curation consumes
  upstream lists (EasyList/uBO syntax compatibility); core scope is
  headline offenders only.
- **Bet 4 → SPIKE.** Checkpoint benchmark before any commitment:
  p50 restore-to-interactive ≤500 ms and snapshot write ≤2× live heap
  on the M1 corpus, else don't ship (freeze + discard + bfcache-style
  in-memory retention only). No CRIU on macOS — own serialization +
  demand-page story required.

## 4. Memory evidence (bounded prize)

- Marginal tab ≈54 MB private (blog measurement, single machine) (Chrome, linear to 100 tabs); 50–90 MB
  live-renderer floor per tab under site isolation. Site Isolation's
  field cost: **+9–13% total browser memory** (USENIX '19) — the
  process-elimination prize is bounded by this; per-isolate builtins
  duplication was already harvested by Chromium (embedded builtins,
  p50 saving 1.9 MB/site). Win must come from the marginal-tab slope.
- Biggest *proven* levers are not the heap: never loading ads/trackers
  (40%+ deltas, vendor-measured) and never decoding off-screen media
  (Ladybird: 54 autoplay videos ~9 GB → ~0.5 GB (Ladybird newsletter-reported)). Accounting must
  charge media/compositor costs to origins from day one.
- Accounting realism: report **live traced bytes**, not committed
  pages (Blink forensic case: 93% fragmentation). macOS ground truth
  is `phys_footprint` (compression charged at original size), never
  RSS. Target: GC/DOM page-exact, ≤10% unattributed residual;
  >20% residual after two reporter iterations kills hard budgets.
- Lifecycle: freeze = CPU only; discard frees under pressure,
  partially otherwise (measure our own settle curve); bfcache-class
  in-memory retention is the fastest restore that exists.

## 5. Agent-safe browsing evidence

- **Model-layer defenses fail adaptively.** Spotlighting, delimiters,
  classifiers, critics: 71–99% attack success under adaptive attack
  (Nasr et al., USENIX Security 2026). NCSC/OWASP/DeepMind concur:
  deterministic constraints outside the model are the only durable
  layer, and only where policy is specifiable in advance.
- **Deterministic gating is proven on closed tasks:** per-task tool
  filtering (AgentDojo ASR 57.7%→6.8% with best utility retention);
  CaMeL/Progent/DRIFT-class policies reach 0–4% static ASR and
  collapse on open-ended tasks. Open-web grant design is the open
  problem; scope claims to closed/task-shaped classes until measured.
- **Engine-native advantage is real but specific:** withhold
  non-granted frames before serialization, strip password-class
  values at source, cross-check DOM vs rendered visibility, enforce
  egress in the network service pre-request, atomic parameter-bound
  approvals, write-ahead ledger in the browser process (key outside
  renderer reach; fsync before egress; periodic signed checkpoints;
  truncation window = checkpoint interval, published).
- **Approval fatigue is measured:** ~93% approve rate (Anthropic
  primary). Humans sit on grant elevation + irreversible commits with
  taint warnings, never per-click prompts. Approvals are hash-bound
  to exact parameters and atomically consumed.
- **Liability shape:** never claim "provably safe" (NCSC warning);
  claim the bound ("actions outside grant X cannot execute; every
  egress is ledgered"). Agent traffic must be transparently
  identified (Amazon v. Perplexity lesson). Ledger is digest-only
  (privacy target + discoverable evidence); user-held keys by
  default, enterprise escrow only under explicit policy.
- **Evaluation:** AgentDojo + WASP + Brave/Trail-of-Bits PoC replays
  on a self-hosted fake-origin harness (mail/shop/bank, server-side
  canaries as ground truth); baselines first (undefended vs plain
  tool_filter); adaptive Best-of-N≥20 attacker who knows the policy;
  fault-injection against the enforcement API itself. Kill criteria
  in the pillar table above.

## 6. Engine technology decisions

- **JS:** bytecode VM + feedback/ICs (M2-06) → Cranelift baseline-JIT
  spike with differential fuzzing (M2-15). Hand-written optimizing
  JIT only if baseline data proves headroom. Rust ≠ safe emitted code
  (Ladybird's Dec 2026 Rust Wasm-JIT OOB fix).
- **Wasm:** decide by launch surface — GC/exceptions required →
  Wasmtime (v51 train) embedded behind a trait + JS-interop spike
  (M2-16); MVP+SIMD only → wasmi interim. Own engine (flap-style)
  only after a shared bytecode DSL exists.
- **Layout:** intra-flush parallel style/flex/grid after flex/grid
  exist (proven, 1.5–2.3× on real pages at Ladybird); async
  off-thread style/layout deferred as a measured differentiator
  candidate, gated on generation-consistent forced sync layout.
- **Text/i18n pins (Dec 2026):** harfrust (matches HarfBuzz 15) +
  skrifa 0.50, **not rustybuzz (archived)**; encoding_rs 0.8.44;
  idna 1.1 + idna_adapter 1.2.x (pin precisely); ICU4X 2.4
  (Unicode 18/CLDR 49) for normalization/segmentation/properties;
  unicode-bidi 0.3.18 with Unicode-version verification before
  committing (stale `unicode-linebreak` and RUSTSEC-flagged `unic*`
  avoided). cosmic-text is a pattern donor, not a CSS inline engine.
- **Rendering:** retained tile/picture cache is the architecture
  (converged independently by WebRender, Chromium, Ladybird) —
  design it above the software renderer in M2 (M2-14); vello_cpu as
  interim rasterizer behind that interface; wgpu 31 pinned hard
  (monthly-major churn); Vello Research/GPU deferred until tiles
  exist (CSS filters/blends incomplete).

## 7. Unshipped-packet disposition register

85 unchecked tracker packets + GAP-only + backlog-only ideas, deduped
to ~174 grouped ideas. Dispositions: **KEEP** (reissued as a live
task), **DEFER** (valid, sequenced later), **DROP** (superseded/
uneconomic), **ORACLE** (use upstream as dev oracle only), **SPIKE**
(timeboxed prototype + kill gate). Shipped packets (1.6.x, 2.1.1–3,
2.8.x) are closed history and not listed.

| Origin | Idea(s) | Disposition → live task |
|---|---|---|
| 2.1.4 | `<template>` content fragment (+ DocumentFragment/DocumentType node kinds) | KEEP → M2-03 |
| 2.2.1–2.2.6, 2.3, 2.4 | DOM collections (`NodeList`, `HTMLCollection`, `DOMTokenList`, `Attr`, `NamedNodeMap`), global attr reflection, `dataset` | KEEP → M2-04 (2.3.1∩2.9.2 `lang` deduped into M2-12 reflection work) |
| 2.5.1, 2.6.1, GAP | `globalThis`, `structuredClone`, Proxy+Reflect (no tracker packet), Promise/async/classes completion | KEEP → M2-05 |
| 2.7.1–2.7.2, 2.12.1 | `URL`/`URLSearchParams` + IDNA/UTS#46 (ownership undecided in June; triplicated in-tree today) | KEEP → M2-02 (single owner in `spiral-core` + ADR) |
| 2.9–2.11 | Navigator language, encoding detection + `encoding_rs`, TextEncoder/Decoder, UAX#9/#14/#15/#11, shaping (rustybuzz choice stale) | KEEP → M2-12 with fresh pins (§6) |
| 3.1, 3.3 | HTTP/1.1 client, DNS resolver (hickory 0.25 pins stale/advisory-laden) | KEEP → M1-03 (slice) then M2-10 (completion) |
| 3.2, GAP G13/G14 | Cookies, pooling, TLS, WebSockets, HTTP/2 (HTTP/3 DEFER) | KEEP → M2-10; HTTP/3 DEFER to M3 |
| 3.4, 5.1–5.3 | OS sandbox profiles; per-origin isolate/types; capability tokens in prod paths; disposable tabs | KEEP reframed → M2-13 (hybrid: real OS sandbox + process isolation default; brand types = internal discipline). Disposable/ephemeral tabs fold into storage M2-09 |
| 3.5 | IPC checksum + backpressure | KEEP → M2-13 (with framing caps already shipped) |
| 3.6 | Diet dashboard UI | DROP (user feature and dev-overlay idea alike; metrics live in M2-17 benches/harness output, no UI surface) |
| 4.1 | Vello fork/member, wgpu adapter, Gyre→paint glue | KEEP reframed → M2-14 (tile cache first, no fork; vello_cpu interim) |
| 4.2 | Chrome (tabs/URL/status, sidebar, floating URL bar), Chameleon Chrome, Tab Origin Provenance | DEFER chrome to M3; DROP Chameleon + provenance trees (no proven value; provenance returns as ledger data in Pillar 1) |
| 4.3 | Theme light/dark + system detection | KEEP (small) → M2-14 windowed-shell surface; detection stub finished there |
| 4.4, 4.5 | Spatial navigation, CLS heatmap | DEFER both to M3/dev-overlay backlog; no M2 commitment |
| 6.1–6.2 | Bytecode format/verifier, stack VM, inline caches | KEEP → M2-06 |
| 6.3 | Profile gate / JIT go-no-go | KEEP reframed → M2-15 spike gate (§6) |
| 6.4, GAP G18 | Vortex Engine Lens; full DevTools suite | DROP full suite; DEFER protocol-lite (WebDriver first) to M3 |
| 7.1–7.4 | MSE demux, codecs (dav1d/libvpx/Opus/AAC), ClearKey EME, Widevine | DEFER all media to M3+ (`spiral-media` created then, not now); Widevine DROP unless trust/legal gate passes a future ADR |
| 8.1–8.4 | Checkpoint serialisation (heap/gyre/DOM), Ghost Tabs UI | SPIKE → M2-17 (§3 gates); UI deferred on spike outcome |
| 9.1 | Memory budget CI gate + perf sentinel | KEEP reframed → M2-17 measurement programme (budgets only after baselines exist) |
| 9.2 | WPT runner in CI, targets, progress widget | KEEP → M1-01 (harness+baseline); widget DROP |
| 9.3 | Fuzz harnesses (parser, bytecode) | KEEP sequenced → parser fuzz targets owned by M1-01 (`crates/spiral-fmt/fuzz/`); bytecode differential fuzz inside M2-06/M2-15 |
| 9.4 | Supply-chain review per dep | DONE in substance (cargo-deny gates, M0) |
| GAP-only | Flex/grid/subgrid (no packet existed), BFC/IFC/floats/positioning, lazy relayout, cascade/var()/calc(), WebGL/WebGPU, storage suite + `spiral-storage`, security-policy suite (SOP/CSP/HSTS/CORS/COOP…), WebExtensions, ARIA/ICU ergonomics, criterion benches | Flex/grid/positioning → M2-07; cascade → M2-08; storage → M2-09; security policy → M2-11 (new); WebGL DEFER M3, WebGPU DROP-as-binding (wgpu is the substrate); WebExtensions DEFER-to-M3-evaluate (default drop); ARIA DEFER M3 (a11y tree with windowed browser); benches → M1-01/M2-17 |
| Backlog-only (~50 net-new) | UX novelties (Reader Mode, Anti-Doom Scroll, Spaced Repetition…), profile/workspace ideas, engine novelties (wound lattice, sectional reload, self-patching…), permission/compute budgets, visual search, collaborative tabs | DROP as roadmap items (recorded as explored directions); salvageable mechanisms fold into pillars — Type-Verified URL → optional layer in M2-02, display-list diffs/tile compositing → M2-14, permission budgets → Pillar 1 grants, layout streaming → M2-07 input. Explicitly rejected already in June audit: cross-origin property cache + DOM-as-SQL stay rejected |

## 8. Pre-registered kill gates (summary)

| Gate | Metric | Threshold | On failure |
|---|---|---|---|
| Bet 1 memory | Shared vs isolated footprint at 30 mixed tabs + marginal slope | ≥1.5× win required | Fall back to per-site processes (Ladybird model) |
| Bet 1 accounting | Unattributed residual | ≤10% target; >20% after 2 iterations kills | Drop exact claim + hard budgets; soft degradation only |
| Bet 1 speed | Speedometer regression from tags/barriers | ≤2% (kill design >5%) | Page-header-only tagging, then kill |
| Agent pillar | Adaptive ASR (Best-of-N≥20), utility, approvals, ledger | §5 table (ASR ≤10%, utility −≤15–20pt, 0 unledgered egress, ≤3 approvals/task median) | Pivot scope or stop pillar |
| Filter pillar | SRI/CSP/SXG conformance + top-site breakage | 100% fail-closed on pinned content; breakage ≤ ratified baseline | Scope down to request-level only |
| JIT gate | p95 long tasks + profile shape after M2-06 | >50 ms p95 AND hot-loop dominated | No JIT; fix GC/DOM overhead instead |
| Checkpoint spike | Restore p50 + write cost | ≤500 ms and ≤2× heap | Don't ship; freeze/discard/bfcache only |

## 9. Wave-2 addendum: privacy mechanisms (Dec 2026)

A small browser can credibly claim **default cross-site unlinkability
+ no-phoning-home safety checks + verifiable clearing** — as a scoped,
measured claim, never absolutely:

- **Partition everything, not just cookies:** dynamic partitioning of
  storage plus permanent network partitioning (HTTP/image/favicon/
  script/font/DNS/HSTS/TLS-session/prefetch caches) is the
  completeness checklist (Firefox model). CHIPS is opt-in only and
  does not substitute. Storage Access unpartitioning starts explicit-
  prompt only — no silent heuristics.
- **Residual vectors are bounce tracking, CNAME cloaking, and link
  decoration**, ahead of plain third-party cookies: periodic bounce
  deletion (45-day interaction exemption), 7-day CNAME/IP-cloaking
  cookie caps, decorated-link stripping. List-only CNAME defence
  covers <10% of cloaked subdomains (Unit42) — combine with caps.
- **Local hash-prefix Safe Browsing is the only no-phone-home design**
  with acceptable false-positive handling (fetch full hashes only on
  prefix hit; freshness lag ~30–60 min vs <10 min malicious-site
  lifetime is the known cost). Optional OHTTP real-time mode (RFC
  9458) splits IP/content knowledge but needs a disclosed relay.
- **Fingerprinting:** per-(session, eTLD+1, storage) farbling of
  canvas/audio/WebGL/WebGPU + generic GPU strings + bucketed
  hardwareConcurrency/fonts/language (Brave/Safari/Tor practice).
  No trustworthy head-to-head uniqueness table exists — treat vendor
  claims as unproven; measure with privacytests.org/Tracker Radar.
- **Forbidden claims:** absolute "a page sent nothing to X" (server-
  side tracking forwards data invisibly), Tor-grade anonymity at
  mainstream compatibility (Brave's Strict mode sunset at <0.5%
  uptake is the evidence), Privacy Sandbox ads APIs (retired
  Oct 2025 except CHIPS/FedCM/Private State Tokens).
- **Kill criteria for privacy claims:** canary IDs linking cross-site,
  any cache/DNS/favicon timing oracle recurring, fingerprint hashes
  linking across eTLD+1s, or Tranco breakage above Firefox/Brave
  baselines → withdraw the claim. Ladybird's per-site RequestServer
  design is the structural precedent — with its shared-fallback
  partition-sharing risk explicitly forbidden in ours.

## 10. Wave-2 addendum: filter-transform correctness

Pre-parse byte/DOM removal is **feasible but not proven safer or more
effective than request blocking + cosmetic hiding + shims**; its
incremental win over request blocking (inline/main-document elements
that never fetch) is real but narrow. Hazards with mitigations:
SRI/CSP-hash/nonce exact-byte matching (token-span edits only, never
re-serialize; fail open on touched hashed/nonce nodes); SXG signature
invalidation (pass through untouched); streaming races (parser-
inserted scripts and `document.write` already ran — incremental
tokeniser-level removal with bounded hold-back, fuzzed at every chunk
split); charset sniffing/re-encoding differentials (raw byte spans in
the declared encoding only, unsupported → passthrough, uBO whitelists
UTF-8/ISO-8859-1/Win-125x for the same reason); URL rewriting (v1 =
delete/allow only); anti-adblock bait probing (arms race, ~0.13%/day
filter decay measured 2019; current prevalence unconfirmed).
"Worst offenders only" ships today as Chrome's site-level CBA
filtering + Heavy Ads budgets, Brave's Standard tier (third-party
only), and ABP's Acceptable Ads — **none published a parse-time
breakage rate**.

**Correction to this audit's premise:** Spiral today has network
`should_block` and an unwired post-parse cosmetic path — **no wired
byte transform exists**. Pillar 3 is therefore gated default-OFF
behind: Corpus A (SRI/CSP/SXG/encoding/chunk-split fixtures, 100%
pass-or-fail-closed), a Tranco breakage panel reporting incremental
delta vs the NetworkOnly arm (kill: >1% severe breakage or >2×
baseline, <10% incremental bytes/JS saved, or p95 transform latency
>5% of parse time), and fail-open defaults everywhere else.
§7's M2-11 security-policy task carries the CSP/SRI interaction
requirements; the transform itself needs its own gated task when
M2 ordering reaches it — it is not implied by M2-11.

## 11. Miton salvage (feasibility-audited Dec 2026)

Miton the product is discontinued; its owner (copyright holder of
both repos) grants the salvaged components for Spiral under ADR 0009.
Three feasibility audits (TS coupling audit, Rust/dispatcher audit,
Rust ecosystem review) plus the inventory above converge:

**Copy as-is:** the JS dispatcher (`scripts/agent/*`, Node builtins
only, 151 `node:test` tests) → M0-05 (3–5 days; port runner-loop
tests too — fix/verifyStep must not ship untested; antigravity tests
deliberately skipped, committed settings replace agents-sync).
Rust `shell_confinement/` (Seatbelt/Landlock/Windows confinement,
0% Tauri) → `spiral-sandbox` in M2-13, plus `policy/path.rs` and
`policy/network.rs`. Prompt/skill/manifest text assets → `agents/` under M0-05.

**Port as specification (clean-room Rust, Miton tests as fixtures):**
provider adapters (Anthropic/OpenAI-compatible/Ollama), policy +
safety-net grant logic (best value/effort in the audit), registry/
validator, keychain pattern (via `keyring` 4 — not Miton's shell-outs,
not Stronghold), models.dev client (~300 lines, ETag cache; the
stale `models-dev` crate is not used), spend-window math. Relevant
MVP ≈10–19 engineer-weeks, owned by M2-18 (`spiral-agent` crate).
Underneath, the Rust ecosystem is commodity: `rmcp` 3.15 (official
MCP SDK, Tier 1; pin exactly — fast churn, Host-validation history),
`eventsource-stream` for SSE framing, `keyring` 4.2 meta-crate.
BiDi server remains Spiral's own later subset (Ladybird's full
implementation was +9,222 lines; Rust has clients only).

**Leave behind:** ~98% of Miton's Rust (Tauri IDE glue), UI surfaces,
billing/auth/catalogue product surface, generated endpoint tables,
subagent roster system, automaton, Stronghold/vendored libsodium.

**Pillar 1 consequence:** the agent layer is BYOM/BYOA at the
protocol level (any API key, Ollama, any MCP/BiDi client) with
enforcement in the browser process; Miton contributes machinery and
fixtures, never a runtime dependency. A JS sidecar was evaluated and
rejected (60–115 MB binary, second runtime to patch, keys crossing
IPC) in favour of Rust-native behind Spiral's own Provider trait.

## Appendix: key sources

Landscape: ladybird.org (alpha post, Oct/Nov 2026 newsletters,
ProcessArchitecture.md), security.googleblog.com (Chrome agentic
architecture, Dec 2025), brave.com/blog (Leo AI browsing, Comet
disclosures), blogs.windows.com (Edge Actions), servo.org/about,
webkit.org Interop 2025, hacks.mozilla.org Interop 2026.
Agent safety: NCSC prompt-injection guidance, OWASP LLM01/agentic,
Meta Rule of Two, CaMeL (arXiv:2503.18813), Progent (arXiv:2504.11703),
DRIFT (arXiv:2506.12104), AgentDojo (arXiv:2510.05244), Nasr et al.
(USENIX Security 2026), WASP (NeurIPS 2025), Anthropic Claude for
Chrome + auto-mode engineering posts, Wiz agentic-browser review,
Trail of Bits Comet audit.
Memory/GC: USENIX Security '19 Site Isolation measurement, Wagner et
al. compartments (2011) + TOPLAS 2016, V8 Orinoco/embedded-builtins
posts, Chromium MemoryInfra docs, SpiderMonkey GC docs (zones,
Sweeping.cpp SCC), Cloudflare Workers hardening, Firecracker NSDI'20,
gVisor checkpoint/restore post (Nov 2026), Merkle transparency
RFC 6962 / AI-Act logging articles.
Engine tech: Ladybird LibJS JIT ARCHITECTURE.md + newsletters,
Hermes JIT docs, Boa Cranelift discussion #4487, CPython PEP 744
copy-and-patch, Wasmtime 51 release notes, harfrust/skrifa/ICU4X
crates.io + RFC 9458 (OHTTP), wgpu 31 / Vello release notes.
Vendor-reported figures are flagged inline where they appear.
