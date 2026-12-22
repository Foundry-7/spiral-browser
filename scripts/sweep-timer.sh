#!/usr/bin/env bash
# Runs `scripts/wave.sh sweep` every hour from macOS's own scheduler (launchd), so no agent app has to be open.
# Installing it changes the owner's machine: ask the owner first (AGENTS.md section 6).
#
#   scripts/sweep-timer.sh install | uninstall | status
#   scripts/sweep-timer.sh plist             print the launchd job without installing it
#   scripts/sweep-timer.sh run               what the timer calls: move its own worktree to origin/main, then sweep
#
# The timer has its own worktree (../spiral-wt/_sweep), so it runs merged code and never touches anyone's checkout.
set -euo pipefail
LABEL="dev.spiral.review-sweep"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
MAIN="$(dirname "$(git -C "$HERE" rev-parse --path-format=absolute --git-common-dir)")"
WT="$(dirname "$MAIN")/spiral-wt/_sweep"
LOG="$(dirname "$MAIN")/spiral-wt/_logs/sweep-timer.log"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
DOMAIN="gui/$(id -u)"

xml() { printf '%s' "$1" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g'; }
plist() {
  cat <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key><array><string>/bin/bash</string><string>$(xml "$WT")/scripts/sweep-timer.sh</string><string>run</string></array>
  <key>EnvironmentVariables</key><dict><key>PATH</key><string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string></dict>
  <key>StartInterval</key><integer>3600</integer>
  <key>RunAtLoad</key><true/>
  <key>StandardOutPath</key><string>$(xml "$LOG")</string>
  <key>StandardErrorPath</key><string>$(xml "$LOG")</string>
</dict></plist>
EOF
}

main() { # a function, so bash has read the whole file before `run` checks out a newer copy of it
  case "${1:-}" in
    plist) plist ;;
    install)
      [ "$(uname)" = Darwin ] || { echo "sweep-timer: macOS only"; exit 1; }
      git -C "$MAIN" fetch -q origin main
      [ -e "$WT" ] || git -C "$MAIN" worktree add -q --detach "$WT" origin/main
      mkdir -p "$(dirname "$LOG")" "$(dirname "$PLIST")"
      plist > "$PLIST"
      launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true
      launchctl bootstrap "$DOMAIN" "$PLIST"
      echo "sweep-timer: installed; runs hourly while this Mac is awake; log $LOG" ;;
    uninstall)
      launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true
      rm -f "$PLIST"
      echo "sweep-timer: removed" ;;
    status)
      if launchctl print "$DOMAIN/$LABEL" >/dev/null 2>&1; then echo "sweep-timer: on"; else echo "sweep-timer: off"; fi
      tail -n 12 "$LOG" 2>/dev/null || true ;;
    run)
      cd "$HERE"
      [ "$HERE" = "$WT" ] || { echo "sweep-timer: run only works from $WT"; exit 1; }
      echo "--- $(date '+%Y-%m-%d %H:%M')"
      git fetch -q origin main && git checkout -q --detach origin/main
      exec bash scripts/wave.sh sweep ;;
    *) sed -n '2,9p' "$0"; exit 2 ;;
  esac
}
main "$@"; exit
