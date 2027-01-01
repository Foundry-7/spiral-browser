---
id: M3-33
title: Advisory voice enablement in shell — Tier 1/Tier 2 opt-in, Tier 0 default
status: todo
branch:
agent:
depends_on:
  - M3-01
  - M3-20
owns:
  - crates/spiral-browser/src/settings.rs
  - crates/spiral-browser/src/shell.rs
  - crates/spiral-browser/tests/advisory_voice.rs
  - crates/spiral-agent/
  - docs/decisions/
  - tasks/M3-33-advisory-voice-enablement.md
  - tasks/M3-134-window-advisory-voice-wiring.md
  - tasks/M3-135-re-home-advisory-voice-runtime.md
accept:
  - "cargo test -p spiral-agent -p spiral-browser"
  - "cargo test -p spiral-browser --test advisory_voice"
  - "bash scripts/audit-doc-drift.sh"
  - "just check"
---

# M3-33 — Advisory voice enablement (Tier 1/Tier 2 opt-in, Tier 0 default)

The voice spikes are done and gated: Tier 1 revived in
permissive String mode (ADR 0025, 24/24 verified through the
claim-verified path) and Tier 2's Bonsai 1-bit 4B passes every
gate as the recommended component (ADR 0026). Neither is wired
into the shell as a user choice today. This task wires what
exists behind settings; it adds no new model capability and no
corpus work (M3-32 is the pattern-measurement spike).

Claimed only through the `STATE.md` §Next wave queue
(ADR 0033); this ticket does not jump integration waves and is
not a Gate M3 criterion.

**Scope:** settings-data toggles over the M3-01 settings store —
Tier 0 templates remain the default everywhere; Tier 1
(permissive String mode, ADR 0025) is opt-in on macOS and a
typed `Unavailable` elsewhere, never a silent fallback
(ADR 0024 contract); Tier 2 (Bonsai 1-bit 4B, ADR 0026) is
opt-in component download on platforms without Tier 1, pinned
by revision + SHA-256 and verified before load, with a remove
path and storage accounting. Every voice keeps the ADR 0016
contract unchanged: claims verified against Tier 0 facts
before display, whole-output refusal on any bad claim,
template fallback, kill switch back to Tier 0 in settings.
Headless CI uses loopback/mock providers only — the download
path is never exercised in CI (Tier 3 pattern, ADR 0016);
platforms without a runner record a manual-test record in
the PR instead.

**Non-scope:** the settings-widgets UX (`docs/product-
feature-map.md` §7, M4 candidate — this task wires settings
data and shell behaviour behind the existing settings
patterns only); Copilot+/Phi Silica evaluation (§7 candidate,
hardware-gated); pattern families (M3-32).

**Exit:** `advisory_voice` shell test green per available
platform job; opt-in defaults and kill switch covered by
test; download verification failure leaves Tier 0 running
and surfaces an error, never a degraded voice.

## Reachability

`spiral-browser` binary (`--window` shell) → settings surface
(`settings.rs`) → `AdvisoryVoice` selection in `shell.rs` →
Tier 0 default / Tier 1 shim (macOS, opt-in) / Tier 2 component
(opt-in download, verified before load) → claim-verified
display with template fallback. The full settings-widgets UX
stays the §7 M4 candidate; this task reaches the voices
through the existing settings patterns only.
