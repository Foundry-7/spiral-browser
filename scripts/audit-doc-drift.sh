#!/usr/bin/env bash
# scripts/audit-doc-drift.sh — live-SSOT invariant checks (post-consolidation).
#
# Replaces the June 2026 818-line drift script (archived) with the five
# invariants the Last Light-style process actually depends on:
#   ssot      AGENTS.md < 24 KB; STATE/PLAN/docs/architecture exist
#   tasks     every tasks/*.md has id/status/owns/accept in frontmatter;
#             status is a known value; claimed tasks name a branch
#   owner     no live file references the pre-transfer owner URL or your-org
#   vendored  no tracked node_modules or .miton state
#   toolchain rust-toolchain.toml exists
#
# Usage: bash scripts/audit-doc-drift.sh [check]
# Exit: 0 clean, 1 drift, 2 usage error.
set -u
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" || exit 2
target="${1:-}"
FINDINGS=""
note() { FINDINGS="${FINDINGS}$1:$2: $3
"; }

check_ssot() {
  local f
  for f in STATE.md PLAN.md AGENTS.md docs/architecture.md docs/decisions/README.md; do
    [ -f "$f" ] || note "$f" 1 "missing live SSOT file"
  done
  if [ -f AGENTS.md ]; then
    local sz; sz=$(wc -c < AGENTS.md | tr -d ' ')
    [ "$sz" -le 24576 ] || note AGENTS.md 1 "AGENTS.md is ${sz} bytes (> 24576 limit); move depth to PLAN.md or docs/"
  fi
}

check_tasks() {
  local f id status owns accept branch
  field() { # frontmatter scalar: text after first colon, quotes stripped
    awk -v k="$1:" '/^---$/{c++; next} c==1 && index($0,k)==1 {sub(/^[^:]*:[[:space:]]*/,""); gsub(/"/,""); print; exit}' "$2"
  }
  for f in tasks/*.md; do
    [ -f "$f" ] || continue
    id=$(field id "$f")
    status=$(field status "$f")
    owns=$(awk '/^---$/{c++; next} c==1 && /^owns:/{print "yes"; exit}' "$f")
    accept=$(awk '/^---$/{c++; next} c==1 && /^accept:/{print "yes"; exit}' "$f")
    branch=$(field branch "$f")
    [ -n "$id" ] || note "$f" 1 "task frontmatter missing id:"
    [ -n "$owns" ] || note "$f" 1 "task frontmatter missing owns:"
    [ -n "$accept" ] || note "$f" 1 "task frontmatter missing accept:"
    case "$status" in
      todo|claimed|blocked|done) ;;
      *) note "$f" 1 "unknown task status '${status}' (want todo|claimed|blocked|done)" ;;
    esac
    if [ "$status" = "claimed" ] && [ -z "$branch" ]; then
      note "$f" 1 "claimed task must name its branch: in frontmatter"
    fi
  done
}

check_owner() {
  local hits
  hits=$(/usr/bin/git grep -n "foundryseven/spiral-browser" -- ':!archive' ':!scripts/doctor.sh' ':!scripts/audit-doc-drift.sh' 2>/dev/null || true)
  [ -z "$hits" ] || note README.md 1 "live files reference the pre-transfer owner URL: $(printf '%s' "$hits" | head -1)"
  hits=$(/usr/bin/git grep -n "your-org" -- ':!archive' ':!scripts/doctor.sh' ':!scripts/audit-doc-drift.sh' 2>/dev/null || true)
  [ -z "$hits" ] || note Cargo.toml 1 "placeholder your-org still present: $(printf '%s' "$hits" | head -1)"
}

check_vendored() {
  local hits
  hits=$(/usr/bin/git ls-files | grep -E '(^|/)node_modules/|\.miton/' || true)
  [ -z "$hits" ] || note .gitignore 1 "tracked vendored/tool state present: $(printf '%s' "$hits" | head -1)"
}

check_toolchain() {
  [ -f rust-toolchain.toml ] || note rust-toolchain.toml 1 "missing toolchain pin"
}

ALL="ssot tasks owner vendored toolchain"
run_one() {
  case "$1" in
    ssot) check_ssot ;; tasks) check_tasks ;; owner) check_owner ;;
    vendored) check_vendored ;; toolchain) check_toolchain ;;
    *) echo "error: unknown check '$1' (available: $ALL)" >&2; exit 2 ;;
  esac
}
if [ -n "$target" ]; then run_one "$target"; else for c in $ALL; do run_one "$c"; done; fi

if [ -z "$FINDINGS" ]; then
  if [ -n "$target" ]; then echo "  $target          OK"
  else echo "OK: 0 doc-drift findings across $(printf '%s' "$ALL" | wc -w | tr -d ' ') check(s)."; fi
  exit 0
fi
n=$(printf '%s' "$FINDINGS" | grep -c .)
if [ -n "$target" ]; then echo "  $target          DRIFT ($n finding(s)):"
else echo "FAIL: $n doc-drift finding(s):"; fi
printf '%s' "$FINDINGS" | sed 's/^/  - /'
exit 1
