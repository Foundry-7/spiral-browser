# Security Policy

> **Spiral is a web browser.** An unpatched browser vulnerability can put every user at risk before a fix ships. We take security reports seriously, and we keep the disclosure process private until a fix is ready.
>
> Spiral is **private by default**: no telemetry, no phone-home, and origin-partitioned storage. The security posture below describes what is actually enforced today — including where enforcement does not exist yet — rather than the target design.

---

## Supported versions

The current alpha line is supported with security updates. Once a stable release ships, only the latest minor version of the latest major version will receive security patches.

| Version | Supported          |
|---------|--------------------|
| `main` (latest) | :white_check_mark: |
| Tagged releases at `>= 1.0.0` | :white_check_mark: (latest minor only) |
| Tagged releases at `< 1.0.0` | :x: |

> **Until Spiral ships a `1.0.0` release, security support is for the `main` branch only.** Pre-1.0 tags are reference points, not supported versions. Phasing is described in [`PLAN.md`](PLAN.md).

---

## Current security posture (honest version)

Pre-alpha candour, mirroring [`docs/architecture.md`](docs/architecture.md) § "Security posture":

- **Zero `unsafe` in `crates/*/src`** as of the 2026-12-16 audit (a dated audit, not a timeless claim); engine crates must keep it that way.
- **No hand-rolled cryptography.** `spiral-crypto` is the single entry point wrapping vetted crates (`sha2`, `getrandom`); no other crate imports them directly.
- **IPC framing is bounds-checked.** Length-prefixed `postcard` framing (bincode was retired in M0-04) checks frame length before deserialisation, and recv paths reject frames over 64 MiB. `decode_message` itself takes a pre-sliced buffer, so any new transport must cap peer-supplied lengths before reading — reports of a path that does not are in scope.
- **Storage is partitioned.** `spiral-storage` keys storage by origin, and third-party storage additionally by embedding top-level site, under unified per-partition quotas. Cross-partition leakage, or one partition exhausting another's quota, is in scope (below).
- **Runner and supply-chain controls.** CI runs only on GitHub-hosted ephemeral runners — never a self-hosted runner — so fork-PR code executes on disposable VMs with `contents: read` permissions and no persisted credentials. Actions are pinned to commit SHAs (repo setting `sha_pinning_required`), `cargo deny` (licences/advisories/bans/sources) is a required check, and `main` requires `check` + `deny` + `review/cross-vendor` from a different-maker reviewer. CodeQL code scanning, secret scanning, and push protection are enabled; there are no secrets in workflows.

**Not security boundaries today** — descriptions of these as protection would themselves be bugs worth reporting:

- `spiral-sandbox` applies nothing (it logs and sets a flag). Real OS profiles land with M2-13; per-site process isolation is the default for untrusted content (ADR 0008/0011 — the shared-everything slope gate failed measurement).
- `spiral-context` capability types are compile-time discipline with **no runtime enforcement** (ADR 0008). They must never be relied on as a boundary in code or claims.
- Pillar 1 (agent capability grants, approvals, egress ledger) and the ADR 0013 advisory copilot are **not built yet** (M2-18/M2-19). When they land, grants will be deterministic and browser-enforced, model output will be untrusted input, and the adviser will hold no authority — reports that show authority crossing either boundary will be treated as high priority.

---

## In-scope vulnerabilities

We are interested in reports against the following surfaces, ordered by user-impact:

### High priority

1. **Memory safety bugs in the parser path** — Fmt (`spiral-fmt`), Gyre (`spiral-gyre`), Vortex (`spiral-vortex`).
2. **Memory safety bugs in the IPC layer** — `spiral-ipc` length-prefixed `postcard` framing, including deserialisation of peer-supplied frames without the pre-decode length checks (and 64 MiB cap) the transports are required to apply.
3. **Sandbox escape** — `spiral-sandbox` (currently a placeholder that enforces nothing; real OS profiles land with M2-13, with per-site process isolation as the default for untrusted content — see `docs/architecture.md`, ADR 0008).
4. **Same-origin policy bypass** — any cross-origin data leak across the Browser Process ↔ Renderer boundary, including `spiral-context` origin identity and the single-owner `Url` (`spiral-core`, ADR 0012) that network dialling and the Filter now share: a filter/dial parsing divergence is a security bug, as M2-02 demonstrated.
5. **TLS / certificate validation bypass** — `spiral-crypto`, `spiral-net`, `spiral-network`. HTTPS is not wired yet (`https://` is rejected explicitly pending M2-10), so today this item covers the planned rustls design and any code path that accepts plaintext where the slice claims otherwise.
6. **CI / runner safety** — workflow changes that run fork-PR code on a self-hosted runner, widen permissions beyond `contents: read`, persist credentials, or unpin an action. Ephemeral GitHub-hosted runners only; this is a hard rule (`AGENTS.md` §6).

### Medium priority

7. **Vortex correctness issues** — engine conformance failures that lead to security-relevant behaviour (e.g. prototype pollution that escapes the `Object` model).
8. **CSS selector parser correctness** — selector injection that bypasses the Filter policy on the fetch path. Cosmetic filtering is unwired today (Pillar 3 is default-OFF until its gate passes), so cosmetic-only reports are design-stage input, still welcome.
9. **Capability-typing honesty** — any code or claim that treats `spiral-context` capability types as runtime enforcement. Per ADR 0008 they are internal discipline, not a boundary; a report that shows real reliance on them is a design bug we want before Pillar 1 (M2-18) builds enforcement on top.
10. **Cookie / storage handling** — leak, persistence, partition, quota, or scope error in `spiral-storage` (origin + embedding-site partitioning, unified per-partition quotas) or any future cookie surface.
11. **Navigation race conditions** — races that let a renderer read resources it should not.
12. **Agent / adviser authority crossing (design stage)** — designs or code in which model output (agent or advisory copilot, ADR 0013) can permit, block, or cause an action, or in which egress escapes the grant/ledger model of Pillar 1. Neither is built yet; early reports shape the design.

### Low priority

13. **Information disclosure in error paths** — non-crashing leaks via panic messages, log lines, or crash dumps.
14. **Performance regressions with security implications** — slow paths that suggest algorithmic weaknesses.

---

## Out-of-scope

- **Vulnerabilities in vendored dependencies** that are not reachable from Spiral's code. We run `cargo deny` in CI; report upstream.
- **Speculative academic attacks** with no demonstrated impact. We track the academic literature (e.g. Spectre, Rowhammer) but a paper is not a vulnerability report.
- **Denial of service** via unbounded tab count or memory consumption. Spiral is pre-alpha with no shipped tab surface; bounds land with the windowed browser (M3 in `PLAN.md`).
- **Phishing / social engineering.** Spiral ships no anti-phishing features in the engine.
- **Prompt injection of advisory output by itself.** The ADR 0013 adviser holds no authority at any tier, so page content talking it into saying something foolish is not, alone, a vulnerability. A report must show the words crossing into authority — an action permitted, blocked, or taken, or egress unledgered (item 12 above).

---

## Reporting a vulnerability

**Please do not file a public GitHub issue for suspected security vulnerabilities.** A public issue gives attackers a roadmap before a fix ships.

Report privately via one of the following channels:

1. **GitHub private vulnerability reporting:** open a draft advisory on this repository (Security tab → Report a vulnerability). This is the only channel until a dedicated security address exists; it scopes the conversation to the reporter, the maintainers, and any co-ordinated disclosure partners.

Please include:

- A clear description of the issue and the security impact.
- A reproducer (failing test, proof-of-concept, or step-by-step instructions).
- The commit hash or version tag where you observed the issue.
- Your name and affiliation (or "anonymous") for the acknowledgement in the security advisory.

---

## Response timeline

We aim to:

- **Acknowledge** new reports within **3 business days**.
- **Triage** (confirm / decline / ask for more info) within **10 business days**.
- **Ship a fix** for confirmed issues within **90 days** for high-priority reports. The fix lands on `main` and is included in the next tagged release.
- **Co-ordinate disclosure** with the reporter on the public advisory timing. The default is "ship the fix, then publish the advisory 14 days later."

We may deviate from this timeline for issues that require upstream co-ordination (e.g. a bug in rustls, hyper, or Vello). We will keep the reporter informed.

---

## Security advisories

Published security advisories live at `https://github.com/Foundry-7/spiral-browser/security/advisories`. Subscribe to the repository's "Security" tab to get notifications for new advisories.

---

## Security-related ADRs and design documents

Live ADRs in [`docs/decisions/`](docs/decisions/):

- [`0008-bets-and-pillars.md`](docs/decisions/0008-bets-and-pillars.md) — the three pillars and security-claims discipline: capability types are not a boundary; agent-safety claims state the bound, never prevention.
- [`0011-bet1-bet4-measurement-programme.md`](docs/decisions/0011-bet1-bet4-measurement-programme.md) — pre-registered gate outcomes (slope and accounting FAILs) behind the per-site-process default.
- [`0012-url-single-ownership.md`](docs/decisions/0012-url-single-ownership.md) — one WHATWG `Url` backs dialling, `Origin::parse`, and the Filter; the divergence it fixed was a security bug.
- [`0013-advisory-copilot-architecture.md`](docs/decisions/0013-advisory-copilot-architecture.md) — adviser authority never moves tiers; deterministic facts core, model voice substitutable, output untrusted.

Pre-consolidation ADRs are archived under `archive/2026-06-pre-consolidation/docs/decisions/`:

- `0002-vortex-from-scratch.md` — Vortex is a from-scratch JS engine, with the safe-Rust constraint as a first-class design property.
- `0005-filter-hook-architecture.md` — Filter policy runtime; the compile-time policy integration design.
- `0006-browser-image-decoder-dep.md` — Image-decoder dependency decision.
- `archive/2026-06-pre-consolidation/root/ARCHITECTURE.md` § 7 — Security model (process isolation, IPC framing, TLS, capability-typed context).
- `archive/2026-06-pre-consolidation/spiral-rules/rules/unsafe-standards.md` — The `unsafe` rule for the codebase. Every `unsafe` block has a safety comment.
- `archive/2026-06-pre-consolidation/spiral-rules/rules/coding-standards.md` — The general coding standards (live summary in `AGENTS.md` §6).

---

## Security tooling in CI

- `cargo deny check` — licence, advisory, ban, and source policy (the `deny` CI job).
- `scripts/audit-orphan-exports.sh` — every `pub` symbol has a consumer outside its crate (part of the `check` CI job, incl. `--tool-coverage`: every `scripts/` tool is named in the live SSOT).
- `scripts/audit-doc-drift.sh` — live-SSOT invariants (part of the `check` CI job).
- `cargo clippy -- -D warnings` and the full test suite run in the `check` job on every push to `main` and every same-repo PR.

GitHub-side settings (PR #53 batch): secret scanning with push protection, CodeQL default setup, and private vulnerability reporting are enabled; the repository requires action SHA pinning and never stores secrets in workflows. A weekly scheduled workflow (`.github/workflows/scheduled.yml`) re-runs the compliance harnesses and `cargo deny`. Branch protection on `main` requires the `check`, `deny`, and `review/cross-vendor` statuses — every merge is reviewed by a different maker's model than its author's.

The full pipeline is at [`.github/workflows/ci.yml`](.github/workflows/ci.yml).

---

## Acknowledgements

We thank the reporters who help us keep Spiral safe. Reporters who consent to acknowledgement are listed in the relevant security advisory.
