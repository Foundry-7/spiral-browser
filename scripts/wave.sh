#!/usr/bin/env bash
# Orchestrator wave runner: chains agent.mjs run -> review -> fix (max 2) -> ship so the orchestrator only reads ONE
# final line and maps it to an action (agents/skills/spiral-orchestrate, "Outcome -> action"). Run it in the background.
#
#   scripts/wave.sh task <id> [harness]      run a todo task (harness default auto) through to merge
#   scripts/wave.sh pr <n>                   review + ship for a glue/spec PR, no fix rounds
#   scripts/wave.sh pass <pr> <brief.md>     owner-granted extra fix pass: post the brief as REQUEST CHANGES, fix, review, ship
#   scripts/wave.sh review <pr>              cross-vendor review only (routing table below); prints the verdict
#
# Ship merges only after the owner applies owner:approved to the reviewed head (design audit 2026-12-21, P1);
# without it the chain ends at OWNER. Never arm GitHub auto-merge: it would bypass that gate.
# SPIRAL_IGNORE_BUDGET=1 passes --ignore-budget to Claude and Antigravity runs (owner approval per use). OpenCode is overridden too only when SPIRAL_OPENCODE_OVERRIDE=1 is also set (owner 2026-12-15, per use).
#
# Provenance (ADR-0009): adapted from Last Light scripts/wave.sh (owner's repos) for Spiral.
# Final line: "<id|#pr>: MERGED|BLOCKED|CAPPED|OWNER|REFUSED|ERROR <detail>". REFUSED = a budget or limit stopped the run before any PR; it is queued in $LOGD/retry.txt; retry manually when quota moves. Logs: ../spiral-wt/_logs/wave/.
set -u
REPO="$(cd "$(dirname "$0")/.." && pwd)"
LOGD="${SPIRAL_WAVE_LOGS:-$REPO/../spiral-wt/_logs/wave}"  # tests point this at a temporary folder
GH_REPO="Foundry-7/spiral-browser"
mkdir -p "$LOGD"; cd "$REPO" || exit 1
A() { node scripts/agent/agent.mjs "$@"; }
gq() { gh "$@" 2>/dev/null | grep -v -i -E '^hint|gh event listen|^  - |^    '; }
ts() { date +%m%d-%H%M%S; }
head_of() { gq pr view "$1" --json headRefOid -q .headRefOid; }
state_of() { gq pr view "$1" --json state -q .state; }
draft_of() { gq pr view "$1" --json isDraft -q .isDraft; }
owner_ok() { gq pr view "$1" --json labels -q '.labels[].name' | grep -qx 'owner:approved'; }  # owner-only label; ship requires it
vendor_of() { gq pr view "$1" --json labels -q '.labels[].name' | sed -n 's/^vendor://p' | head -1; }
verdict_of() { # review/cross-vendor status on the current head: success|failure|pending|""
  gq api "repos/$GH_REPO/commits/$(head_of "$1")/statuses" -q '[.[]|select(.context=="review/cross-vendor")][0].state'
}
status_id() { # id of that status, so a reviewer that crashed is not credited with an earlier one
  gq api "repos/$GH_REPO/commits/$(head_of "$1")/statuses" -q '[.[]|select(.context=="review/cross-vendor")][0].id'
}
pr_for() { gq pr list --head "task/$1" --state open --json number -q '.[0].number'; }
available() { # harness is declared available in agents/toolchain.toml
  awk -v h="[harnesses.$1]" '$0==h{f=1;next} /^\[/{f=0} f&&/^available *= *true/{ok=1} END{exit !ok}' agents/toolchain.toml
}
ci_done() { # wait until no required check is pending on the head (max 40 min)
  for _ in $(seq 1 80); do
    local p; p=$(gq pr view "$1" --json statusCheckRollup -q '[.statusCheckRollup[]|select((.context//.name)!="review/cross-vendor")|select((.state//.status)=="PENDING" or .status=="IN_PROGRESS" or .status=="QUEUED")]|length')
    [ "${p:-0}" = 0 ] && return 0; sleep 30
  done
  return 1
}
tier_of() { # review tier from the changed files; an unreadable list counts as critical
  local files; files=$(gh api "repos/$GH_REPO/pulls/$1/files" --paginate --jq '.[] | .filename, (.previous_filename // empty)' 2>/dev/null) || files=""
  printf '%s\n' "$files" | node scripts/agent/tier.mjs || echo review_critical
}
# Reviewer routing: a maker never reviews its own PR. The next is tried when one yields no verdict (budget refusal,
# usage limit, crash). Cheapest first, except on critical PRs: there Gemini and Claude go first, and a cheap model
# is a fallback that the final line names. One argument string per line.
reviewers_for() { # $1 vendor, $2 tier
  local em="--agent opencode --model openrouter/meta/muse-ember-1.1 --timeout 40"
  local ds="--agent opencode --model openrouter/deepseek/deepseek-v4.1-flash-1214 --timeout 40"
  local dg="--agent opencode --model opencode-go/deepseek-v4.1-flash --timeout 40"  # the same December Flash on the OpenCode Go subscription, for when the OpenRouter key is out of credit
  local glm="--agent opencode --model openrouter/z-ai/glm-5.3-flash --timeout 40"
  local ag="--agent antigravity --ignore-budget --timeout 40"
  local cl="--agent claude --ignore-budget --timeout 40"
  local cx="--agent codex --ignore-budget --timeout 40"
  local agy=""; available antigravity-cli && agy="$ag"
  local cdx=""; available codex-cli && cdx="$cx"
  if [ "$2" = review_critical ]; then
    case "$1" in
      anthropic) printf '%s\n' "$agy" "$em" "$ds" "$dg" "$glm" ;;
      deepseek)  printf '%s\n' "$agy" "$cl" "$em" "$glm" ;;
      google)    printf '%s\n' "$cl" "$em" "$ds" "$dg" "$glm" ;;
      meta)      printf '%s\n' "$agy" "$cl" "$ds" "$dg" "$glm" ;;
      *)         printf '%s\n' "$agy" "$cl" "$em" "$ds" "$dg" ;;
    esac
    return
  fi
  case "$1" in
    anthropic) printf '%s\n' "$em" "$ds" "$dg" "$glm" "$agy" ;;
    deepseek)  printf '%s\n' "$em" "$cdx" "$agy" "$cl" ;;
    google)    printf '%s\n' "$em" "$ds" "$dg" "$cl" ;;
    meta)      printf '%s\n' "$ds" "$dg" "$glm" "$agy" "$cl" ;;
    zhipu)     printf '%s\n' "$em" "$ds" "$dg" "$agy" "$cl" ;;
    *)         printf '%s\n' "$em" "$ds" "$dg" "$glm" "$agy" "$cl" ;;
  esac
}
review() { # $1 pr; prints success|fallback|failure|nolabel|none (fallback: a critical PR approved by a cheap model)
  local vendor tier; vendor=$(vendor_of "$1")
  [ -z "$vendor" ] && { echo nolabel; return; }
  tier=$(tier_of "$1")
  local before v
  while read -r args; do
    [ -z "$args" ] && continue
    before=$(status_id "$1")
    # shellcheck disable=SC2086
    A review "$1" $args --effort "$tier" > "$LOGD/review-$1-$(ts).log" 2>&1 </dev/null
    [ "$(status_id "$1")" = "$before" ] && continue
    v=$(verdict_of "$1")
    case "$v" in
      failure) echo failure; return ;;
      success) case "$tier $args" in "review_critical --agent opencode "*) echo fallback ;; *) echo success ;; esac; return ;;
    esac
  done < <(reviewers_for "$vendor" "$tier")
  # Below the critical tier, a verdict the review bot already posted on this head still counts.
  v=$(verdict_of "$1")
  if [ "$tier" != review_critical ] && { [ "$v" = success ] || [ "$v" = failure ]; }; then echo "$v"; else echo none; fi
}
FALLBACK="critical PR, but only a fallback model reviewed it (Gemini and Claude gave no verdict or share the PR's maker)"
NOLABEL="has no vendor:<maker> label; add the maker of the model that wrote it, then rerun"
ship() { A ship "$1" --wait > "$LOGD/ship-$1-$(ts).log" 2>&1; [ "$(state_of "$1")" = MERGED ]; }
fix() { A fix "$1" --agent "${2:-auto}" --timeout 180 > "$LOGD/fix-$1-$(ts).log" 2>&1; }

# review -> fix (same maker) loop until merged or capped; $1 pr, $2 label, $3 fix harness, $4 fixes already used
converge() {
  local pr=$1 id=$2 h=$3 fixes=$4 v note
  while :; do
    if [ "$(draft_of "$pr")" = true ]; then
      [ "$fixes" -ge 2 ] && { echo "$id: CAPPED #$pr still draft after 2 fixes; read the PR's last verification note"; return; }
      local before; before=$(head_of "$pr")
      fix "$pr" "$h"; fixes=$((fixes+1))
      # a fix with nothing recorded to act on (e.g. the run itself failed before hand-in) pushes nothing: stop, don't burn the cap
      [ "$(head_of "$pr")" = "$before" ] && { echo "$id: ERROR #$pr still draft and fix changed nothing (the run likely failed before hand-in); see $LOGD"; return; }
      continue
    fi
    ci_done "$pr"
    v=$(review "$pr"); note=""; [ "$v" = fallback ] && note=" [$FALLBACK]"
    case "$v" in
      success|fallback)
               if ! owner_ok "$pr"; then echo "$id: OWNER #$pr review passed$note; awaiting the owner's owner:approved label, then: scripts/agent.sh ship $pr --wait"; return; fi
               if ship "$pr"; then echo "$id: MERGED #$pr (fix rounds $fixes)$note"
               else echo "$id: OWNER #$pr approved but ship stopped; see $LOGD/ship-$pr-*.log"; fi; return ;;
      failure) [ "$fixes" -ge 2 ] && { echo "$id: CAPPED #$pr 2 fix rounds used; owner decides another pass"; return; }
               local was; was=$(head_of "$pr")
               fix "$pr" "$h"; fixes=$((fixes+1))
               [ "$(head_of "$pr")" = "$was" ] && { echo "$id: ERROR #$pr fix pushed nothing (budget, limit or a failed fix run); see $LOGD"; return; } ;;
      nolabel) echo "$id: ERROR #$pr $NOLABEL"; return ;;
      *) echo "$id: ERROR #$pr no reviewer produced a verdict (budgets or limits); see $LOGD"; return ;;
    esac
  done
}

case "${1:-}" in
  pr)
    pr=$2; ci_done "$pr"; v=$(review "$pr"); note=""
    [ "$v" = fallback ] && { note=" [$FALLBACK]"; v=success; }
    if [ "$v" = nolabel ]; then echo "#$pr: ERROR $NOLABEL"
    elif [ "$v" = success ] && ! owner_ok "$pr"; then echo "#$pr: OWNER review passed$note; awaiting owner:approved"
    elif [ "$v" = success ] && ship "$pr"; then echo "#$pr: MERGED$note"; else echo "#$pr: ERROR review=$v or ship stopped; see $LOGD"; fi ;;
  review)
    v=$(review "$2")
    case "$v" in
      fallback) echo "#$2: review success [$FALLBACK]" ;;
      nolabel) echo "#$2: ERROR $NOLABEL" ;;
      *) echo "#$2: review $v" ;;
    esac ;;
  pass)
    pr=$2; brief=$3
    [ "$(head -1 "$brief")" = "REQUEST CHANGES" ] || { echo "#$pr: ERROR brief must start with the line REQUEST CHANGES"; exit 0; }
    gh pr review "$pr" --repo "$GH_REPO" --comment --body-file "$brief" >/dev/null 2>&1
    was=$(head_of "$pr"); fix "$pr" auto
    [ "$(head_of "$pr")" = "$was" ] && { echo "#$pr: ERROR the owner-pass fix pushed nothing; see $LOGD"; exit 0; }
    converge "$pr" "#$pr" auto 2 ;;  # an owner pass is past the cap: one fix, then review and ship or CAPPED
  task)
    id=$2; h=${3:-auto}
    pr=$(pr_for "$id")
    if [ -z "$pr" ]; then
      [ -e "../spiral-wt/$id" ] && { echo "$id: ERROR ../spiral-wt/$id exists (leftover worktree); stash or remove it, then rerun"; exit 0; }
      # a draft PR after the run is either blocked (checked below), a verification failure (converge fixes it) or a run
      # that failed before hand-in (converge's fix changes nothing and reports ERROR); the run's exit code can't tell them apart
      ib=""; [ "${SPIRAL_IGNORE_BUDGET:-}" = 1 ] && case "$h" in claude|antigravity) ib="--ignore-budget" ;; opencode) [ "${SPIRAL_OPENCODE_OVERRIDE:-}" = 1 ] && ib="--ignore-budget" ;; esac
      rl="$LOGD/run-$id-$(ts).log"
      mf=""; [ "$h" = opencode ] && [ -n "${SPIRAL_OPENCODE_MODEL:-}" ] && mf="--model $SPIRAL_OPENCODE_MODEL"  # e.g. openrouter/deepseek/deepseek-v4.1-flash-1214
      A run "$id" --agent "$h" $ib $mf --timeout 180 > "$rl" 2>&1
      pr=$(pr_for "$id")
      if [ -z "$pr" ]; then
        if grep -q -i -E 'headroom|budget|usage limit|rate limit|over (its )?cap' "$rl"; then
          grep -q "^$id $h$" "$LOGD/retry.txt" 2>/dev/null || echo "$id $h" >> "$LOGD/retry.txt"
          echo "$id: REFUSED $h budget or limit; queued in retry.txt, retry manually when quota moves"
        else echo "$id: ERROR no PR opened; see $rl"; fi
        exit 0
      fi
    fi
    git fetch -q origin
    st=$(git show "origin/task/$id:$(git ls-tree --name-only origin/main tasks/ | grep "/$id-")" 2>/dev/null | sed -n 's/^status: //p' | head -1)
    [ "$st" = blocked ] && { echo "$id: BLOCKED #$pr task says blocked; its Result names the owner action"; exit 0; }
    converge "$pr" "$id" "$h" 0 ;;
  *) sed -n '2,12p' "$0"; exit 2 ;;
esac
