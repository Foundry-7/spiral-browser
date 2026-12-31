# Product feature map — the full browser, roughly planned (M4+)

_Strategy companion to `PLAN.md`. `PLAN.md` owns phases and exit
metrics; this file owns the user-facing feature inventory `PLAN.md`
never spelled out. Status tags are honest: **ticketed** (a
`tasks/*.md` file exists), **partial** (engine or storage pieces
exist, no user surface), **candidate** (named here without a task
file yet), and **ADR-gated** (implementation waits on its decision
record). Gate M3 passed on 2026-12-31, so the 2026-12-31 M4/M5/M6
platform tasks are filed; sections below name ticketed items against
the candidates that remain unticketed. No dates are promised
anywhere below; phases exit on behaviour, not calendars. Owner
direction for the four forks in §8 was recorded 2026-12-21
(ADR 0035); each still needs its own implementation ADR before
dispatch._

## 1. Ethos tests every feature must pass

Derived from `PLAN.md` (Ethos, pillars) and `AGENTS.md` §6. A
candidate that fails one is redesigned or dropped, not shipped:

1. **No account, no telemetry, no phone-home by default.** The
   browser is fully usable signed-out and offline-capable for its
   own plumbing. Anything that contacts a Spiral-operated service
   by default — suggestions, sync, updates, breach lookups — fails.
2. **Local-first.** Suggestions, spellcheck, translation and filter
   lists work from data already on the device or fetched from a
   user-configured, signed source. Network is opt-in per feature.
3. **Deterministic security boundaries.** Permission, grant and
   egress decisions are browser-enforced code (Pillar 1), never a
   model's judgement. Agents and extensions sit *outside* the
   credential data class: no code path lets them read passwords,
   passkeys or payment data, grant or no grant.
4. **Measured claims only.** No compliance/performance/security
   claim without a harness number and method, per `PLAN.md`
   Measurement rules. Features that change memory or speed carry
   their bench/counterevidence with them.
5. **Own the engine; vetted crates only.** No runtime dependency on
   another browser engine; no hand-rolled cryptography (`AGENTS.md`
   §6). Upstreams may be test oracles, never shipped engine parts.

## 2. Already ticketed or shipped — not re-planned here

| Area | Shipped | Open |
|---|---|---|
| History, downloads, find-in-page | M3-02, M3-21, M3-42 | — |
| Windowed shell, per-site renderers | M3-01, M3-19, M3-37, M3-60 | — |
| Page stylesheets, other page files, images | M3-50, M3-51, M3-52 | — |
| Scrolling, links, back/forward, forms in the window | M3-53, M3-54, M3-55 | M3-70 |
| Content types, encodings and error pages | M3-59, M3-58, M3-41 | M3-63 |
| Cookies shared across a site and kept after a restart | M3-56 | — |
| HTML parser conformance | M3-43, M3-58 | — |
| Renderer sandboxes on macOS, Linux and Windows; network through the browser | M3-25, M3-08, M3-34 | M3-29 |
| Local Network Access permission | M3-34, M3-36 | M3-127 |
| Security-policy suite on navigation | M3-22 | — |
| Agent trust from origin, MCP token | M3-20, M3-27, M3-45 | M3-73 |
| Readable page text | M3-38, M3-39, M3-57, M3-41, M3-69, M3-128 | M3-129, M3-130 |
| Agent (MCP) server started from the browser | M3-61 | — |
| Page JavaScript execution | M3-24, M3-45, M3-71, M3-90 | M3-72, M3-74, M3-75, M3-91, M3-103, M3-104 |
| Workers / service workers (parked, resumes after page scripts) | — | M3-03 |
| Media evaluation (MSE/ClearKey; Widevine gate) | — | M3-04 |
| WebDriver BiDi subset | M3-05 | M3-88, M3-89 |
| Measurement closure (corpus, layout WPT, Speedometer) | M3-06, M3-46 | M3-101, M3-100, M3-94, M3-95, M3-98 |
| Networking 2 (HTTP/2, PSL, hardening), storage depth 2, JS depth 2, layout/CSS depth 2, GPU rasterisation | M3-07, M3-09, M3-13, M3-47, M3-90, M3-62, M3-78 | M3-10, M3-79, M3-12, M3-107, M3-108, M3-109, M3-110, M3-111, M3-112, M3-113, M3-114, M3-115, M3-116, M3-117, M3-118, M3-119 |
| Filter pillar conformance/breakage gate | — | M3-11 |
| Auto-update | M3-31 | M3-120, M3-121 |
| Web-platform media, platform and typography (M4 platform track) | M3-50, M3-52, M3-57, M3-69, M3-78, M3-96 | M3-04, M3-65, M3-114, M3-115, M3-128, M3-129, M3-130, M4-01…M4-51, M5-01…M5-26, M6-01…M6-07 |

§3–§7 hold the full inventory and the detailed candidates; the
2026-12-31 platform tasks are listed in §6.1 and the sections below
name ticketed items against the candidates that remain unticketed.
That remaining gap — not engine depth — is what the map tracks.

## 3. Daily-driver spine (ticketed 2026-12-31 + remaining candidates)

**Ticketed:** M4-38 profiles/settings/private windows, M4-39
bookmarks/history/downloads/import-export, M4-40 tabs/workspaces/
sessions, M4-41 omnibox/find/reader/print/zoom, M4-42 spellcheck,
M4-45 installers/default browser/protocol handlers. Items below not
covered by those tasks remain candidates.

The features that decide whether anyone can live in the browser.
Each needs a settings/persistence spine first: today only
agent-settings *data* exists (`spiral-browser::settings`, M3-01)
and M3-02 explicitly left settings/downloads UI surfaces open.

- **Profiles and settings store.** Named persistent profiles beside
  the existing ephemeral mode (`spiral-storage` profiles, M2-09):
  per-profile history, cookies, storage, settings, downloads dir.
  A typed settings store with reset/export, backing every UI below.
  _Exit sketch:_ two profiles coexist; switching never leaks
  history or storage between them (test proves both directions).
- **Bookmarks.** Add/edit/move/delete, folders, search, import
  (§3 import), stored per profile in `spiral-storage`.
- **Tabs and sessions.** Opening, switching and closing tabs (the
  window has one today), pinned tabs, tab groups, tab search,
  session restore after restart, crash recovery (restore last
  session, mark unclean shutdown), tab discarding/freezing UI over
  the lifecycle work (Bet 4 stays spike-only, ADR 0011). _Exit:_
  kill -9 mid-session, relaunch restores the tab set.
- **Tab handling.** With basic tabs: reopen a closed tab, duplicate
  a tab, drag to reorder or into another window, and a vertical tab
  list as well as the horizontal strip (design the strip for both
  from the start). Next, straight after basic tabs: two tabs side by
  side, which Chrome 145 and Firefox 149 both added in 2026. Later:
  hover previews, and a sidebar for bookmarks, history and downloads.
  Muting a tab and media controls on it wait for sound, which needs
  the M3-04 media decision first.
- **Workspaces with separate sign-ins.** Named tab sets inside one
  profile, each with its own cookies and site storage, so two
  accounts on one site work side by side. History, bookmarks and
  settings stay shared, unlike profiles. Comes early, straight after
  basic tabs: Firefox 153 (as a preview) and Brave 1.92 built in the
  same kind of separation in 2026, so users will expect it. Builds on
  the browser-owned cookie store (M3-56). _Exit sketch:_ two
  workspaces signed in to one site never see each other's cookies or
  storage.
- **Where a tab came from.** Each tab records whether the user, a
  page or an agent opened it, and which page or agent. The browser
  sets this, never the renderer. The December audit dropped the tab
  view of this and kept only ledger data; the owner brought it back
  on 2026-12-23. _Exit sketch:_ a tab opened by a page or an agent
  never shows as opened by the user.
- **Omnibox.** Local suggestions from history/bookmarks/open tabs
  only; user-selectable search engines (keyword triggers); invalid
  URL vs search disambiguation. No network suggestions, ever.
- **Reader, print, zoom.** Reader mode (local extraction, no
  service), print and print-to-PDF through the paint seam, page
  zoom and text-only zoom persisting per origin.
- **Spellcheck.** Local dictionaries per language, underline and
  suggestions in editable fields; dictionary downloads are
  user-initiated signed packs, never silent.
- **Downloads completion.** UI surface (list, pause/resume where
  the protocol allows, open/save prompts), danger warnings for
  executable types. Safety rules from M3-21 stay. _Moved to M3:_
  Content-Disposition naming (M3-59).
- **Find completion.** Unicode case folding and cross-node spans
  (left open in M3-02).
- **Import/export.** One-shot import from Chrome/Firefox/Safari:
  bookmarks first, then history, then passwords via the OS
  credential store where the platform permits. Export of the whole
  profile (bookmarks, settings, history) to a portable archive.
  Migration friction is an adoption feature, not a nicety.
- **Private windows.** UI and guarantees over ephemeral profiles:
  no history, no password-save prompts, no persistent storage;
  closing the window destroys records (storage engine already
  refuses snapshots for ephemeral profiles; the shell must stop
  offering to save).

## 4. Credentials and identity (ticketed 2026-12-31 + candidates)

**Ticketed:** M5-18 WebAuthn/passkeys/Credential Management (including
the vault/autofill save flow over M4-38/M4-40 profile storage) and
M5-19 FedCM + Payment Request. Breach checking and provider API-key
separation below remain candidates; passkey implementation still
follows its ADR.

The highest-trust surface in the browser; a trust-boundary feature
per `AGENTS.md` §4, so its implementation task must carry an
Integration sketch (binary call path, boundary, policy) before
dispatch. Depends on M3-24 (real form submission semantics).

- **Password vault.** Save/update prompts on successful form
  submission, vault UI (list/search/reveal-behind-authentication,
  delete), password generator, per-origin uniqueness. Storage per
  ADR 0035: OS keychain/keyring integration (macOS Keychain,
  Windows Credential Manager, Linux Secret Service) **plus** an
  internal encrypted vault — never plaintext, vetted crates only,
  locked on idle/lock-screen where the platform signals it.
- **Autofill rules.** Fill only on explicit user gesture, only the
  exact origin that saved the credential, never into subresource
  iframes without the same gesture. Agent/MCP surfaces receive the
  existing `has_password_field` signal (M2-21) and nothing more.
- **Passkeys / WebAuthn.** Credential Management and WebAuthn APIs
  over platform authenticators first; roaming authenticators after.
  Sequenced as its own spike behind an ADR — the API surface and
  attestation posture need deciding before code.
- **Breach checking.** Opt-in only, off by default: a k-anonymity
  lookup still sends a prefix to a third party, so it is a
  user-configured choice with the egress shown in the UI, never a
  default. Alternative: check against a locally held dataset pack.
- **Provider API keys stay separate.** `spiral-agent`'s keyring
  vault (M2-18) is a different data class with different grant
  rules; the password vault must not reuse it silently.

## 5. Site controls: permissions, certificates, data (ticketed 2026-12-31 + candidates)

**Ticketed:** M4-43 permission prompts/per-site controls and M4-44
certificate viewer, certificate-transparency checks, data controls and
filter UI (after the M3-11 gate). Safe-browsing-style reputation and any
items below not named in those tasks remain candidates.

The policy engine exists (M2-11); the user surface does not.

- **Permission prompts and per-site controls.** Camera, microphone,
  location, notifications, clipboard, and friends: prompt once,
  remember per origin, revocable in settings; defaults deny.
  Permissions-Policy parsing (M2-11) sets the ceiling, the prompt
  sets the grant. No prompt may be raised by an agent/extended
  surface without the same user decision.
- **Certificate and error UX.** Certificate viewer (chain, expiry,
  HSTS state), and a per-site override path for TLS, mixed content
  and CSP refusals that is explicit and recorded — never a silent
  downgrade. _Moved to M3:_ the page shown when a connection or
  certificate fails, with no override, saying what went wrong and
  what the user can do about it (M3-59).
- **Certificate Transparency enforcement** (ticketed within M4-44,
  sequenced after the viewer): CT log inclusion checks in the policy
  layer (M2-11 family), measured before any claim; the viewer shows
  compliance state honestly until then.
- **Safe-browsing-style reputation filters** (fork, default no):
  a network reputation service sits uneasily with §11 (no
  telemetry pipeline) and the egress ledger — requires its own
  ADR weighing a local-list design first. No contract, no claim.
- **Data controls.** Clear history/cookies/storage globally and
  per site; third-party cookie toggles over the partitioned jar
  (M2-10); storage usage view per origin (soft-budget data from
  Pillar 2, displayed honestly as accounting, ADR 0011).
- **What a site has stored about you.** One page per site listing
  its cookies, storage, cache, permissions and history entries, with
  delete for each and for all. It covers what is on this device and
  says so: it cannot show what the site keeps on its own servers.
- **Forget a site on close.** A per-site choice, off by default, that
  deletes the site's cookies, storage and cache when its last tab
  closes. A crash must not skip it: the next start finishes the job.
- **Filter UI.** Blocked-count per site, allowlist, list
  management (signed lists from user-configured sources) — shipped
  only through the M3-11 gate; default stays OFF until then.

## 6. Platform completeness

### 6.1 Media, motion, vector and typography plan (filed 2026-12-31)

The 2026 baseline gaps found by the platform/media review are ticketed
in `tasks/` and inserted in the phase table (§10): M4 for the baseline
surface that everyday pages need now, M5 for layers that depend on M4
(colour management, motion scripting, media extensions, GPU evaluation,
MathML). All M4/M5 tasks are `todo`; `gates/M4.md` holds the M4 rows.

- **Motion and animation**
  - M4-01 animated GIF/APNG/WebP frame playback on a shared renderer
    clock; M5-09 animated AVIF/JPEG XL sequences.
  - M4-02 CSS transforms, transitions and `@keyframes`.
  - M5-01 Web Animations API and scroll-driven timelines (Baseline 2026).
  - M5-02 View Transitions, same-document and cross-document (Baseline
    Newly available 2026).
- **Vector media and favicons**
  - M4-03 inline `<svg>` and top-level SVG documents (M3-52 keeps
    `<img src=svg>` through resvg).
  - M4-04 favicons: `<link rel=icon>`/`/favicon.ico`, ICO and PNG/SVG
    decoding in tab/window chrome.
- **Colour depth and HDR**
  - M4-05 colour-management foundation: ICC v4/CICP parsing, linear
    wide-gamut compositing and truthful `color-gamut`.
  - M4-06 CSS Color 4/5 wide-gamut values (`oklch()`, `color()`,
    `color-mix()`, gamut mapping).
  - M5-03 HDR images and ISO 21496-1 gain maps (Ultra HDR JPEG, PQ/HLG
    AVIF/JXL, HDR output surface with SDR fallback).
  - M5-04 CSS Color HDR (`rec2100-pq/hlg`, `hdr-color()`,
    `dynamic-range-limit`) tracking the W3C draft and WPT.
- **Responsive delivery and CSS-generated visuals**
  - M4-07 `<picture>/<source>`, `image-set()`, lazy/async image loading
    and fetch priority (extends M3-65's `srcset`/`sizes`).
  - M4-08 CSS gradients as background images (extends M3-115).
  - M4-09 `border-radius`, rounded clipping, `box-shadow` and
    `text-shadow`.
- **Typography depth**
  - M4-10 variable fonts and CSS variation properties.
  - M4-11 OpenType features and CSS `font-variant-*`.
  - M4-12 `font-display`, CSS Font Loading API and metric overrides.
  - M4-13 remaining colour-font tables, TTC/OTC collections and
    `font-palette` (closes M3-128..M3-130's gaps).
- **Audio, video and captions**
  - M3-04 widened to evaluate baseline non-DRM `<audio>`/`<video>`,
    container/codec and licensing choices, WebVTT, WebCodecs and
    MSE/EME/ClearKey (Widevine default no).
  - M4-14 audio/video playback core; M4-15 WebVTT captions.
  - M5-05 WebCodecs decoders/frames; M5-06 MSE and EME/ClearKey.
- **Graphics and math**
  - M4-16 Canvas 2D after M3-12/M3-83/M3-91.
  - M5-07 WebGL 2 / WebGPU evaluation spike (both Baseline 2026) after
    M3-12 and Canvas 2D; M5-08 MathML Core and MATH-table fonts after the
    font-depth tasks.

**Added 2026-12-31 (core web platform, platform completeness and watch tranches):**

- **HTML/DOM application platform (M4):** M4-17 iframes/embedded documents;
  M4-18 Shadow DOM, custom elements, templates/slots/declarative shadow DOM
  and scoped registries; M4-19 dialogs, popovers and top layer; M4-20 forms
  controls/validation/FormData; M4-21 DOM events, observers, rAF and
  History/Navigation API. Existing M3-70 covers IME/selection/selects;
  M3-45/M3-71/M3-91 remain the DOM/script/retained-loop background.
- **Modern CSS/layout (M4):** M4-22 container queries (size + style),
  nesting, `@scope`, `@property`; M4-23 anchor positioning; M4-24 scroll
  snap and scrollbars; M4-25 typography, generated content and `zoom`;
  M4-26 advanced `attr()`, `contrast-color()`, `light-dark()`/`color-scheme`
  and CSS custom highlights; M4-27 shapes/clip/mask, filters, blend modes
  and 3D transforms; M3-93 tables and M3-107..M3-119 CSS backlog.
- **Workers, storage and JS (M4):** M3-03 workers/service workers; M4-28
  SharedWorker/messaging/OffscreenCanvas/Web Locks; M4-29 Cache API and
  offline storage; M4-47 Intl, Temporal and ES2026 built-ins; M3-80..M3-85
  JS engine depth and M3-75 module depth.
- **Networking, media-adjacent transport and security (M4):** M4-30 HTTP/3
  + QUIC; M4-31 streaming fetch uploads/FormData/Range/EventSource;
  M4-32 Blob/File/Streams/URL APIs; M4-33 resource hints and Speculation
  Rules; M4-36 Trusted Types and Reporting API; M3-103/M3-104/M3-123..125
  existing fetch/WebSocket/cache depth.
- **Accessibility and conformance (M4):** M4-34 accessibility tree/ARIA
  foundation (M4-43/M4-44 cover site controls and security UI); M4-35
  WPT/Interop 2026/Test262 conformance dashboard; M3-95/M3-98/M3-100/M3-101
  harnesses; M4-51 Speedometer upstream completion run after the blocker tasks.
- **Desktop spine (M4):** M4-38 profiles/settings/private windows; M4-39
  bookmarks/history/downloads/import-export; M4-40 tabs/workspaces/sessions;
  M4-41 omnibox/find/reader/print/zoom; M4-42 spellcheck; M4-43 site
  controls/permission prompts; M4-44 certificate viewer/transparency/data
  controls; M4-45 installers/default browser/protocol handlers; M4-46 agent
  surfaces/grants/ledger UI; M4-37 minimal DevTools (with M5-20 depth).
- **Platform completeness (M5):** M5-10 Web App Manifest/install; M5-11
  Notifications/Push; M5-12 WebTransport; M5-13 platform accessibility
  bridge; M5-14 WebAssembly JS integration/JSPI; M5-15 Web Audio/MediaRecorder;
  M5-16 Web Speech evaluation/synthesis; M5-17 File System Access; M5-18
  WebAuthn/passkeys/Credential Management; M5-19 FedCM + Payment Request;
  M5-20 DevTools depth; M5-25 WebDriver Classic subset; M5-26 CSS `if()`.
- **Reach/later evaluation tasks (M5/M6):** M5-21 extensions subset spike,
  M5-22 account-free sync spike, M5-23 Android alpha spike, M5-24 PDF viewer
  spike; M6-01 WebRTC ADR, M6-02 WebXR ADR, M6-03 powerful device APIs ADR,
  M6-04 WebNN spike, M6-05 HTML-in-Canvas spike, M6-06 grid lanes/masonry
  evaluation, M6-07 AV2/VVC codec evaluation. `gates/M5.md` and
  `gates/M6.md` hold their rows.

**Trigger-gated or skipped for now:** HEIC/HEIF (Safari-only, HEVC
licensing; revisit behind a platform decoder), TIFF/BMP/JPEG 2000/JPEG
XR/XBM (no web-delivery case; ICO is covered by M4-04), JPEG AI
(standardisation/early), WebP2 (never shipped), AV2/VVC (covered by the
M6-07 watch task; no shipping browser/hardware yet), H.264/AAC/HEVC (only
if M3-04 records a licence decision), Widevine (default no, M3-04
legal/trust ADR), WebRTC/WebXR/device APIs/WebNN/HTML-in-Canvas/grid
lanes/extensions/sync/Android/PDF (covered by the M5/M6 evaluation and
spike tasks above; implementation follows a green-lit ADR).

### 6.2 Remaining candidates

- **Permissions-adjacent APIs** (candidates except where ticketed):
  notifications is ticketed as M5-11; fullscreen, picture-in-picture,
  clipboard, wake lock, gamepad and MIDI remain candidates behind
  §5 prompts where they need one (permission broker M4-43).
- **Frames** (ticketed as M4-17): iframe architecture ADR and
  implementation; cross-site frames follow the ADR's per-site
  renderer process isolation path.
- **PDF** (evaluation ticketed as M5-24): print-to-PDF is M4-41;
  a PDF *viewer* remains an implementation candidate pending its ADR
  (own renderer subset vs embedded vetted decoder) because it is a
  second parser for untrusted documents and must live in the renderer
  sandbox.
- **WebRTC** (evaluation ticketed as M6-01; implementation ADR-gated):
  no implementation before the M6-01 ADR; NAT/STUN/TURN egress
  interacts with the egress ledger and needs its own integration
  sketch.
- **Accessibility** (ticketed 2026-12-31 as M4-34 accessibility tree/
  ARIA foundation and M5-13 platform bridge/keyboard support; depth
  beyond those remains candidate): focus order, keyboard-only chrome
  navigation, forced-colours/reduced-motion, accessibility tree for
  assistive tech and screen-reader labels. IME/text input is
  prerequisite M3-70 (M3-55 shipped basic forms).
- **DevTools** (ticketed 2026-12-31 as M4-37 minimal console/view-source/
  inspector and M5-20 network/inspector/automation depth; full
  debugger/inspector panels beyond those remain candidates): console
  output, view-source and element inspection over the stored DOM.
- **Translation and feeds** (optional, late candidates): on-device/
  opt-in translation only (no cloud MT by default); a local RSS reader
  is ethos-cheap but displaces nothing — it queues behind the spine.

## 7. Agent surfaces the user can see (ticketed 2026-12-31 + candidates)

**Ticketed:** M4-46 agent surfaces/settings widgets, grants manager,
ledger viewer/export and per-site agent policy. Copilot+ PC voice
evaluation and provider breadth below remain candidates.

`spiral-agent` and the MCP bridge ship enforcement (M2-18/21/29);
the human-facing half is partly data-only today.

- **Settings widgets** over the M3-01 settings data: provider/model
  picker (bounded by ADR 0040's supported shapes; catalogue
  entries beyond them are labelled untested), Bonsai component
  install UX (pinned revision + SHA-256 verified before load per
  M2-25, storage accounted, one-press remove), ask-budget defaults.
- **Copilot+ PC voice evaluation** (candidate, hardware-gated):
  whether Phi Silica-class on-device models can serve as a
  Windows voice under the ADR 0013 gates. No device, no task, no
  claim — sequenced after Tier 2 productisation (task M3-33).
- **Provider breadth beyond the shipped shapes** (candidate):
  each new adapter shape is a spike + M2-22 harness measurement
  + ADR amendment (ADR 0040), sequenced by demand measured from
  the M3-06 corpus — never by catalogue size.
- **Grants manager:** view/revoke per-task capability grants;
  **ledger viewer/export:** read the append-only egress ledger in
  the shell (hash-chained, tamper-evident on open, M2-18).
- **Per-site agent policy:** allow/deny agents per origin,
  layered under M3-20's derived trust.

## 8. The four forks (owner direction 2026-12-21, ADR 0035)

Each is ADR-gated: direction recorded now, implementation ADR
with integration sketch required before any task is claimed.

1. **Extensions — subset spike, not full WebExtensions, not
   never.** Evaluation spike ticketed as M5-21 (ADR go/no-go). A
   sandboxed extension process speaking a WebExtensions
   *subset*, where every extension is capability-granted like an
   agent (origin × action × data class, ledgered egress) and can
   never read the credential data class. Signed sideloaded packages
   only; no Spiral-operated store, installs are user-initiated
   fetches. The spike's kill criteria (API-surface cost, corpus
   breakage, filter-pillar interaction per §5) are pre-registered
   in its ADR. "No extensions ever" remains the fallback if the
   spike fails its gates — built-in filter/agent/reader features
   must justify themselves without extension cover.
2. **Sync — account-free, in three steps.** Evaluation spike ticketed
   as M5-22 (ADR go/no-go). (a) Encrypted
   export/import bundle (bookmarks/settings first; passwords under
   a separate key and separate opt-in). (b) Direct pairing between
   devices (QR/short-code pairing, device keys, sync over the
   local network or a user-supplied relay) — no Spiral server.
   (c) Optional bring-your-own-server protocol for users who run
   one. Data-class defaults: bookmarks/settings on; history, open
   tabs and passwords off until explicitly enabled. Conflict
   policy (per-item last-write-wins vs richer merge) decided in
   the sync ADR with vetted crypto crates only.
3. **Mobile — Android spike ticketed as M5-23; iOS by ADR only.**
   Android first because it permits our own engine: spike = headless
   fetch→parse→layout→paint on a device under the M3-06 corpus,
   native shell (Kotlin/Swift-class chrome) over the shared Rust
   core, touch/IME/viewport-media-query work itemised from
   measurement. iOS normally mandates the platform WebKit engine,
   with own-engine routes entitlement- and region-gated, so no
   iOS task exists until an ADR chooses between an EU
   alternative-engine attempt and a WebKit shell sharing only
   profile/sync/agent surfaces (the latter must be marketed
   honestly as not our engine).
4. **Credentials — OS keychain plus internal encrypted vault**
   (§4; WebAuthn/passkeys/Credential Management implementation
   ticketed as M5-18 behind its ADR). External-manager-only was
   rejected: users who have no
   manager are exactly who built-in passkeys/passwords serve, and
   the Credential Management API gives external managers a clean
   integration point either way.

## 9. Shipping: installers, updates, default browser (M3-close + M4)

- **Auto-update is ticketed now** as M3-31 because Gate M3 lists
  it as an exit criterion ("sandboxed, auto-updated") and STATE.md
  requires it ticketed or waived before M3 closes. Direction:
  signed manifests from a user-configurable source, signature
  verification before any staged install, rollback on failed
  launch, checks off until configured (or infrequent and
  disclosed) — an update check is egress and is treated like it.
- **Installers and signing:** macOS signed/notarised bundles,
  Windows signed installers, Linux packages (deb/AppImage/flatpak
  decided in the desktop task), reproducible-build notes where
  the harness allows. No installer may bundle a telemetry check-in.
- **Default-browser and handler registration:** OS default-browser
  flow, `https`/file associations, and protocol handlers
  (`web+…`, `mailto:`) behind user confirmation.

## 10. Phasing (behavioural exits, no dates)

- **M3 — passed 2026-12-31:** Gate M3 (`gates/M3.md`) is passed
  with every row Met; M3 leftovers such as M3-04, M3-10, M3-65,
  M3-101, M3-114, M3-115, M3-128..M3-130 stay claimable under the
  M3 task IDs as backlog drains.
- **M4 — daily-driver desktop and web-platform baseline:** §3 spine,
  §4 vault (passkeys per its spike), §5 site controls, §6
  accessibility/IME and minimal DevTools, §7 agent surfaces, §9
  installers/default-browser; **plus the M4 platform track M4-01..M4-51**
  (motion and animated images, inline SVG/favicons, colour management
  and CSS Color 4/5, responsive delivery, gradients/rounded visuals,
  font depth, audio/video playback, Canvas 2D; HTML/DOM platform,
  modern CSS, workers/storage, Intl/Temporal/ES2026, HTTP/3/fetch
  streams, accessibility tree and conformance dashboard; desktop
  spine tasks M4-38..M4-46). Trust-boundary items (vault, permissions,
  filter lists, import of credentials, IPC/network paths) must carry
  integration sketches before dispatch. _Exit:_ `gates/M4.md` holds the criteria
  (named everyday-flow corpus passes in the windowed shell with
  hermetic tests per flow, plus every M4 platform row Met).
- **M5 — reach and platform depth:** spike outcomes — extensions
  subset (§8.1) if its ADR green-lights, sync pairing/self-host
  (§8.2), Android client alpha (§8.3) after its on-device spike, PDF
  viewer and M5-07 WebGL/WebGPU evaluation — plus the dependent
  layers M5-01..M5-09 (Web Animations/scroll timelines, View
  Transitions, HDR images/gain maps, CSS Color HDR, WebCodecs,
  MSE/ClearKey, MathML Core, animated AVIF/JXL) and platform
  completeness M5-10..M5-26 (PWA/install, Notifications/Push,
  WebTransport, accessibility bridge, WebAssembly/JSPI, Web Audio/
  MediaRecorder, Web Speech, File System Access, WebAuthn/FedCM/
  Payment Request, DevTools depth, WebDriver Classic, extensions/
  sync/Android/PDF spikes, CSS `if()`), claimable only after Gate M4
  passes. _Exit:_ `gates/M5.md` holds the rows; each item exits on its
  own pre-registered gate or is recorded as a no-go with the fallback
  kept (the JIT/Wasmtime precedent, ADR 0014/0015).
- **M6+ — depth and watch:** M6-01..M6-07 evaluate WebRTC, WebXR,
  powerful device APIs, WebNN, HTML-in-Canvas, CSS grid lanes/masonry
  and AV2/VVC; `gates/M6.md` holds the rows and implementation tasks
  follow only after green-lit ADRs. Further depth (full DevTools,
  translation, licence-gated H.264/AAC/HEVC and richer codecs) stays
  unticketed until M5 evidence exists.

## 11. Non-goals (recorded so they stay decided)

- No Spiral-hosted accounts, sync service, extension store or
  telemetry pipeline — in any phase. Self-hostable protocols are
  the ceiling (§8.2/§8.3).
- No Widevine/DRM conversation before the M3-04 legal/trust ADR;
  default remains no (`PLAN.md` decision gate).
- No cloud translation, cloud AI summarisation or third-party
  breach lookup by default (§4, §6).
- No shipped feature whose security claim rests on a model, a
  sandbox that applies nothing, or a capability type with no
  runtime enforcement (the honest-current-state rule,
  `docs/architecture.md`).
