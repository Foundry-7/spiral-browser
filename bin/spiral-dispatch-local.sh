#!/usr/bin/env bash
#
# bin/spiral-dispatch-local.sh
#
# Run a headless LOCAL Qwen4 (LiteRT-LM) dispatch with dispatcher spend logging.
#
# Why: the live Spiral dispatcher runs `opencode run --model <provider/model>`
# in detached worktrees and appends start/end rows to
# ~/spiral-wt/_logs/spend.jsonl. This wrapper is the local Tier-0 entry point
# for that flow: it health-gates the LiteRT server (refuses if down or if
# iogpu.wired_limit_mb != 12288), runs opencode headless against litert/qwen4-q2,
# and appends spend rows in the dispatcher's existing schema. If preflight
# fails, exit 2 and the dispatcher falls back to DeepSeek/GLM tiers.
#
# Unlike other bin/ scripts this does not cd to the repo root on entry:
# --dir is the dispatcher's worktree and is passed through to `opencode run`.
#
# Usage:
#   bin/spiral-dispatch-local.sh --dir <worktree> --prompt-file <file>
#       [--tier review] [--cmd review] [--pr <n>] [--outcome <label>]
#       [--effort <label>] [--timeout-min <n>] [--model <provider/model>]
#       [--agent <name>] [--log-file <path>] [--dry-run]
#
# Env overrides: SPEND_LOG (default ~/spiral-wt/_logs/spend.jsonl),
#                QWEN_MODEL (default litert/qwen4-q2)
#
# Tested on macOS (system bash 3.2+; python3 used only for timestamps/JSON).

set -uo pipefail

# The desktop app's managed config (V2 permissions) makes the headless
# CLI refuse to start; paid dispatches unset this for the same reason.
unset OPENCODE_CONFIG || true

MODEL="${QWEN_MODEL:-litert/qwen4-q2}"
SPEND_LOG="${SPEND_LOG:-$HOME/spiral-wt/_logs/spend.jsonl}"
TDIR=""
PROMPT_FILE=""
TIER="review"
CMD="review"
PR="0"
OUTCOME="unknown"
EFFORT=""
TIMEOUT_MIN="40"
TASK_ID=""
AGENT=""
LOG_FILE=""
DRY_RUN=0

usage() {
  sed -n '3,25p' "$0"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --dir) TDIR="$2"; shift 2 ;;
    --prompt-file) PROMPT_FILE="$2"; shift 2 ;;
    --tier) TIER="$2"; shift 2 ;;
    --cmd) CMD="$2"; shift 2 ;;
    --pr) PR="$2"; shift 2 ;;
    --outcome) OUTCOME="$2"; shift 2 ;;
    --effort) EFFORT="$2"; shift 2 ;;
    --timeout-min) TIMEOUT_MIN="$2"; shift 2 ;;
    --task) TASK_ID="$2"; shift 2 ;;
    --agent) AGENT="$2"; shift 2 ;;
    --model) MODEL="$2"; shift 2 ;;
    --log-file) LOG_FILE="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage >&2; exit 1 ;;
  esac
done

[ -n "$EFFORT" ] || EFFORT="$TIER"

if [ -z "$TDIR" ] || [ -z "$PROMPT_FILE" ]; then
  echo "Error: --dir and --prompt-file are required" >&2
  usage >&2
  exit 1
fi
if [ ! -d "$TDIR" ]; then
  echo "Error: --dir '$TDIR' is not a directory" >&2
  exit 1
fi
if [ ! -f "$PROMPT_FILE" ]; then
  echo "Error: --prompt-file '$PROMPT_FILE' not found" >&2
  exit 1
fi

# --- preflight: local server health + wired limit (the anti-thrash gate) ---
# sysctl lives in /usr/sbin, which the headless runner's PATH
# (scripts/agent/env.mjs) does not include — resolve absolutely.
SYSCTL_BIN="$(command -v sysctl 2>/dev/null || echo /usr/sbin/sysctl)"
WIRED="$("$SYSCTL_BIN" -n iogpu.wired_limit_mb 2>/dev/null | tr -d ' ')"
SERVER_OK=0
# The LiteRT server is single-threaded and intermittently slow to
# accept (>10s observed 2026-12-18 while doctor/curl by hand pass);
# retry a few times before declaring the tier unhealthy.
for attempt in 1 2 3; do
  if curl -fsS --max-time 15 "http://127.0.0.1:8080/v1/models" >/dev/null 2>&1; then
    SERVER_OK=1
    break
  fi
  sleep 2
done

ts_now() {
  python3 -c 'import datetime; print(datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z")'
}
make_id() {
  python3 -c '
import random, string, time
def b36(n):
    chars = "0123456789abcdefghijklmnopqrstuvwxyz"
    out = ""
    while n:
        n, r = divmod(n, 36)
        out = chars[r] + out
    return out
print(b36(int(time.time() * 1000)) + "-" + "".join(random.choices(string.ascii_lowercase + string.digits, k=6)))
'
}

RUN_ID="$(make_id)"
START_TS="$(ts_now)"
START_EPOCH="$(python3 -c 'import time; print(time.time())')"

if [ -z "$LOG_FILE" ]; then
  LOG_FILE="$HOME/spiral-wt/_logs/${CMD}-${PR}-opencode-$(echo "$START_TS" | tr ':' '-').log"
fi

# spend-log writers (schema mirrors spiral-wt/_logs/spend.jsonl)
log_start() {
  mkdir -p "$(dirname "$SPEND_LOG")"
  RUN_ID="$RUN_ID" START_TS="$START_TS" CMD="$CMD" PR="$PR" TIMEOUT_MIN="$TIMEOUT_MIN" SPEND_LOG="$SPEND_LOG" python3 - <<'PY'
import json, os
row = {
    "kind": "start",
    "id": os.environ["RUN_ID"],
    "harness": "opencode",
    "cmd": os.environ["CMD"],
    "started": os.environ["START_TS"],
    "timeout": os.environ["TIMEOUT_MIN"],
    "pr": os.environ["PR"],
}
with open(os.environ["SPEND_LOG"], "a") as f:
    f.write(json.dumps(row) + "\n")
PY
}

log_end() {
  local outcome="$1" head_sha diff_files diff_lines minutes end_ts
  head_sha="$(git -C "$TDIR" rev-parse HEAD 2>/dev/null || echo unknown)"
  diff_files="$(git -C "$TDIR" diff --numstat HEAD 2>/dev/null | wc -l | tr -d ' ')"
  diff_lines="$(git -C "$TDIR" diff --numstat HEAD 2>/dev/null | awk '{s += $1 + $2} END {print s + 0}')"
  end_ts="$(ts_now)"
  minutes="$(python3 -c "import time; print(round((time.time() - $START_EPOCH) / 60, 1))")"
  RUN_ID="$RUN_ID" START_TS="$START_TS" END_TS="$end_ts" CMD="$CMD" MODEL="$MODEL" \
  TIER="$TIER" EFFORT="$EFFORT" PR="$PR" MINUTES="$minutes" OUTCOME="$outcome" \
  HEAD_SHA="$head_sha" DIFF_FILES="$diff_files" DIFF_LINES="$diff_lines" TASK_ID="$TASK_ID" \
  SPEND_LOG="$SPEND_LOG" python3 - <<'PY'
import json, os
e = os.environ
row = {
    "id": e["RUN_ID"],
    "kind": "end",
    "date": e["END_TS"],
    "cmd": e["CMD"],
    "harness": "opencode",
    "model": e["MODEL"],
    "tier": e["TIER"],
    "effort": e["EFFORT"],
    "reasoning": "default",
    "pr": int(e["PR"]) if e["PR"].isdigit() else e["PR"],
    "task": e["TASK_ID"] or None,
    "started": e["START_TS"],
    "ended": e["END_TS"],
    "minutes": float(e["MINUTES"]),
    "delta": {
        "five_hour": {"delta": None, "reason": "missing"},
        "weekly": {"delta": None, "reason": "missing"},
        "monthly": {"delta": None, "reason": "missing"},
    },
    "diff": {"files": int(e["DIFF_FILES"] or 0), "lines": int(e["DIFF_LINES"] or 0)},
    "outcome": e["OUTCOME"],
    "head": e["HEAD_SHA"],
    "shared": True,
}
with open(e["SPEND_LOG"], "a") as f:
    f.write(json.dumps(row) + "\n")
PY
}

PROMPT_TEXT="$(cat "$PROMPT_FILE")"

if [ "$DRY_RUN" = "1" ]; then
  echo "DRY RUN — no execution, no spend rows written"
  echo "preflight: wired_limit_mb=${WIRED:-?} (want 12288), server_ok=${SERVER_OK}"
  echo "would run: opencode run --dir $TDIR --model $MODEL <prompt from $PROMPT_FILE>"
  echo "log file:  $LOG_FILE"
  echo "spend log: $SPEND_LOG (start+end rows, tier=$TIER cmd=$CMD pr=$PR timeout=${TIMEOUT_MIN}m)"
  exit 0
fi

if [ "$WIRED" != "12288" ] || [ "$SERVER_OK" != "1" ]; then
  echo "Error: local Qwen tier unhealthy (wired_limit_mb=${WIRED:-?}, server_ok=${SERVER_OK})." >&2
  echo "Fix: sudo sysctl iogpu.wired_limit_mb=12288 && litert-qwen4 start" >&2
  echo "Dispatcher should fall back to DeepSeek/GLM tiers." >&2
  exit 2
fi

mkdir -p "$(dirname "$LOG_FILE")"
log_start
echo "Dispatching local tier: model=$MODEL dir=$TDIR tier=$TIER cmd=$CMD pr=$PR (log: $LOG_FILE)"

OC_CMD=(opencode run --dir "$TDIR" --model "$MODEL")
[ -n "$AGENT" ] && OC_CMD+=(--agent "$AGENT")
OC_CMD+=("$PROMPT_TEXT")
"${OC_CMD[@]}" > "$LOG_FILE" 2>&1 &
RUN_PID=$!
( sleep $((TIMEOUT_MIN * 60)); kill -9 "$RUN_PID" 2>/dev/null ) 2>/dev/null &
WATCHDOG_PID=$!
wait "$RUN_PID"
RC=$?
kill "$WATCHDOG_PID" 2>/dev/null || true
wait "$WATCHDOG_PID" 2>/dev/null || true

if [ "$RC" = "137" ]; then
  echo "Error: dispatch timed out after ${TIMEOUT_MIN} minutes" >&2
  echo "Note: the server may still be generating the orphaned request (observed wedging the tier for 30+ min). Check 'litert-qwen4 status' before the next dispatch; restart ('litert-qwen4 restart') only when no other session is using it." >&2
  [ "$OUTCOME" = "unknown" ] && OUTCOME="timeout"
fi
log_end "$OUTCOME"
echo "Dispatch finished rc=$RC outcome=$OUTCOME (spend rows appended to $SPEND_LOG)"
tail -n 5 "$LOG_FILE" 2>/dev/null || true
exit "$RC"
