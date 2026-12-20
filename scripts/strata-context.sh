#!/usr/bin/env bash
# scripts/strata-context.sh — advisory context packet via Strata retrieval.
#
# Strata (sibling project at ~/Strata) indexes this repo's tracked files
# with hybrid BM25 + MLX dense retrieval. This wrapper prints a cited
# candidate packet for a task/query (~2K tokens at the default budget)
# instead of loading every SSOT file into a fresh session.
#
# ADVISORY ONLY: the packet is index hints, not authority. Verify every
# citation in the file it names; STATE.md / PLAN.md / AGENTS.md and the
# audit scripts override the packet wherever they disagree. If Strata is
# unavailable or unhealthy, this falls back to the always-relevant SSOT
# list and still exits 0 (usage errors exit 2).
#
# Usage:
#   bash scripts/strata-context.sh "<task or query>" [--chars N] [--rerank] [--search]
# Env:
#   STRATA_PROJECT  Strata checkout (default: /Users/james/Strata)
#   STRATA_DB       index DB (default: $STRATA_PROJECT/.index/strata.sqlite)
set -u
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" || exit 2

STRATA_PROJECT="${STRATA_PROJECT:-/Users/james/Strata}"
STRATA_DB="${STRATA_DB:-$STRATA_PROJECT/.index/strata.sqlite}"
case "$STRATA_DB" in /*) ;; *) STRATA_DB="$STRATA_PROJECT/$STRATA_DB" ;; esac

QUERY=""
CHARS=48000
RERANK=0
MODE="packet"
while [ $# -gt 0 ]; do
  case "$1" in
    --chars) CHARS="${2:?--chars needs a value}"; shift 2 ;;
    --rerank) RERANK=1; shift ;;
    --search) MODE="search"; shift ;;
    -h|--help)
      echo "usage: bash scripts/strata-context.sh \"<task or query>\" [--chars N] [--rerank] [--search]"
      exit 2 ;;
    *)
      if [ -z "$QUERY" ]; then QUERY="$1"; else QUERY="$QUERY $1"; fi
      shift ;;
  esac
done
if [ -z "$QUERY" ]; then
  echo "usage: bash scripts/strata-context.sh \"<task or query>\" [--chars N] [--rerank] [--search]" >&2
  exit 2
fi

fallback() {
  echo "STRATA FALLBACK (Strata unavailable: $1)"
  echo "Always-relevant SSOT files — read these first:"
  for f in STATE.md PLAN.md AGENTS.md docs/architecture.md docs/decisions/README.md; do
    [ -f "$f" ] && echo "  $f"
  done
}

UV="$(command -v uv 2>/dev/null || true)"
[ -n "$UV" ] || { [ -x "$HOME/.local/bin/uv" ] && UV="$HOME/.local/bin/uv"; }
if [ -z "$UV" ] || [ ! -d "$STRATA_PROJECT/src/strata" ] || [ ! -f "$STRATA_DB" ]; then
  fallback "project, index DB, or uv not found under $STRATA_PROJECT"
  exit 0
fi

echo "STRATA $MODE (advisory retrieval — verify citations; SSOT + audits are ground truth)"
echo "query: $QUERY"
echo

RERANK_ARGS=""
[ "$RERANK" = "1" ] && RERANK_ARGS="--rerank"
if [ "$MODE" = "search" ]; then
  OUT="$(cd "$STRATA_PROJECT" && "$UV" run --extra rerank strata search --db "$STRATA_DB" --mode hybrid $RERANK_ARGS "$QUERY" 2>/dev/null)"
else
  OUT="$(cd "$STRATA_PROJECT" && "$UV" run --extra rerank strata packet --db "$STRATA_DB" --chars "$CHARS" $RERANK_ARGS "$QUERY" 2>/dev/null)"
fi
RC=$?
if [ $RC -ne 0 ] || [ -z "$OUT" ]; then
  fallback "strata command failed (exit $RC)"
  exit 0
fi
printf '%s\n' "$OUT"
