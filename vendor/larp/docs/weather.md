# Weather fix (game build 1.0.2.1)

The title's weather can stay on one preset (usually clear and sunny), and its season on the first chapter's
winter, for a whole playthrough. It is the title's own behaviour, on the consoles as here, and the layer does not
cause it. The `weather_fix` option puts three things right. It is **off by default** and experimental.

## Turning it on

- `F10` → *Weather fix* → on (Classic: the Picture page; New Look: Graphics → Weather), then restart the game, or
- `weather_fix = on` in `data\7952987A\settings.ini`, or
- `LARP_WEATHER_FIX=1` (`LARP_WEATHER_FIX=0` forces it off, whatever the file says).

It is read once at start. `play.log` then has one line: `weather fix: on for build 1.0.2.1 ...`, or why it was left
out. On any other game build nothing is read or changed.

## What it does

| The title's fault | What the fix does |
|---|---|
| A timed weather hold is only cleared after its end time on a path the weather update skips while a weather type is forced or frozen, so the hold stays. | Clears a hold the title's own test says is past, as the title does. |
| Scripts force a weather type (missions and activities do, on purpose) and some never let go. | Lets go of it through the title's own release (which also ends a freeze) when it is still on ten in-game minutes after a save (the title does not save during a mission), or has been on for a whole in-game day. Never while a timed transition or hold runs. |
| The season stays the first chapter's winter whatever the story's progress, and saves keep it. | Asks the title, through its own function, for the season of the furthest story chapter reached: only forward, only at start, after a load or a time skip, or at a new chapter, and never over a season a script has picked since. |

Which weather a day gets stays the title's schedule: four seasons of two cycles each, every cycle dozens of
authored 24-hour patterns. An in-game day is about 48 minutes. Winter is mostly clear by design; the later seasons
bring the showers and storms. So after turning the fix on, expect the sky to start changing within an in-game day
or two, not at once.

Not covered by `weather_fix`: rain that is heard under a clear sky, or a rainy sky with no rain. That is a different
report; see [Rain](#rain).

## What it touches

- One hook at the entry of the title's weather update. Before it is placed, 23 instructions of the title that use
  the addresses involved, and the first bytes of the four functions hooked or called, are compared with build
  1.0.2.1's. One difference places nothing.
- No file is written and no save is edited. The season and the released lock are set through the title's own
  functions, so a save made afterwards holds them as it holds any season the title sets itself. Turning the fix off
  does not take a season back.
- The title's tables behind pointers are copied before they are looked at, with their sizes capped; a table that is
  not as expected leaves the weather alone.

Lines in `play.log` when it acts: `weather fix: cleared an expired weather hold`, `weather fix: let go of a weather
lock a script left behind`, `weather fix: season set to <season>, as the story stands`.

## Rain

Some calendar weather types play rain sounds under a clear sky. Two experimental options change how rain
is drawn. Both are **off by default** and independent of `weather_fix`.

- **Rain clouds** changes the sky and lighting in free roam. Enable it in F10 or set `weather_rain_sky = on` in
  `settings.ini`, then restart. `LARP_WEATHER_RAIN_SKY=1` overrides the file. Falling drops may remain invisible.
  - Rainy weather borrows the atmosphere of the corresponding base type. If it shares its sky with dry
    weather, it borrows the sky too. Heavy rain uses the thunderstorm and tropical storms use the hurricane.
    `LARP_WEATHER_RAIN_SKY=<type>` selects the source type (2-167). Type 36 is a mission's rain.
  - The option requests drops based on the sky and precipitation of the two weather types in the current
    blend. It stops requesting drops under water.
- `LARP_WEATHER_RAIN_LINEAR=1` (`LARP_WEATHER_RAIN_LINEAR_EXP`, environment only), off by default: the rain map's
  coverage value is sent to the card raised to a power below 1, so a partial rain covers more. The title's own value
  is not written.

The sky can change abruptly while a weather type is visible. In a mission or a cutscene with its own atmosphere,
restoration starts at the next successful check. Checks are at least 100 ms apart. A busy lock or unreadable
table can delay restoration. A mission requesting the same drop strength as a saved copy can lose that request.
Safe Mode disables Rain clouds. To return to the original weather on a normal start, set
`LARP_WEATHER_RAIN_SKY=0` and restart. The weather changes are in memory only.

Both options check their code sites on game build 1.0.2.1 and leave other builds alone. If only the drop
instructions differ, Rain clouds changes the sky without requesting drops. It checks the type table counts
(168 types, 25 presets, 26 infos) and base names before lending any sky. It installs before `weather_fix`.
The weather task tries the script mutex before the weather update and skips a busy frame. It reads the
manager globals together and holds the mutex through the changes. It rechecks a modified table about once
a second. See [environment variables](environment-variables.md).

Lines in `play.log` when they act: `weather rain sky: <n> rain types now draw a sky with rain (Base)`, `weather rain
sky: drops asked for at <strength> (types ...)`, `weather rain sky: drops no longer asked for`, and, around missions
and cutscenes, `weather rain sky: the weather is now of: Mission`, `<n> rain types have their own sky again`.

## Credits

- [lowbit/ps5-gta6-weather](https://github.com/lowbit/ps5-gta6-weather) (GPL-3.0): the analysis of the three
  faults, and the logic for the expired hold, the locks left behind and when a season is asked for, ported from it.
- [VI-Patch](https://github.com/ZiZc3/VI-Patch) "Weather fix" by ZiZc3, TaPiOn- and idarius: the story flags and
  the season each stands for.
- [sov87/larp-weather-fix](https://github.com/sov87/larp-weather-fix) (GPL-3.0-or-later): the forward-only season
  and the release through the title's own function follow it.
- Ports to this build: boludoz (PR 4458, from lowbit's), FIocker (PR 3744: the hook, the address checks, the season
  through the title's own function), maxdoorman (PR 3715, from sov87's).
- [KetcappDev/Larp-Universal-Rain-Fix](https://github.com/KetcappDev/Larp-Universal-Rain-Fix) (MIT): the finding
  that the calendar's rain types point at sky presets without rain, and repointing them at the title's own rainy
  presets. The rain sky here is written for larp from that idea; no code of it is used.
- The rain work of the VODKA builds by kGierek and CUWF, on Enlil's rain fix (GPL-3.0-or-later): that the atmosphere
  keeps the sun out as much as the clouds do, which base type goes with how much rain is heard, and the place where
  drops can be asked for. Mandy's rain fix (GPL-3.0-or-later): the copy the title keeps of that place over a still
  scene, and no drops under water. Followed here in larp's own code, under its own locking and checks.
- zorde23 (PRs 5574 and 5618): the rain sky it grew from and the rain linear for this build, and the analysis of the rain map.
