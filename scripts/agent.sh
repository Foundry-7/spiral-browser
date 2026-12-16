#!/usr/bin/env bash
# Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
# Headless agent runner (macOS/Linux). Thin wrapper over scripts/agent/agent.mjs.
#   bash scripts/agent.sh run <task-id> --agent auto|claude|codex|opencode [--model <id>] [--reasoning <level>] [--timeout 90] [--no-verify-run] [--dry-run]
#   bash scripts/agent.sh fix 12 --agent auto|claude|codex|opencode [--model <id>] [--timeout 90] [--no-verify-run] [--dry-run]
#   bash scripts/agent.sh review 12 --agent auto|codex [--effort review_docs|review|review_critical] [--timeout 30] [--dry-run] [--allow-heavy-review]
#   bash scripts/agent.sh ship 12 [--wait] [--dry-run]
#   bash scripts/agent.sh usage
#   bash scripts/agent.sh spend
set -euo pipefail
cd "$(dirname "$0")/.."
exec node scripts/agent/agent.mjs "$@"
