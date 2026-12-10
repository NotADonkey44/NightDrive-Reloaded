# Performance measurement: seven PRs + upstream 14bd1def

Recorded 2026-12-10. Branch `prs-14bd1def`, build `ec941ba50cc9a248`.

## What was compared

| | runtime | build |
|---|---|---|
| before | `5cd324a6` | upstream `1847d32a` |
| after | `ec941ba5` | `+` #5664 #4212 #4234 #4241 #4316 #4914 #4404, upstream `14bd1def` |

Both sessions: 2560x1440, RTX 5070 Ti, DLSS, **8 recording threads**,
`settings.ini` all-default. Same path, same launcher defaults.

## Result: fps is real, stutter reduction is suggestive

Two runs of the *after* build give the noise floor for each metric.

| metric | claimed | noise floor | verdict |
|---|---|---|---|
| fps median | +7.7% | **0.0%** | clears noise |
| ms/frame median | -7.0% | 0.3% | clears noise |
| GPU us/1000 draws | -20.5% | 12.2% | suggestive |
| p99 frame median | -14.4% | 7.0% | clears noise |
| longest frame median | -11.2% | 6.9% | suggestive |
| preparing median | -7.0% | **9.3%** | **inconclusive** |
| frames >100 ms/min | -14.1% | **38.5%** | **inconclusive** |

- **fps median is solid.** Identical 26.5 in both after-runs despite a 13.5%
  difference in draw load; gameplay-only 26.1 vs 26.2 (+0.4%).
- **Stutter improvement is directional, not proven.** The long-frame rate
  moves 1.40 -> 0.86/min between two runs of the same binary, which is larger
  than the claimed before/after change. Need more runs to settle it.
- **`preparing` is not a result.** Reported as -7% earlier; the same-build
  spread is 9.3%. Retracted.

## The draw-load confound

The after-runs saw *heavier* scenes, not lighter:

| | draws/frame median |
|---|---|
| before | 5926 |
| after run A | 6452 |
| after run B | 7321 |

So the after build did more per-frame work and still ran faster. Intensity
matched (5-7k draws): A 27.8 fps vs B 27.5 fps — level. The gain therefore
sits in the heavier bands, which is where submission cost matters.

## Caveats

- Menu windows run at a 60 fps cap and are excluded from gameplay medians.
- Two after-runs, one before-run. The baseline log was **destroyed** by the
  launcher's single-generation rotation before it could be re-verified, so the
  before figures are from computation at the time, not reproducible now.
- `tools/launcher/larp/archive-playlog.sh` now prevents that recurrence.

## Do not repeat the earlier framing

An earlier report claimed "+8% fps, -15% fewer long frames, -20% GPU cost,
-7% preparing" as a single result. Only the fps figure survives scrutiny. The
rest is either suggestive or inside the noise.
