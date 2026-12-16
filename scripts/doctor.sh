#!/usr/bin/env bash
# scripts/doctor.sh — environment and repo-invariant checks.
# Modeled on Last Light's `npm run doctor`: fails with exact fix commands.
# Exit 0 = healthy. Each FAIL prints the fix on the next line.
set -u
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" || exit 2
fail=0
ok()   { printf '  ok   %s\n' "$1"; }
bad()  { printf '  FAIL %s\n       fix: %s\n' "$1" "$2"; fail=1; }
warn() { printf '  warn %s\n' "$1"; }

echo "== toolchain"
if [ -x /usr/bin/git ]; then ok "/usr/bin/git present"
else bad "/usr/bin/git missing" "install Xcode Command Line Tools: xcode-select --install"; fi
# Prefer the system git over any agent bin/ shim ahead of it on PATH.
# (Observed on this Mac 2026-12-16: ~/.opencode/bin/git is a shim to a
# missing fallback binary and breaks every git call until /usr/bin wins.)
resolved_git=$(command -v git 2>/dev/null || echo none)
if [ "$resolved_git" = "/usr/bin/git" ]; then ok "git resolves to /usr/bin/git"
else warn "git resolves to $resolved_git; system git is /usr/bin/git (agent shims have broken git here) — fix: export PATH=/usr/bin:\$PATH"; fi
if command -v cargo >/dev/null 2>&1; then ok "cargo: $(cargo --version 2>/dev/null | head -1)"
else bad "cargo not found" "install Rust via rustup: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"; fi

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
if /usr/bin/git ls-files | grep -q '^node_modules/\|/node_modules/'; then
  bad "node_modules is tracked" "git rm -r --cached node_modules (and any */node_modules) and commit; .gitignore already covers it"
else ok "no tracked node_modules"; fi
if /usr/bin/git grep -l "foundryseven/spiral-browser" -- ':!archive' ':!scripts/doctor.sh' ':!scripts/audit-doc-drift.sh' >/dev/null 2>&1; then
  bad "live files still reference foundryseven/spiral-browser" "update the URL to Foundry-7/spiral-browser (old owner URL redirects but must not be baked in)"
else ok "no live references to the old owner URL"; fi
if /usr/bin/git grep -l "your-org" -- ':!archive' ':!scripts/doctor.sh' ':!scripts/audit-doc-drift.sh' >/dev/null 2>&1; then
  bad "placeholder your-org still present" "replace with https://github.com/Foundry-7/spiral-browser"
else ok "no placeholder org URLs"; fi

echo "== optional"
if command -v gh >/dev/null 2>&1; then ok "gh present (used for claims, PRs, review status)"
else warn "gh not found; install from https://cli.github.com"; fi
if command -v just >/dev/null 2>&1; then ok "just present"
else warn "just not found; install via cargo install just or brew install just"; fi
if command -v node >/dev/null 2>&1; then
  nmaj=$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)
  if [ "${nmaj:-0}" -ge 18 ]; then ok "node $(node --version) >= 18 (M0-05 dispatcher)"
  else warn "node $(node --version) < 18; M0-05 dispatcher needs Node 18+"; fi
else warn "node not found; the M0-05 dispatcher (scripts/agent.sh) needs Node 18+"; fi
if [ -x /usr/bin/python3 ]; then ok "python3 present (audit-doc-drift links check)"
else warn "python3 not found at /usr/bin/python3; links check will fail closed — fix: xcode-select --install"; fi

if [ "$fail" -eq 0 ]; then echo "doctor: healthy"; else echo "doctor: FAILURES above"; fi
exit "$fail"
