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
#
# Docs against the code, tasks and gates (scripts/doc_drift_facts.py).
# "Front-door docs" are README, SECURITY, CONTRIBUTING, AGENTS, PLAN,
# docs/architecture.md and docs/product-feature-map.md:
#   claims      no front-door doc repeats a retired claim (RETIRED table)
#   decisions   ADR numbers are unique, titled, indexed, and every ADR a
#               front-door doc cites exists
#   gate-rows   a gate row is Met exactly when its tasks are done
#   crates      every crate has a row in docs/architecture.md and
#               AGENTS.md, no row names a missing crate, counts agree
#   pending     no sentence calls work unfinished when the tasks it
#               names are done; the feature map's columns agree
#   scores      WPT/Test262 numbers match the latest row in gates/M3.md
#   unsafe      only the two allowed crates use it, and SECURITY.md
#               names them
#   unused-deps docs/architecture.md lists the unused workspace deps
#   state       STATE.md records finished tasks, at most a wave behind
#   self-test   each check above still catches a planted mistake
#
# Still needs a person, once per wave: claims that name no task and
# match no retired pattern; whether a capability description is right;
# whether the scores were re-run; and GitHub settings such as the
# required checks. When a claim goes stale unnoticed, add a RETIRED row.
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
# task's own goal is reached: a project gate, or a test run that names
# no test. The test-run rule is inverted on purpose (review round 2):
# a `cargo test` / `cargo nextest run` / `just test-fast` entry is
# specific only if it names a test target (`--test`, `--bench`,
# `--example`), a harness manifest (`--manifest-path`), or a test-name
# filter (a positional argument, before or after `--`). Every scope,
# build or output flag leaves it generic, however many are added.
# A compound entry (`a && b`, `a || b`, `a ; b`, `a | b`) is split on
# its shell operators first and is specific only if some segment is
# specific, so `cargo test -p a && just check` stays generic (M3-28).
GENERIC_GATES='^(just (check|deny|test-fast|test|build|wiring|tool-coverage)|cargo (deny check|check|build|clippy)( .*)?|bash scripts/(doctor|audit-doc-drift|audit-orphan-exports)\.sh( .*)?)$'

accept_segment_is_generic() { # $1 = whitespace-normalised single command
  local entry="$1" tok after_sep="" skip_value="" rest
  printf '%s' "$entry" | grep -Eq "$GENERIC_GATES" && return 0
  case "$entry" in
    "just test-fast "*)
      # recipe args: <crate> [pattern]; a pattern makes it specific
      rest=${entry#just test-fast }
      set -- $rest
      [ "$#" -ge 2 ] && return 1 || return 0 ;;
    "cargo test"|"cargo test "*) rest=${entry#cargo test} ;;
    "cargo nextest run"|"cargo nextest run "*) rest=${entry#cargo nextest run} ;;
    *) return 1 ;;  # any other command is task-specific by construction
  esac
  set -f
  for tok in $rest; do
    if [ -n "$skip_value" ]; then skip_value=""; continue; fi
    if [ -z "$after_sep" ]; then
      case "$tok" in
        --) after_sep=yes ;;
        --test|--test=*|--bench|--bench=*|--example|--example=*|--manifest-path|--manifest-path=*) set +f; return 1 ;;
        -p|--package|-F|--features|--target|--target-dir|-j|--jobs|--config|--profile|--color|--message-format|-Z|--bin|-E|--filter-expr|--partition|--retries|--test-threads|-P) skip_value=yes ;;
        -*) ;;
        *) set +f; return 1 ;;  # positional: a test-name filter
      esac
    else
      case "$tok" in
        --skip|--test-threads|--format|--color|-Z|--logfile|--shuffle-seed|--report-time) skip_value=yes ;;
        -*) ;;
        *) set +f; return 1 ;;  # filter passed to the test binary
      esac
    fi
  done
  set +f
  return 0
}

accept_is_generic() { # $1 = accept entry, possibly compound
  local entry="$1" segment normalised
  normalised=$(printf '%s' "$entry" | sed 's/&&/;/g; s/||/;/g' | tr ';|' '\n')
  while IFS= read -r segment || [ -n "$segment" ]; do
    segment=$(printf '%s' "$segment" | tr -s '[:space:]' ' ' | sed 's/^ //; s/ $//')
    [ -n "$segment" ] || continue
    accept_segment_is_generic "$segment" || return 1
  done < <(printf '%s\n' "$normalised")
  return 0
}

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
      accept_is_generic "$item" || { specific=yes; break; }
    done < <(fm_list accept "$f")
    [ -n "$specific" ] || note "$f" 1 "accept: has only generic gates; add a task-specific check that proves the stated exit (AGENTS.md section 4)"
    grep -q '^## Reachability' "$f" || note "$f" 1 "missing '## Reachability' section: the planned call path from the binary, or the task that wires it (AGENTS.md section 4)"
  done
}

# The classifier's own regression table (review rounds 1 and 2 each
# found an unfiltered form it let through): G = generic, S = specific.
check_accept_rules() {
  local want entry got
  while IFS='|' read -r want entry; do
    [ -n "$want" ] || continue
    if accept_is_generic "$entry"; then got=G; else got=S; fi
    [ "$got" = "$want" ] || note scripts/audit-doc-drift.sh 1 "accept classifier: '$entry' classed $got, expected $want"
  done <<'ROWS'
G|cargo test
G|cargo test -p spiral-browser --tests
G|cargo test --locked -p a -p b --lib
G|cargo test --workspace --all-targets
G|cargo test -p spiral-browser --frozen
G|cargo test -p spiral-browser --offline
G|cargo test -p spiral-browser --doc
G|cargo test -p spiral-browser -- --nocapture
G|cargo test --package=spiral-browser
G|cargo test -p a,b --features x --target aarch64-apple-darwin -j 4 --no-default-features
G|cargo test -p a -- --test-threads 1 --nocapture
G|cargo test -p a -- --skip slow
G|just test-fast spiral-browser
G|just check
G|cargo clippy --locked -p spiral-browser --all-targets -- -D warnings
G|bash scripts/doctor.sh
S|cargo test -p spiral-browser --test shell_isolation
S|cargo test -p spiral-browser --lib downloads::tests::x
S|cargo test -p a -- --ignored foo
S|cargo test --manifest-path wpt/Cargo.toml
S|cargo test -p spiral-browser --test=mcp_http http_requires_bearer_token
S|just test-fast spiral-browser downloads
S|cargo nextest run -p a page_script
S|bash scripts/screenshot-gate.sh
S|cargo test -p spiral-browser -- shell_isolation --exact
G|just test-fast
G|cargo nextest run -p a --retries 2
G|cargo nextest run -p a --profile ci
G|cargo nextest run -p a --test-threads 2
G|cargo nextest run -P ci -p a
S|cargo nextest run -p a --retries 2 foo
S|cargo nextest run -p a --profile ci foo
S|cargo nextest run -p a --test-threads 2 foo
S|cargo nextest run -P ci -p a foo
G|cargo test -p a && just check
S|cargo test -p a foo && just check
G|just check || cargo test -p a
S|just check || cargo test -p a foo
G|cargo test -p a ; just check
S|cargo test -p a foo ; just check
G|cargo test -p a | just check
S|cargo test -p a foo | just check
ROWS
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

# Checks that compare the docs with the code, tasks and gates live in
# Python: they need multi-line text and table parsing.
check_facts() { # $1 = check name in doc_drift_facts.py
  local out hit rest
  if [ -z "$PYTHON_BIN" ]; then
    note scripts/audit-doc-drift.sh 1 "python3/python missing; $1 check cannot run (install Python 3)"
    return
  fi
  out=$("$PYTHON_BIN" scripts/doc_drift_facts.py . "$1" | tr -d '\r'; exit "${PIPESTATUS[0]}") \
    || note scripts/doc_drift_facts.py 1 "$1 check failed to run"
  while IFS= read -r hit; do
    [ -n "$hit" ] || continue
    rest=${hit#*:}
    note "${hit%%:*}" "${rest%%:*}" "${rest#*: }"
  done <<EOF
$out
EOF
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

FACTS="claims decisions gate-rows crates pending scores unsafe unused-deps state self-test"
ALL="ssot tasks owner vendored toolchain links accept accept-rules gates $FACTS"
run_one() {
  case "$1" in
    ssot) check_ssot ;; tasks) check_tasks ;; owner) check_owner ;;
    vendored) check_vendored ;; toolchain) check_toolchain ;; links) check_links ;;
    accept) check_accept ;; accept-rules) check_accept_rules ;; gates) check_gates ;;
    *)
      case " $FACTS " in
        *" $1 "*) check_facts "$1" ;;
        *) echo "error: unknown check '$1' (available: $ALL)" >&2; exit 2 ;;
      esac ;;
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
