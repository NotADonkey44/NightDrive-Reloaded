# Launcher tooling

## Packaged smoke tests

`smoke.sh` boots a packaged launcher through the real launch plan and asserts it
reaches the title menu with preparation hidden.

The launcher seeds its scratch session from an existing one, and those caches are
tens of gigabytes. Copying that into a fresh folder for every run filled the
disk, so the seed is shared instead:

* `qa-seed.sh` makes **one** copy of the live session under `LARP_SMOKE_ROOT`.
* `smoke.sh` hardlinks that copy's `cache/` into a single scratch folder on the
  same volume, copies only the small mutable `data/`, and deletes the scratch on
  exit with a trap.

A run therefore costs about 10 MB rather than tens of gigabytes, and the scratch
is removed whether the run passes, fails, or is interrupted.

Set the paths in the environment; nothing is hardcoded:

```
export LARP_SMOKE_ROOT=/path/with/room      # holds qa-seed/, smoke/, smoke-logs/
export LARP_SMOKE_GAME='D:\Your\Title'
tools/launcher/larp/qa-seed.sh              # once
tools/launcher/larp/smoke.sh path/to/VictoryLauncher.exe
```

`cache/` is content addressed, so linking it cannot alter the seed as long as
nothing writes to it in place. `data/` is mutable runtime state, so it is copied
rather than linked: linking it would write through to the seed, which is exactly
what happened the first time this was tried. Keep that split.

Per-run `warm.log` and `play.log` are copied to `$LARP_SMOKE_ROOT/smoke-logs/`
before the scratch is wiped, because they are the evidence a run produces.

`LARP_SMOKE_SEED_LINK=1` is what `smoke.sh` sets to enable linking. Without it,
`Smoke.py` copies the whole seed, which is correct but slow, and it refuses to
link across volumes rather than silently falling back to a huge copy.
