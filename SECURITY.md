# Security at Spiral

> **Spiral is a web browser, so it sits on the trust boundary between you and the web.** We build it in safe Rust and keep it private by default (no telemetry, no phone-home, origin-partitioned storage). This page describes what is enforced today and what is not.

If you've found a vulnerability, please report it privately using the process below, never as a public issue. A public issue is a roadmap for attackers before a fix ships.

---

## Report a vulnerability

**GitHub private vulnerability reporting** is the channel: open a draft advisory on this repository (Security tab → *Report a vulnerability*). It scopes the conversation to you, the maintainers, and any coordinated disclosure partners. (No dedicated security address exists yet; this is the only channel.)

Include, please:

- A clear description of the issue and its security impact.
- A reproducer, failing test, proof of concept, or step-by-step instructions.
- The commit hash or version where you observed it.
- Your name/affiliation, or "anonymous", for the acknowledgement.

**Reports written with AI tools.** Using a tool to find or minimise a vulnerability is fine; sending its output unverified is not. Reproduce the problem yourself before reporting it, put the steps (and the exact commit) in the report, and say whether a tool helped find it or write it up. Reports we cannot reproduce from the information given may be closed without detailed review, and repeat unverified reports may be blocked; a browser security inbox has no cheaper way to tell a real parser bug from a plausible one. Never paste a private report, embargoed details, or crash dumps containing user data into an external AI tool's prompt.

**What to expect.** We aim to acknowledge within **3 business days**, triage within **10 business days**, and ship a fix for confirmed high-priority issues within **90 days** (landed on `main`, then the next tagged release). Disclosure is coordinated with you; the default is *ship the fix, then publish the advisory 14 days later*. Published advisories live at <https://github.com/Foundry-7/spiral-browser/security/advisories>, subscribe to the repository's Security tab for notifications. We may deviate when upstream coordination is required (a bug in a dependency such as rustls or hyper), and we'll keep you informed.

## Supported versions

Until `1.0.0` ships, security fixes land on `main` only; pre-1.0 tags are reference points, not supported versions. After a stable release, the latest minor of the latest major receives patches.

| Version | Supported |
|---|---|
| `main` (latest) | ✅ |
| Tagged releases `>= 1.0.0` | ✅ (latest minor only) |
| Tagged releases `< 1.0.0` | ❌ |

## How Spiral is built to be safe

- **Safe Rust, end to end.** Engine code carries no `unsafe`. The two exceptions in the tree are small Windows system-call wrappers, kept out of the engines on purpose: `spiral-sandbox-winlaunch` (starts the sandboxed process, ADR 0028) and `spiral-socket-handoff` (passes a connected socket to it, ADR 0039). An audit in `just check` fails if `unsafe` appears in any other crate; CI also runs clippy with warnings denied plus the full test suite.
- **No hand-rolled cryptography.** One small wrapper crate fronts the vetted `sha2` and `getrandom` libraries; nothing else in the tree touches crypto primitives directly.
- **Bounds-checked IPC.** Browser↔renderer messages use length-prefixed framing that checks lengths before deserialisation and rejects oversized frames (64 MiB cap), peer-supplied bytes never reach a decoder unchecked.
- **Partitioned storage.** Web storage is keyed by origin, and third-party storage additionally by embedding top-level site, under unified per-partition quotas, so one tracker's data can't correlate across unrelated sites, and one site can't exhaust another's quota.
- **Supply chain.** `cargo deny` gates licences, advisories, and banned crates as a required check; GitHub Actions are pinned to commit SHAs; CI runs only on ephemeral GitHub-hosted runners (fork-PR code executes on disposable VMs with read-only permissions and no persisted credentials, never on a self-hosted machine); the only workflow secrets are the review bot's, held in a protected `pr-review` environment, and the bot never posts the required review status on contributor PRs (ADR 0029 amendment); secret scanning with push protection and CodeQL are enabled; and every merge lands only after independent review.
- **One URL parser everywhere.** Network dialling, origin identity, and content policy share a single WHATWG URL implementation. The filter/dial parsing divergence this replaced was exactly the kind of bug where policy and enforcement quietly disagree. Sharing one parser removes that disagreement.

**Enforced today, in the browser window (`--window`).** Spiral is pre-alpha, so the exact boundary matters:

- **Separate processes.** Untrusted pages are fetched, parsed and drawn in per-site renderer processes, never in the browser process (M3-19).
- **OS sandbox on every renderer.** Seatbelt with a deny-by-default profile on macOS, Landlock and seccomp on Linux (kernel 6.7 or later), and an AppContainer with a Job Object on Windows (M3-25, M3-08). If the sandbox can't be applied, the renderer does not start.
- **No direct network access from a renderer.** The browser resolves names, checks its policy, connects, and hands over the connected socket (M3-34, ADR 0039).
- **Cookies live in the browser.** The cookie jar is owned by the browser process, persisted per profile (in memory only under `--ephemeral`), and renderers ask the browser for each request's cookies over the broker channel; the browser recomputes the storage partition and SameSite context from its own records — the site the renderer was spawned for, the recorded navigation initiator and target, and the host it actually dialled — and a renderer's own SameSite/partitioned claim can only narrow (never widen) what its records allow, so a renderer cannot fetch another site's cookies by claiming a URL or plant first-party cookies for a site the browser never navigated the tab to, and sessions survive restarts and cross a site's hosts and ports. Since M3-37 a document that arrived by cross-site redirect runs in the destination site's renderer, closing the M3-66 residual for navigations; agent form-POST redirects still commit in the origin renderer (tracked as M3-77). `HttpOnly` values pass transiently through the renderer that writes the HTTP request (ADR 0046) but are never stored there and are not readable by page script; agent sessions use a separate store, and downloads send the page's own cookies (M3-56).
- **Local Network Access.** The browser requires the user's permission before a page connects to a more private network than its own. Page script fetches and their redirect hops (M3-24) ride the broker as subresource connects, never as navigations, so the same check applies to them; page scripts have no other connect surface yet (M3-45).
- **HSTS on navigation,** remembered per profile. The mixed-content and CSP rules are installed for each document (M3-22) and now act on page scripts (M3-24, M3-45): inline, external (same- and cross-origin, judged per hop) and eval verdicts. Stylesheets (M3-51) and images (M3-52) load as subresources under the same document policies.
- **Agent tools** are judged by the page they act on, failing closed on unknown origins, and the loopback MCP transport needs a per-launch token (M3-20). The server is off by default and starts only on explicit `--mcp-stdio` or `--mcp-http` (loopback only, M3-61, ADR 0053); approval asks are shown in the browser window with the exact action and parameters, only the window answers them, and a headless server with nobody to ask refuses asks fail-closed.
- **Redirects change renderer process.** After a redirect to another site, the page commits in the destination site's renderer; the first renderer never receives the destination's response body (M3-37).

**Not enforced yet.**

- **The default command-line mode has none of this isolation.** Without `--window`, the binary fetches, parses and draws the page in its own unsandboxed process and writes a PNG. Use it only on pages you trust.
- Agent trust classification consumes the renderer-reported final URL; broker-attested origin hardening is M3-73.
- On Windows the sandbox does not hide world-readable files from a renderer (ADR 0028).
- Some malformed HTML crashes the parser, which ends that site's renderer process (M3-43).
- Capability types in `spiral-context` are compile-time discipline with no runtime enforcement.

Enforcement is deterministic and browser-side, model output is treated as untrusted input, and release notes will say precisely what is enforced.

## Scope

We want reports against these surfaces, roughly in impact order:

**High priority**

- Memory-safety bugs in the parser/layout/JS path (Fmt, Gyre, Vortex), which process untrusted content.
- IPC framing/deserialisation bugs, including any transport path that skips the length checks.
- Sandbox escape, or any way for a renderer to open its own connection; same-origin policy bypasses and cross-origin leaks; any filter/dial or origin-parsing divergence.
- TLS/certificate validation bypasses, and any path that accepts plaintext where it should not.
- CI/runner safety: anything that would run untrusted code on a self-hosted runner, widen workflow permissions, persist credentials, or unpin an action.

**Medium priority**

- JS engine correctness failures with security impact (e.g. prototype pollution escaping the object model); selector/parser injection that bypasses content policy on the fetch path.
- Cookie/storage partition, quota, persistence, or scope errors.
- Navigation races that let a renderer read what it shouldn't.
- Authority crossings by design: anything, in current code or proposed designs, that lets model output (agent *or* adviser) permit, block, or cause an action, or lets agent egress escape the grant-and-ledger model. Early reports here help shape the design.

**Low priority**

- Information disclosure through error paths (panics, logs, crash dumps); performance regressions that hint at algorithmic weaknesses.

**Out of scope:** unreachable vulnerabilities in dependencies (report upstream; `cargo deny` tracks advisories in CI); speculative academic attacks with no demonstrated impact; resource-exhaustion DoS via unbounded tabs/memory (pre-alpha, no shipped tab surface yet); phishing/social engineering (we ship no anti-phishing features to bypass). And one that matters to our design: merely prompt-injecting the future adviser into *saying* something foolish is not, by itself, a vulnerability, the adviser holds no authority. Show us words crossing into *action*: a permission granted, a block imposed, or egress that was not recorded.

## Acknowledgements

Reporters who consent are thanked in the relevant advisory. Thank you to anyone who reports a problem responsibly.
