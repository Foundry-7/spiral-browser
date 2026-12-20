#!/usr/bin/env bash
# scripts/doctor.sh — environment and repo-invariant checks.
# Modeled on Last Light's `npm run doctor`: fails with exact fix commands.
# Exit 0 = healthy. Each FAIL prints the fix on the next line.
# Portable across macOS, Linux and Windows (Git Bash): tools are resolved
# from PATH, with the macOS system git (`/usr/bin/git`) preferred on
# Darwin only, where agent bin/ folders have shadowed git with a broken
# shim (observed on the owner Mac 2026-12-16). Git-based invariants fail
# closed when no working git is available instead of passing silently.
set -u
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" || exit 2
fail=0
ok()   { printf '  ok   %s\n' "$1"; }
bad()  { printf '  FAIL %s\n       fix: %s\n' "$1" "$2"; fail=1; }
warn() { printf '  warn %s\n' "$1"; }

os_name=$(uname -s 2>/dev/null || echo unknown)
case "$os_name" in
  Darwin*) platform=macos ;;
  Linux*) platform=linux ;;
  MINGW*|MSYS*|CYGWIN*) platform=windows ;;
  *) platform=other ;;
esac

resolve_git() {
  if [ "$platform" = macos ] && [ -x /usr/bin/git ]; then
    printf '%s' /usr/bin/git
    return 0
  fi
  command -v git 2>/dev/null || true
}
# python3 first, then python; the --version probe rejects stubs that do
# not actually run (e.g. the Microsoft Store python3 shim on Windows).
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
git_fix() {
  case "$platform" in
    macos) printf '%s' "install Xcode Command Line Tools: xcode-select --install" ;;
    linux) printf '%s' "install git with your package manager (e.g. apt install git, dnf install git, pacman -S git)" ;;
    windows) printf '%s' "install Git for Windows from https://git-scm.com/download/win and run this script in Git Bash" ;;
    *) printf '%s' "install git and put it on PATH" ;;
  esac
}
cargo_fix() {
  case "$platform" in
    windows) printf '%s' "install Rust via rustup-init.exe from https://rustup.rs" ;;
    *) printf '%s' "install Rust via rustup: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" ;;
  esac
}
python_fix() {
  case "$platform" in
    macos) printf '%s' "xcode-select --install" ;;
    linux) printf '%s' "install python3 with your package manager (e.g. apt install python3)" ;;
    windows) printf '%s' "install Python from https://www.python.org (or winget install Python.Python.3.12)" ;;
    *) printf '%s' "install python3 and put it on PATH" ;;
  esac
}

GIT_BIN=$(resolve_git)

echo "== toolchain"
if [ -n "$GIT_BIN" ] && "$GIT_BIN" --version >/dev/null 2>&1; then
  ok "git: $("$GIT_BIN" --version 2>/dev/null | head -1) ($GIT_BIN)"
else
  bad "working git not found" "$(git_fix)"
  GIT_BIN=""
fi
if [ -n "$GIT_BIN" ]; then
  case "$GIT_BIN" in
    "$HOME"/*)
      warn "git resolves to user-local $GIT_BIN; agent bin/ shims have broken git before — fix: put system git first on PATH" ;;
  esac
  if [ "$platform" = macos ] && [ "$GIT_BIN" != /usr/bin/git ]; then
    warn "git resolves to $GIT_BIN, not /usr/bin/git (agent shims have broken git on this Mac) — fix: export PATH=/usr/bin:\$PATH"
  fi
fi
if command -v cargo >/dev/null 2>&1; then
  ok "cargo: $(cargo --version 2>/dev/null | head -1)"
  if cargo fmt --version >/dev/null 2>&1; then ok "rustfmt present"
  else bad "rustfmt component missing (just check runs cargo fmt)" "install the pinned components: rustup component add rustfmt clippy"; fi
  if cargo clippy --version >/dev/null 2>&1; then ok "clippy present"
  else bad "clippy component missing (just check runs cargo clippy)" "install the pinned components: rustup component add rustfmt clippy"; fi
else
  bad "cargo not found" "$(cargo_fix)"
fi

echo "== repo invariants"
for f in STATE.md PLAN.md AGENTS.md docs/architecture.md rust-toolchain.toml justfile; do
  if [ -f "$f" ]; then ok "$f exists"; else bad "$f missing" "see tasks/M0-03-consolidation Result"; fi
done
if [ -d tasks ]; then
  n=$(find tasks -name '*.md' | wc -l | tr -d ' ')
  [ "$n" -gt 0 ] && ok "tasks/ has $n task files" || bad "tasks/ is empty" "add task files per AGENTS.md section 4"
else bad "tasks/ missing" "create tasks/ per AGENTS.md section 4"; fi
size=$(wc -c < AGENTS.md 2>/dev/null | tr -d ' ')
if [ "${size:-999999}" -le 24576 ]; then ok "AGENTS.md is ${size} bytes (< 24 KB)"
else bad "AGENTS.md is ${size} bytes" "trim AGENTS.md under 24576 bytes; move depth to PLAN.md/docs"; fi
for f in scripts/doctor.sh scripts/audit-doc-drift.sh scripts/audit-orphan-exports.sh; do
  [ -f "$f" ] && ok "$f exists" || bad "$f missing" "restore from git history (archive/2026-06-pre-consolidation or the consolidation PR)"
done
if [ -n "$GIT_BIN" ]; then
  hits=$("$GIT_BIN" ls-files | grep -E '(^|/)node_modules/' || true)
  if [ -z "$hits" ]; then ok "no tracked node_modules"
  else bad "node_modules is tracked" "git rm -r --cached node_modules (and any */node_modules) and commit; .gitignore already covers it"; fi
  # git grep exits 0 on match, 1 on no match, >1 on error: only the
  # no-match case may pass.
  for spec in \
    "no live references to the old owner URL|live files reference the old owner URL|foundryseven/spiral-browser|update the URL to Foundry-7/spiral-browser (old owner URL redirects but must not be baked in)" \
    "no placeholder org URLs|placeholder your-org still present|your-org|replace with https://github.com/Foundry-7/spiral-browser"
  do
    label=${spec%%|*}; rest=${spec#*|}; bad_label=${rest%%|*}; rest=${rest#*|}; pattern=${rest%%|*}; fix=${rest#*|}
    out=$("$GIT_BIN" grep -l "$pattern" -- ':!archive' ':!scripts/doctor.sh' ':!scripts/audit-doc-drift.sh' 2>/dev/null) && rc=0 || rc=$?
    if [ "$rc" -gt 1 ]; then bad "$label check failed (git grep error)" "run '$GIT_BIN grep -l $pattern' by hand to see the error"
    elif [ -n "$out" ]; then bad "$bad_label" "$fix"
    else ok "$label"; fi
  done
else
  bad "git-based repo invariants not checked (no working git)" "$(git_fix)"
fi

echo "== optional"
if command -v gh >/dev/null 2>&1; then ok "gh present (used for claims, PRs, review status)"
else warn "gh not found; install from https://cli.github.com"; fi
if command -v just >/dev/null 2>&1; then ok "just present ($(just --version 2>/dev/null | head -1))"
else warn "just not found; install via cargo install just (all platforms) or brew install just (macOS)"; fi
if command -v node >/dev/null 2>&1; then
  nmaj=$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)
  if [ "${nmaj:-0}" -ge 18 ]; then ok "node $(node --version) >= 18 (M0-05 dispatcher)"
  else warn "node $(node --version) < 18; M0-05 dispatcher needs Node 18+"; fi
else warn "node not found; the M0-05 dispatcher (scripts/agent.sh) needs Node 18+"; fi
PYTHON_BIN=$(resolve_python || true)
if [ -n "$PYTHON_BIN" ]; then
  ok "python present ($PYTHON_BIN, $("$PYTHON_BIN" --version 2>&1 | head -1); audit-doc-drift links check)"
else
  warn "python3/python not found; links check will fail closed — fix: $(python_fix)"
fi

if [ "$fail" -eq 0 ]; then echo "doctor: healthy"; else echo "doctor: FAILURES above"; fi
exit "$fail"
