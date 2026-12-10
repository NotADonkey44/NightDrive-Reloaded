#!/usr/bin/env bash
# Run the packaged smoke test without copying tens of gigabytes.
#
# Hardlinks the QA seed's cache (content addressed, tens of GB) into one scratch
# folder on the same volume and copies only its small mutable data/ folder, then
# removes the scratch on exit. The live session is never touched.
#
# Environment:
#   LARP_SMOKE_ROOT   directory holding qa-seed/, the scratch and the logs
#   LARP_SMOKE_GAME   title folder to launch against
#   LARP_SMOKE_EXE    launcher to test (or pass it as $1)
#
# First run needs the QA seed: tools/launcher/larp/qa-seed.sh
set -u

: "${LARP_SMOKE_ROOT:?set LARP_SMOKE_ROOT to the directory holding qa-seed/}"
: "${LARP_SMOKE_GAME:?set LARP_SMOKE_GAME to the title folder}"

REPO=$(cd "$(dirname "$0")/../../.." && pwd)
QA="$LARP_SMOKE_ROOT/qa-seed/session"
SCRATCH="$LARP_SMOKE_ROOT/smoke"
LOG="$LARP_SMOKE_ROOT/smoke.log"
KEEP="$LARP_SMOKE_ROOT/smoke-logs"
LAUNCHER=${1:-${LARP_SMOKE_EXE:-}}

[ -n "$LAUNCHER" ] || { echo "no launcher: pass one or set LARP_SMOKE_EXE"; exit 1; }

free_gb() {
    df -m "$LARP_SMOKE_ROOT" 2>/dev/null | awk 'NR==2{printf "%.0f", $4/1024}'
}

# rm -rf crawls a quarter of a million hardlinked entries and can give up part
# way; the native delete removes the tree in one pass.
wipe() {
    [ -e "$1" ] || return 0
    pwsh -NoProfile -Command \
        "Remove-Item -LiteralPath '$1' -Recurse -Force -ErrorAction SilentlyContinue" \
        >/dev/null 2>&1
    [ -e "$1" ] && rm -rf "$1" 2>/dev/null
    return 0
}

# The per-run logs are the evidence a smoke run exists to produce and they live
# inside the scratch tree, so keep copies before it is wiped. They are text.
keep_logs() {
    mkdir -p "$KEEP" 2>/dev/null
    for f in warm.log play.log; do
        [ -f "$SCRATCH/$f" ] && cp "$SCRATCH/$f" "$KEEP/$f" 2>/dev/null
    done
    cp "$LOG" "$KEEP/smoke.log" 2>/dev/null
    return 0
}

cleanup() {
    local rc=$?
    keep_logs
    wipe "$SCRATCH"
    if [ -e "$SCRATCH" ]; then
        printf '\n!! scratch survived cleanup: %s\n' "$SCRATCH" | tee -a "$LOG"
    else
        printf '\n=== cleanup ===\n  scratch removed: %s\n  disk free now : %s GB\n' \
            "$SCRATCH" "$(free_gb)" | tee -a "$LOG"
    fi
    exit $rc
}
trap cleanup EXIT INT TERM

[ -f "$LAUNCHER" ] || { echo "launcher missing: $LAUNCHER"; exit 1; }
[ -d "$QA" ] || {
    echo "QA seed missing: $QA"
    echo "run once: tools/launcher/larp/qa-seed.sh"
    exit 1
}

wipe "$SCRATCH"

{
    echo "launcher : $LAUNCHER"
    echo "qa seed  : $QA"
    echo "scratch  : $SCRATCH (cache hardlinked, data copied)"
    echo "started  : $(date -Is)"
    echo "free     : $(free_gb) GB"
    echo "---"
} > "$LOG"

cd "$REPO" || exit 1

LARP_SMOKE_SEED_LINK=1 python -B tools/launcher/larp/Smoke.py \
    "$LAUNCHER" "$LARP_SMOKE_GAME" "$SCRATCH" "$QA" >> "$LOG" 2>&1
rc=$?

{
    echo "---"
    echo "exit     : $rc"
    echo "finished : $(date -Is)"
} >> "$LOG"

exit $rc
