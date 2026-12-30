# Frame generation: what larp does itself, and the OptiScaler + MFG Unlocker setup

larp generates frames itself (F10 → **Frame generation** and **Frame generation method**). This page says what works on which card, and how to add **OptiScaler** and **MFG Unlocker** yourself for 2x–6x on RTX 20/30 cards.

The OptiScaler + MFG Unlocker method for larp was worked out and tested by **maraciuca** and **ProcyonVan** (Fluxer thread *Frame Generation Method | MFG Unlocker & Optiscaler*, pack: [chelugrasu/larpcity_mfg](https://github.com/chelugrasu/larpcity_mfg)). Thank you both.

From v1.4-rc.2 the Windows NVIDIA package includes NVIDIA Streamline in `Larp\bin\streamline\` (NVIDIA's signed production DLLs, unchanged, with NVIDIA's licence texts beside them), as it already includes NVIDIA's DLSS models in `bin\dlss\`. OptiScaler and MFG Unlocker are separate, optional tools for the setup in section 2.

All four v1.4.2 packages include Intel XeSS. You need no extra download for
[upscaling](#xess-super-resolution) or the XeFG files. Leave `bin\xess\libxess.dll`
in place for upscaling. `bin\xefg\` holds `libxess_fg.dll` and
`dlssg_to_xefg_intel_is_better.dll` for frame generation. If any of these files
is missing, the package is incomplete. Unzip the matching FULL zip again.

## 1. What works without adding anything

| Card | Frame generator | Multiplier |
|---|---|---|
| RTX 50 | DLSS | 2x–6x |
| RTX 40 | DLSS | 2x; 3x–6x with F10 → Upscaling & FPS → **Multi frame generation unlock** on (with **Show advanced settings** on) (built in, no extra file; needs DLSS-G 310.1 or newer) |
| RTX 20/30, GTX | FSR, or MVFG | FSR 2x; MVFG up to 6x |
| AMD, Intel | FSR, or MVFG | FSR 2x; MVFG up to 6x |
| NVIDIA RTX, AMD, Intel | [XeSS](#xess-frame-generation-in-f10) | 2x–6x after a restart |

DLSS frame generation does not start on RTX 20/30 cards: NVIDIA's DLSS-G needs an RTX 40 or newer. With no generator named, larp uses FSR there.

**The game's own frames count.** A generated frame is made between two of the game's own. The further apart those are, the more of what moves gets broken edges or a second copy in the generated one, with every generator. When the game itself stays under about 30 frames a second for a while with frame generation on, F10 says so beside **Frame generation**, and `play.log` says it once, the first time F10 does. A lower upscaling mode or lower settings help there; a higher factor does not. It is a warning while frame generation is on, not a count of generated frames: every frame the game presents then counts, also one that got no generated frame with it, such as a menu. Loads, hitches and pauses are left out of the count and of the rate, and what was counted is let go when frame generation is turned off or another generator takes over.

## XeSS frame generation in F10

**dlssg-to-xefg by FakeMichau, tuned by Valarck**. This optional method uses Intel's frame generator on NVIDIA RTX, AMD and Intel cards. The default stays the same. The provider can change Intel's code in memory and hook shared graphics interfaces until exit. Review the [provider source](https://github.com/Valarck82/xefg-FakeMichau-tuned-by-Valarck/tree/58a2deddc49fd7c73b6fae1795c58f7e2cd86911) and Intel's licence before use.

1. All v1.4.2 packages include `dlssg_to_xefg_intel_is_better.dll` (build-34+vlck-v23.1), Intel's signed `libxess_fg.dll` 1.3.1 and both licences in `bin\xefg`. If either file is missing or the wrong version, unzip the matching FULL package again and restart.
2. Leave `LARP_XEFG_PATH` unset to use these files. It can point to another folder with both files. Keep other XeFG loaders out of this run. This method calls the provider directly and needs neither OptiScaler nor Streamline.
3. In F10 choose an upscaler, set **Frame generation method** to **XeSS**, choose **2x** to **6x** under **Frame generation**, apply and restart. The classic menu has the same choice. Alternatively save `frame_generator = xess` in `settings.ini` or start with `LARP_FG_GENERATOR=xess`.
4. Move the camera as play starts. The first pictures are real while larp checks for generated frames. F10 reports the result. A long still scene can fail the check. Missing files, a failed check or a start after a crash with XeSS loaded leave the previous or automatic method in place. Safe Mode skips XeSS.
5. Turning frame generation off and on can reuse the loaded provider. Switching methods stops XeSS for this run. Restart to remove its hooks or to choose it again.

## 2. RTX 20/30: OptiScaler + MFG Unlocker (2x–6x)

How it works: larp gives DLSS frame generation's inputs (depth, motion vectors, camera) to NVIDIA Streamline. OptiScaler answers in DLSS-G's place and makes the frames with Intel's XeSS frame generation (XeFG), which runs on any DirectX 12 card. MFG Unlocker raises XeFG from 2x to multi-frame on non-Intel cards.

Needs: Windows 11 (Windows 10 is untested), an NVIDIA RTX card, a recent driver, larp started once, and DLSS as the upscaler.

The file list below is the pack's, traced back to each file's own release (the pack's DLLs are byte-identical to OptiScaler 0.9.5 and MFG Unlocker 1.7.3). The pack's users report it working on v1.2.6 and v1.3.0 with RTX 2070, 2080, 3070 and 3080 at 1080p.

### Files, and where each comes from

Close the game first. Everything goes into `Larp\bin\` (the folder of `larp.exe`).

1. **OptiScaler 0.9.5 or newer** — <https://github.com/optiscaler/OptiScaler/releases> (GPL-3.0). Copy the archive's contents into `Larp\bin\` (its DLLs, `OptiScaler.ini`, the `D3D12_Optiscaler\` and `Licenses\` folders), then rename `OptiScaler.dll` to **`dxgi.dll`**. The files this setup uses are `dxgi.dll`, `OptiScaler.ini`, and Intel's `libxess_fg.dll` and `libxell.dll`. You do not need its setup script.
2. **MFG Unlocker 1.7.3 or newer** — <https://github.com/dashdogy/MFG-Unlocker/releases>. Copy `MFGUnlocker.dll`, renamed to **`winmm.dll`**. It is unsigned; security software may ask about it.
3. **NVIDIA Streamline 2.14 or newer** — already in **`Larp\bin\streamline\`** from v1.4-rc.2 on (Windows NVIDIA package): nothing to download. On an older package, or one without that folder, take `sl.interposer.dll`, `sl.common.dll`, `sl.dlss_g.dll`, `sl.reflex.dll` and `sl.pcl.dll` from <https://github.com/NVIDIA-RTX/Streamline/releases> (NVIDIA's signed production DLLs; larp checks the signature).

The pack also puts a newer `nvngx_dlss.dll` (DLSS 310.9.16, from <https://github.com/NVIDIA/DLSS>) beside `larp.exe`. larp's own DLSS model is the one in `bin\dlss\`; whether OptiScaler needs a copy beside it has not been tested here, so copy it too if DLSS does not come up.

### `OptiScaler.ini`

Change these lines and leave the rest at `auto`:

```ini
[Upscalers]
Dx12Upscaler = dlss

[FrameGen]
Enabled = true
FGInput = dlssg
FGOutput = xefg

[XeFG]
; generated frames to each: 1 = 2x, 2 = 3x, 3 = 4x, 4 = 5x
InterpolationCount = 1
```

Start at 2x. Leave `[DLSS] RenderPresetOverride` at `auto` (see *Known issues*).

### In the game

1. F10: **Upscaler** DLSS, **Frame generation method** DLSS, **Frame generation** 2x, Reflex on.
2. Load a save. On the main menu and loading screens no frames are generated.
3. Insert opens OptiScaler's menu (the unlocker's panel is in it). The multiplier is OptiScaler's and the unlocker's to set: `InterpolationCount`, their menu, or with the unlocker's "follow" mode larp's F10 multiplier.

From v1.4-rc.1 on, larp finds the two tools by their version resource at start and does the rest itself:

- MFG Unlocker in `bin\` (as `winmm.dll`), `bin\mfg\` or `Larp\mfg\` is used without turning on **Multi frame generation unlock** in F10, and F10 then offers up to 6x.
- With OptiScaler answering for DLSS-G (`FGInput=dlssg` or `nukems`, `Enabled=true`), the Streamline backend is picked. `play.log` says `frame generation: Streamline backend picked for OptiScaler`, and names any Streamline file that is missing.
- The F10 frame generation status says whose frames they are.

On v1.3.1 and older, also turn on F10 → Frames → **MFG Unlocker** (under *Compatibility mods*) and set **Frame generation pacing** to Streamline.

To keep larp from doing this, put one of these in `Larp\user.ps1` (updates keep it; copy `user.example.ps1` to make it), or the same names as `NAME=value` lines in `Larp\user.env`; on an older package without either, in `Larp\bin\launch.ps1`:

```powershell
$env:LARP_MFG_UNLOCKER = '0'    # do not pick an unlocker in larp's folders by itself
$env:LARP_FG_BACKEND   = 'ngx'  # keep larp's own frame generation path
```

The same choices are in F10 → Upscaling & FPS, with **Show advanced settings** on: **Multi frame generation unlock** *off* and **Frame generation pacing** *larp*. Both rows stand on *auto* until you choose, and say in brackets what this run does. A change counts from the next start.

Either line keeps the unlocker out, also the one set up above as `Larp\bin\winmm.dll`: larp then loads Windows' own `winmm.dll`, and the `winmm.dll:` line in `play.log` says `(Windows' own, ...)`, not `(proxy beside larp, ...)`. (Up to v1.4.0 a `winmm.dll` beside `larp.exe` was loaded in any case: move it to a folder outside `Larp\` there. Leave Windows' own in `C:\Windows\System32` where it is.) `LARP_MFG_UNLOCKER_DLL` asks for an unlocker by itself: clear it if you set it.

### Removing it

Remove only the files you added directly to `Larp\bin\` for this setup. Keep the packaged `xess\` and `xefg\` folders and their contents. The external files are `dxgi.dll`, `winmm.dll`, `OptiScaler.ini`, `libxess_fg.dll`, `libxell.dll`, `libxess.dll`, `RTXMFG-*`, `RTX40MFG-*`, and `D3D12_Optiscaler\`.

## 3. Known issues

- **Flicker of things that stand still on screen while the camera moves (a driven car's bumper and wheels), v1.2.5–v1.2.6.** The Streamline backend gave the generator no camera in those versions (#3838). Fixed in v1.3.0: update.
- **Surfaces shimmer or flicker after installing a pack.** Some packs' `OptiScaler.ini` force a DLSS preset (`[DLSS] RenderPresetOverride = true`, `RenderPresetForAll = 1`). Set `RenderPresetOverride = auto`. larp warns about this line in `play.log`.
- **Black, wrong or late textures, stutter.** XeFG, OptiScaler and DLSS all take video memory that larp's streaming budget does not know about. On an 8 GB card lower the stream budget by about 1 GB, use 2x or 3x, and DLSS Balanced or Performance. 16 GB of system memory is tight as well.
- **"DLSS frame generation could not start on this GPU" (#4478).** That is MFG Unlocker's own message: its DLSS-G start failed on an RTX 20/30 card and it holds frame generation off. Without OptiScaler it has no other route. Add OptiScaler as above, or set the frame generator to FSR. larp now says this at start and in F10 when frame generation is on and nothing is generated.
- **"Frame generation was switched off: the screen stayed black with it."** The screen was black in three checks while the game had a picture. To retry in F10, turn generation off, use Apply, then turn it back on and use Apply again. You can also apply a different method. The classic menu takes each change immediately. Larp respects the new choice for the rest of the run. The screen check is off by default. Set `LARP_FG_BLACK_CHECK=1` to enable it or `LARP_FG_BLACK_CHECK=0` to disable it.
- **No generated frames while another window is in front.** Through Streamline, DLSS frame generation generates only for the window in front and goes on when you return to the game. `play.log` then says `no generated frame is shown while the game is not the window in front`, and `generated frames are shown again` afterwards. If the game is in front and nothing is generated, the log's line names the reason.
- **Nothing above 2x in F10.** On v1.3.1 and older this is **MFG Unlocker** (F10 → Frames) being off (importing a settings file without it, or resetting the menu): the unlocker's `winmm.dll` is loaded all the same, but larp holds DLSS at what the card gives. From v1.4-rc.1 on the unlocker is known by its file. If one of the tools' own files was edited, put the original back.
- **An FPS counter disappears when it is moved out of the top left corner.** Reported once and not traced yet (it is not established whether it was OptiScaler's counter, the unlocker's or larp's F9 panel). Leave the position at its default.
- **`nv-profile --mb`** sets the NVIDIA driver's shader heap for larp. It has nothing to do with frame generation and is not needed for this.
- **Generated frames are not free.** They do not lower input delay; 5x on a card that renders 20 frames a second still answers like 20.

## 4. AMD and Intel

FSR frame generation (2x) and MVFG (up to 6x) are built in and need nothing added. [XeSS frame generation](#xess-frame-generation-in-f10) (2x–6x) is included and takes effect after a restart. FSR's multi-frame mode is not in the FidelityFX runtime larp loads. The OptiScaler route above starts from DLSS frame generation's inputs, which larp offers on NVIDIA cards only.

## XeSS super resolution

XeSS-SR is upscaling, not XeFG (frame generation). larp has an XeSS
upscaler of its own: choose **xess** as the upscaler in F10, or start with
`LARP_UPSCALER=xess`. It runs on Intel Arc and on other makers' cards with
shader model 6.4, with the upscaler modes of the other upscalers, the
layer's sharpening and larp's frame generation. It answers only where it is
chosen: no card's default is XeSS.

Choosing XeSS loads the included `bin\xess\libxess.dll` under the Intel
Simplified Software License. `LARP_XESS_PATH` overrides its folder. If you
set it, clear it to use the packaged copy. A missing or
incompatible library leaves the game's own upscaler active. Check F10 or
`play.log` for the reason. If XeSS refuses a frame, larp tries plain
enlargement while the XeSS context remains active. To return to the game's
upscaler, restart with `LARP_UPSCALER=off`.
See `LARP_XESS_CLEAN` and `LARP_XESS_REACTIVE` in the
[environment-variable reference](environment-variables.md).

## XeSS super resolution on Intel Arc (experimental)

This section is about another route to XeSS, through OptiScaler, not about
larp's own `xess` upscaler above: with `LARP_UPSCALER=xess` larp calls
XeSS itself and OptiScaler is given no FidelityFX dispatch.

A possible external route is OptiScaler's DirectX 12 FidelityFX input. larp
has an FSR path which passes upscaling descriptions to AMD's FidelityFX
loader. [OptiScaler 0.9.5](https://github.com/optiscaler/OptiScaler/blob/v0.9.5/OptiScaler.ini)
offers XeSS as a DX12 output and
[hooks the FidelityFX loader](https://github.com/optiscaler/OptiScaler/blob/v0.9.5/OptiScaler/proxies/FfxApi_Proxy.h).
The combination has not been validated with larp on Intel Arc. It is an
opt-in experiment, not a feature promised by this release.

If you already installed OptiScaler from its official release (the
OptiScaler-only step above, without MFG Unlocker), try only its upscaler
first. Leave the packaged XeSS files in their folders. Keep both larp and OptiScaler frame generation
off for this test. Save a copy of your original settings, then edit the
existing sections in `OptiScaler.ini`:

```ini
[Upscalers]
Dx12Upscaler=xess

[Inputs]
EnableFfxInputs=true
UseFfxInputs=true
EnableHotSwapping=false

[FrameGen]
Enabled=false
```

Choose **FSR** as larp's upscaler in F10 (or `LARP_UPSCALER=fsr` if
overriding the setting at startup); XeSS is the output selected in
OptiScaler, not in larp. Start with one unchanged render size, e.g.
Balanced, and no dynamic quality changes. The startup note that XeSS was
requested is not evidence that the external hook attached. Check that the
OptiScaler Insert menu actually reports FidelityFX input and XeSS output;
include both its log and `play.log`, GPU/driver, render size and a short
comparison without frame generation if reporting results. A failure to
attach, unsupported dimensions or a device loss means the experiment has
not passed. Do not add vendor spoofing, replace SDK binaries or mix in
other mod changes trying to force it.

For a comparison, remove only the OptiScaler files you added (see the
removal section) and restore the settings and files you backed up before
installation. Do not remove unrelated mods or libraries. The built-in FSR
option works without OptiScaler where the FidelityFX runtime supports the
card. Do not infer a frame-rate improvement from choosing XeSS or from
the startup note.
