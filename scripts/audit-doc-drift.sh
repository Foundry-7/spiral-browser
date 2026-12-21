#!/usr/bin/env bash
# scripts/audit-doc-drift.sh — live-SSOT invariant checks (post-consolidation).
#
# Replaces the June 2026 818-line drift script (archived) with the
# invariants the Last Light-style process actually depends on:
#   ssot      AGENTS.md < 24 KB; STATE/PLAN/docs/architecture exist
#   tasks     every tasks/*.md has id/status/owns/accept in frontmatter;
#             status is a known value; claimed tasks name a branch
#   owner     no live file references the pre-transfer owner URL or your-org
#   vendored  no tracked node_modules or .miton state
#   toolchain rust-toolchain.toml exists
#   links     relative Markdown links in live files resolve to real paths
#   accept    todo/claimed tasks carry at least one task-specific accept
#             entry (not only generic gates like `just check` or a bare
#             `cargo test -p <crate>`) and a `## Reachability` section
#             (design audit 2026-12-21, P2/P3)
#   gates     a claimed/blocked/done task of phase M<n> (n >= 3) needs
#             gates/M<n-1>.md at `status: passed`, or `waived` with a
#             `waiver:` ADR that exists (P4); gate files use known values
#   claims    front-door docs (README.md, SECURITY.md) carry no retired
#             claim from the table in check_claims
#
# Usage: bash scripts/audit-doc-drift.sh [check]
# Exit: 0 clean, 1 drift, 2 usage error.
set -u
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" || exit 2
target="${1:-}"
FINDINGS=""
note() { FINDINGS="${FINDINGS}$1:$2: $3
"; }

# Portable tool resolution (macOS, Linux, Windows Git Bash): system git
# on Darwin, PATH git elsewhere; python3 then python, probe-verified so
# stubs (e.g. the Microsoft Store python3 shim) do not count.
resolve_git() {
  if [ "$(uname -s 2>/dev/null || echo unknown)" = "Darwin" ] && [ -x /usr/bin/git ]; then
    printf '%s' /usr/bin/git
    return 0
  fi
  command -v git 2>/dev/null || true
}
resolve_python() {
  local cand
  for cand in python3 python; do
    if command -v "$cand" >/dev/null 2>&1 && "$cand" --version >/dev/null 2>&1; then
      command -v "$cand"
      return 0
    fi
  done
  return 1
}
GIT_BIN=$(resolve_git)
PYTHON_BIN=$(resolve_python || true)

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
    awk -v k="$1:" '/^---$/{c++; next} c==1 && index($0,k)==1 {sub(/^[^:]*:[[:space:]]*/,""); n=length($0); f=substr($0,1,1); l=substr($0,n,1); if ((f=="\"" || f==sprintf("%c",39)) && (l=="\"" || l==sprintf("%c",39))) $0=substr($0,2,n-2); print; exit}' "$2"
  }
  has_list() { # frontmatter list key has at least one "- item" before the next key
    awk -v k="$1:" '/^---$/{c++; next} c==1 && index($0,k)==1 {saw=1; next} c==1 && saw && /^[[:space:]]*-[[:space:]]/ {print "yes"; exit} c==1 && saw && /^[^[:space:]-]/ {saw=0}' "$2"
  }
  for f in tasks/*.md; do
    [ -f "$f" ] || continue
    id=$(field id "$f")
    status=$(field status "$f")
    owns=$(has_list owns "$f")
    accept=$(has_list accept "$f")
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

# Frontmatter helpers shared by the task and gate checks.
fm_field() { # frontmatter scalar: text after first colon, quotes stripped
  awk -v k="$1:" '/^---$/{c++; next} c==1 && index($0,k)==1 {sub(/^[^:]*:[[:space:]]*/,""); n=length($0); f=substr($0,1,1); l=substr($0,n,1); if ((f=="\"" || f==sprintf("%c",39)) && (l=="\"" || l==sprintf("%c",39))) $0=substr($0,2,n-2); print; exit}' "$2"
}
fm_list() { # frontmatter list items under key, one per line, quotes stripped
  awk -v k="$1:" '/^---$/{c++; next} c==1 && index($0,k)==1 {saw=1; next} c==1 && saw && /^[[:space:]]*-[[:space:]]/ {sub(/^[[:space:]]*-[[:space:]]*/,""); n=length($0); f=substr($0,1,1); l=substr($0,n,1); if ((f=="\"" || f==sprintf("%c",39)) && (l=="\"" || l==sprintf("%c",39))) $0=substr($0,2,n-2); print; next} c==1 && saw && /^[^[:space:]-]/ {saw=0}' "$2"
}

# An accept entry is generic when it would pass whether or not the
# task's own goal is reached: the project gates, or a crate- or
# workspace-wide test run with no test filter (any mix of scope and
# build flags, no `--test <name>`, no name filter, no harness path).
# Entries are whitespace-normalised before matching.
CARGO_TEST_SCOPE='( --locked| --workspace| --lib| --bins| --tests| --all-targets| --all-features| --release| --no-fail-fast| -q| --quiet| (-p|--package) [A-Za-z0-9_-]+)*'
GENERIC_ACCEPT="^(just check|just deny|just test|cargo deny check|bash scripts/doctor\.sh|bash scripts/audit-doc-drift\.sh|cargo test${CARGO_TEST_SCOPE}( --)?)$"

check_accept() {
  local f status item specific
  for f in tasks/*.md; do
    [ -f "$f" ] || continue
    status=$(fm_field status "$f")
    case "$status" in todo|claimed) ;; *) continue ;; esac
    specific=""
    while IFS= read -r item; do
      [ -n "$item" ] || continue
      item=$(printf '%s' "$item" | tr -s '[:space:]' ' ' | sed 's/^ //; s/ $//')
      printf '%s' "$item" | grep -Eq "$GENERIC_ACCEPT" || { specific=yes; break; }
    done < <(fm_list accept "$f")
    [ -n "$specific" ] || note "$f" 1 "accept: has only generic gates; add a task-specific check that proves the stated exit (AGENTS.md section 4)"
    grep -q '^## Reachability' "$f" || note "$f" 1 "missing '## Reachability' section: the planned call path from the binary, or the task that wires it (AGENTS.md section 4)"
  done
}

check_gates() {
  local f id status phase prev gate gstatus waiver
  for f in gates/*.md; do
    [ -f "$f" ] || continue
    gstatus=$(fm_field status "$f")
    case "$gstatus" in
      pending|passed|waived) ;;
      *) note "$f" 1 "unknown gate status '${gstatus}' (want pending|passed|waived)" ;;
    esac
    if [ "$gstatus" = "waived" ]; then
      waiver=$(fm_field waiver "$f")
      if [ -z "$waiver" ] || [ ! -f "$waiver" ]; then
        note "$f" 1 "waived gate must name an existing waiver ADR (waiver: docs/decisions/NNNN-*.md)"
      fi
    fi
  done
  for f in tasks/*.md; do
    [ -f "$f" ] || continue
    status=$(fm_field status "$f")
    case "$status" in claimed|blocked|done) ;; *) continue ;; esac
    id=$(fm_field id "$f")
    phase=$(printf '%s' "$id" | sed -n 's/^M\([0-9][0-9]*\)-.*/\1/p')
    [ -n "$phase" ] && [ "$phase" -ge 3 ] || continue
    prev=$((phase - 1))
    gate="gates/M${prev}.md"
    if [ ! -f "$gate" ]; then
      note "$f" 1 "phase M${phase} work needs $gate (passed or waived) before it is claimed"
      continue
    fi
    gstatus=$(fm_field status "$gate")
    case "$gstatus" in
      passed|waived) ;;
      *) note "$f" 1 "phase M${phase} work is claimed but $gate is '${gstatus}': pass it or record a waiver ADR first" ;;
    esac
  done
}

# Retired front-door claims: pattern<TAB>why. Add a row when STATE
# records a capability that a front-door sentence still denies, or a
# claim the code no longer supports. Case-insensitive ERE.
RETIRED_CLAIMS='no windowed shell	the M3-01 windowed shell landed (PR #108)
HTTP/1\.1 today	HTTPS, DNS and TLS landed in M2-10 (PR #56)
agent-safety grants and advisory copilot described in the README are in design	the enforcement gate and MCP bridge landed (M2-18, M2-21)'

# Tripwire, not a parser: line-based, first hit per pattern, so a
# retired claim split across lines is not caught. Reviewers still own
# front-door accuracy; this only stops the known phrases returning.
check_claims() {
  local f pattern why line
  for f in README.md SECURITY.md; do
    [ -f "$f" ] || continue
    while IFS='	' read -r pattern why; do
      [ -n "$pattern" ] || continue
      line=$(grep -niE -- "$pattern" "$f" | head -1 | cut -d: -f1)
      [ -z "$line" ] || note "$f" "$line" "retired claim '${pattern}': ${why}"
    done < <(printf '%s\n' "$RETIRED_CLAIMS")
  done
}

check_owner() {
  local hits rc
  if [ -z "$GIT_BIN" ] || ! "$GIT_BIN" --version >/dev/null 2>&1; then
    note scripts/audit-doc-drift.sh 1 "working git missing; owner-URL check cannot run (install git; on Windows use Git Bash)"
    return
  fi
  # git grep exits 0 on match, 1 on no match, >1 on error: only the
  # no-match case may pass silently.
  rc=0; hits=$("$GIT_BIN" grep -n "foundryseven/spiral-browser" -- ':!archive' ':!scripts/doctor.sh' ':!scripts/audit-doc-drift.sh' 2>/dev/null) || rc=$?
  if [ "$rc" -gt 1 ]; then note scripts/audit-doc-drift.sh 1 "owner-URL git grep failed (exit $rc)"
  elif [ -n "$hits" ]; then note "$(printf '%s' "$hits" | head -1 | cut -d: -f1)" 1 "live files reference the pre-transfer owner URL: $(printf '%s' "$hits" | head -1)"; fi
  rc=0; hits=$("$GIT_BIN" grep -n "your-org" -- ':!archive' ':!scripts/doctor.sh' ':!scripts/audit-doc-drift.sh' 2>/dev/null) || rc=$?
  if [ "$rc" -gt 1 ]; then note scripts/audit-doc-drift.sh 1 "your-org git grep failed (exit $rc)"
  elif [ -n "$hits" ]; then note "$(printf '%s' "$hits" | head -1 | cut -d: -f1)" 1 "placeholder your-org still present: $(printf '%s' "$hits" | head -1)"; fi
}

check_vendored() {
  local hits
  if [ -z "$GIT_BIN" ] || ! "$GIT_BIN" --version >/dev/null 2>&1; then
    note scripts/audit-doc-drift.sh 1 "working git missing; vendored-state check cannot run (install git; on Windows use Git Bash)"
    return
  fi
  hits=$("$GIT_BIN" ls-files | grep -E '(^|/)node_modules/|\.miton/' || true)
  [ -z "$hits" ] || note .gitignore 1 "tracked vendored/tool state present: $(printf '%s' "$hits" | head -1)"
}

check_toolchain() {
  [ -f rust-toolchain.toml ] || note rust-toolchain.toml 1 "missing toolchain pin"
}

# Known limits: inline links only (no reference-style or multi-line
# links); untracked files are not checked (tracked-tree gate by design).
check_links() {
  local out hit
  if [ -z "$PYTHON_BIN" ]; then
    note scripts/audit-doc-drift.sh 1 "python3/python missing; links check cannot run (fix: install Python 3 — xcode-select --install on macOS, python3 package on Linux, python.org on Windows)"
    return
  fi
  if [ -z "$GIT_BIN" ] || ! "$GIT_BIN" --version >/dev/null 2>&1; then
    note scripts/audit-doc-drift.sh 1 "working git missing; links check cannot run (install git; on Windows use Git Bash)"
    return
  fi
  out=$("$PYTHON_BIN" - "$GIT_BIN" <<'PY'
import pathlib, re, subprocess, sys
files = subprocess.check_output([sys.argv[1], 'ls-files'], text=True).splitlines()
bad = []
for f in files:
    if not f.endswith('.md') or f.startswith('archive/'):
        continue
    p = pathlib.Path(f)
    for i, line in enumerate(p.read_text(errors='ignore').splitlines(), 1):
        for m in re.finditer(r'\[[^\]]*\]\(([^)]+)\)', line):
            url = m.group(1).strip().split('#')[0].split(' ')[0].strip('<>')
            if not url or url.startswith(('http://', 'https://', 'mailto:')):
                continue
            if not (p.parent / url).exists():
                bad.append(f"{f}:{i}: broken link -> {url}")
print("\n".join(bad))
PY
) || note scripts/audit-doc-drift.sh 1 "links check python failed"
  while IFS= read -r hit; do
    [ -n "$hit" ] || continue
    note "$(printf '%s' "$hit" | cut -d: -f1)" "$(printf '%s' "$hit" | cut -d: -f2)" "${hit#*:*: }"
  done <<EOF
$out
EOF
}

ALL="ssot tasks owner vendored toolchain links accept gates claims"
run_one() {
  case "$1" in
    ssot) check_ssot ;; tasks) check_tasks ;; owner) check_owner ;;
    vendored) check_vendored ;; toolchain) check_toolchain ;; links) check_links ;;
    accept) check_accept ;; gates) check_gates ;; claims) check_claims ;;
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
