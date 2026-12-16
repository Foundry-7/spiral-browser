# Decisions (ADRs)

New ADRs start at **0010** and live here. (0008 = three pillars
and bet dispositions; 0009 = Miton salvage grant and
dispositions.) One decision per file: `NNNN-short-title.md`,
structured as Context / Decision / Consequences plus a
"Wiring" note naming the task that implements it (template:
`archive/2026-06-pre-consolidation/docs/decisions/0000-template.md`).

Pre-consolidation ADRs 0000–0007 (template, CSS parser fork,
Vortex posture, Gyre rename, resolver trait, filter-hook
architecture, image-decoder dep, i18n bet) are preserved verbatim
under `archive/2026-06-pre-consolidation/docs/decisions/`. The
bot-architecture ADR (0010) was drafted on the archived
`feature/bot-infra-step-2.13` branch and never landed on `main`;
0008–0009 are now in use (pillars; Miton salvage); 0010 onward
is free on `main` (the bot draft does not reserve the number
there). Archived ADRs remain the record of why those choices
were made; where they conflict with `PLAN.md`, `PLAN.md` and
the newer ADR win.
