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

- **Safe Rust, end to end.** Engine code carries no `unsafe`, verified by audit in December 2026 and kept that way by rule; CI runs clippy with warnings denied plus the full test suite on every change.
- **No hand-rolled cryptography.** One small wrapper crate fronts the vetted `sha2` and `getrandom` libraries; nothing else in the tree touches crypto primitives directly.
- **Bounds-checked IPC.** Browser↔renderer messages use length-prefixed framing that checks lengths before deserialisation and rejects oversized frames (64 MiB cap), peer-supplied bytes never reach a decoder unchecked.
- **Partitioned storage.** Web storage is keyed by origin, and third-party storage additionally by embedding top-level site, under unified per-partition quotas, so one tracker's data can't correlate across unrelated sites, and one site can't exhaust another's quota.
- **Supply chain.** `cargo deny` gates licences, advisories, and banned crates as a required check; GitHub Actions are pinned to commit SHAs; CI runs only on ephemeral GitHub-hosted runners (fork-PR code executes on disposable VMs with read-only permissions and no persisted credentials, never on a self-hosted machine); the only workflow secrets are the review bot's, held in a protected `pr-review` environment, and the bot never posts the required review status on contributor PRs (ADR 0029 amendment); secret scanning with push protection and CodeQL are enabled; and every merge lands only after independent review.
- **One URL parser everywhere.** Network dialling, origin identity, and content policy share a single WHATWG URL implementation. The filter/dial parsing divergence this replaced was exactly the kind of bug where policy and enforcement quietly disagree. Sharing one parser removes that disagreement.

**Not enforced yet.** Spiral is pre-alpha, and this part matters. What *is* enforced today: untrusted pages are fetched, parsed and rendered inside per-site renderer processes, never the browser process (M3-19); and the agent bridge derives each call's trust from the page it acts on (failing closed on unknown origins), with the loopback MCP transport authenticated by a per-launch bearer token (M3-20). What is *not* yet enforced: the shell does not yet install the HSTS, mixed-content and CSP policy suite on the navigation path (M3-22); no OS sandbox is applied to spawned renderers — the macOS deny-default Seatbelt profile is proven (M3-25) but the spawn wiring, and the Linux and Windows applicators, are pending (M3-08). Capability types in `spiral-context` are compile-time discipline with no runtime enforcement. Enforcement will be deterministic and browser-side, model output is treated as untrusted input, and release notes will say precisely what is enforced.

## Scope

We want reports against these surfaces, roughly in impact order:

**High priority**

- Memory-safety bugs in the parser/layout/JS path (Fmt, Gyre, Vortex), which process untrusted content.
- IPC framing/deserialisation bugs, including any transport path that skips the length checks.
- Sandbox escape, once profiles exist; same-origin policy bypasses and cross-origin leaks; any filter/dial or origin-parsing divergence.
- TLS/certificate validation bypasses. (HTTPS wiring is still landing. Today this covers the design and any path that accepts plaintext where it should not.)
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
