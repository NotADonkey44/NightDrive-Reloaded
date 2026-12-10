#!/usr/bin/env bash
# Create the reusable QA copy of the live game session, once.
#
# Smoke runs hardlink this cache instead of copying it. A hardlink cannot cross
# volumes, so the QA copy and the smoke scratch must share a volume: both live
# under LARP_SMOKE_ROOT, which keeps that true by construction.
#
#   LARP_SMOKE_ROOT  directory on the volume the caches should be shared on
#   LARP_SMOKE_LIVE  the session to copy from (default: the launcher's own)
#
# Re-run with --refresh to pick up newer live cache contents.
set -u

: "${LARP_SMOKE_ROOT:?set LARP_SMOKE_ROOT to a directory with room for the cache}"
LIVE=${LARP_SMOKE_LIVE:-"$LOCALAPPDATA/Victory Launcher/sessions/larp-19d6bdbc/03EBF90A4A9C7703"}
QA="$LARP_SMOKE_ROOT/qa-seed/session"

refresh=0
[ "${1:-}" = "--refresh" ] && refresh=1

[ -d "$LIVE" ] || { echo "live session not found: $LIVE"; exit 1; }

if [ -d "$QA" ] && [ "$refresh" -eq 0 ]; then
    echo "QA seed already present: $QA"
    echo "  (pass --refresh to rebuild it from the live session)"
    exit 0
fi

echo "=== before ==="
df -m "$LARP_SMOKE_ROOT" 2>/dev/null |
    awk 'NR==2{printf "  free %d GB\n", $4/1024}'

[ -d "$QA" ] && rm -rf "$QA"
mkdir -p "$QA" || exit 1

for kind in cache data; do
    [ -d "$LIVE/$kind" ] || { echo "  missing live/$kind"; exit 1; }
    echo "  copying $kind ..."
    MSYS2_ARG_CONV_EXCL='*' robocopy \
        "$(cygpath -w "$LIVE/$kind")" "$(cygpath -w "$QA/$kind")" \
        /E /NFL /NDL /NJH /NJS /R:1 /W:1 >/dev/null 2>&1
    rc=$?
    [ "$rc" -lt 8 ] || { echo "  robocopy failed for $kind (rc=$rc)"; exit 1; }
done

echo
echo "=== QA seed ready ==="
echo "  $QA"

echo
echo "=== after ==="
df -m "$LARP_SMOKE_ROOT" 2>/dev/null |
    awk 'NR==2{printf "  free %d GB\n", $4/1024}'
