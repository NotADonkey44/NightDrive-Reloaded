#!/usr/bin/env bash
# Archive the live play log with the runtime identity it belongs to.
#
# The launcher rotates play.log -> play-previous.log, so a single new session
# destroys the previous baseline. Each run must be copied out before the next
# one starts, or the comparison cannot be re-verified later.
#
# Usage:  bash tools/launcher/larp/archive-playlog.sh
#         LARP_PLAYLOG_DEST=/some/dir bash tools/launcher/larp/archive-playlog.sh

set -eu

DEST="${LARP_PLAYLOG_DEST:-}"
if [ -z "$DEST" ]; then
  echo "archive-playlog: set LARP_PLAYLOG_DEST to the archive directory" >&2
  exit 2
fi

LOCALAPPDATA="${LOCALAPPDATA:-$HOME/AppData/Local}"
ROOT="$LOCALAPPDATA/Victory Launcher"
SESSIONS="$ROOT/sessions"
RUNS="$ROOT/larp-runtimes"

[ -d "$SESSIONS" ] || { echo "archive-playlog: no sessions folder at $SESSIONS" >&2; exit 1; }
mkdir -p "$DEST"

copied=0
skipped=0

# A session folder holds play.log plus its rotated predecessor and the prepare logs.
while IFS= read -r log; do
  [ -f "$log" ] || continue

  # Which runtime did this session use? The log names the folder outright.
  rid=$(sed 's/\x1b\[[0-9;]*m//g' "$log" \
        | grep -aoE 'larp-runtimes[\\/][0-9A-F]{16,32}' \
        | sed 's|.*[\\/]||' | sort -u | head -1)

  # Python only: this shell's sha256sum emits a backslash-prefixed digest that
  # truncates to a wrong name, which silently mislabels the archive.
  sha="unknown"
  if [ -n "${rid:-}" ] && [ -f "$RUNS/$rid/larp.exe" ]; then
    sha=$(python -B -c 'import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest()[:16])' "$RUNS/$rid/larp.exe" 2>/dev/null || echo unknown)
    [ -n "$sha" ] || sha="unknown"
  fi

  first=$(sed 's/\x1b\[[0-9;]*m//g' "$log" \
          | grep -aoE '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:]{8}' | head -1)
  [ -n "${first:-}" ] || first="no-timestamp"

  # Colons are illegal in Windows names, so flatten the timestamp.
  stamp=$(printf '%s' "$first" | tr ':' '-')
  name="${sha}_${stamp}_$(basename "$log")"

  if [ -f "$DEST/$name" ]; then
    skipped=$((skipped + 1))
    continue
  fi

  cp "$log" "$DEST/$name"
  lines=$(wc -l < "$DEST/$name" | tr -d ' ')
  printf '  kept %-56s %6s lines\n' "$name" "$lines"
  copied=$((copied + 1))
done <<EOF
$(find "$SESSIONS" -maxdepth 3 \( -name 'play.log' -o -name 'play-previous.log' \) -type f 2>/dev/null)
EOF

echo "archive-playlog: $copied copied, $skipped already present, dest $DEST"
[ "$copied" -gt 0 ] || echo "  (nothing new: run a session first, or the archive already has these)"
