# Prosecco V7 · Setup

Windows x64 · Update version 7.0.18

1. Extract the complete Windows ZIP into its own writable folder. Keep older installations and save backups separate.
2. Open **Prosecco-Launcher.exe**. Select your own compatible game folder and let the launcher check required runtimes. Use **Mods** to see installed packages. Leave weather overrides off when judging natural weather.
3. **Prepare shaders** builds the known pipelines without opening the game. **Play** also waits for the check. If you stop preparation, resume it before playing. Allow extra time and disk space the first time.
4. **Saves** manages game progress. **Save profiles** stores settings. Fresh eligible 6 GB RTX configurations start from the **6 GB Series S 1:1** preset (`DLSS Quality Model K` 720p, `texture_detail=full`, `draw_scale=100%`, `100%` crowds/traffic, `vrs_enabled=off`, `BEER + REBLUR`, `30 FPS` cap, `Reflex Boost`, RR off, frame generation off, with `LARP_PC_JOB_LOOK=15x2`, `LARP_PC_TEXTURE_BIAS=soft`, and `16× AF all_visual` active automatically on native Play). Saved settings and hardware compatibility can change those choices.
5. **F9** cycles small, full and hidden. **F10** opens settings. If a generator is selected but no additional frames arrive, read the real FPS and check the runtime. A multiplier in settings describes the request.
6. **F10 → Atmosphere** has session controls for ground mist and sun shafts. **Ctrl + F6** cycles Auto, Preview and Off for mist. **Ctrl + F7** cycles Normal, Strong and Off for shafts. Auto allows clear intervals. Preview helps you check visibility separately from natural weather.

## Choosing reflections

Close the game. Open **Settings → Graphics → BEER ray reflections**, choose a mode and start again through **Play**. Use **Standard** to return to your saved upscaler and Ray Reconstruction choices. Changing modes leaves those preferences intact.

| Mode | What it uses | When to try it |
| --- | --- | --- |
| Standard | The game’s own reflections. Ray Reconstruction follows your settings. | Start here for compatibility or to isolate a crash. |
| BEER Performance | High reflections with full-size targets, game filtering and DLSS Super Resolution. RR stays off. | First choice to test if RR is slow or drops out. |
| BEER Lite | Medium reflections with two of every three opaque samples and RR. | Try this if you want RR with less tracing. Watch for shimmer on moving cars. |
| BEER Adaptive | RR with full or two-thirds opaque sampling, based on sustained real frame times. | Try this when busy streets slow down. Water and glass keep their usual sampling. |
| BEER | Full samples with RR. | Use as the reference for wet roads, windows and car paint. |
| BEER+ | Full BEER with extra filtering that follows changes in surface angle and roughness. | Compare glossy edges with BEER. It can cost more GPU time. |
| BEER + REBLUR | Experimental NRD specular filtering on the Performance path, followed by DLSS Super Resolution. RR stays off. | Compare with Performance. A missing or rejected adapter leaves Performance in place. |
| BEER + REBLUR + RR | Experimental NRD specular filtering on full BEER before RR. | Compare with BEER. Extra filtering may blur fine details or leave trails. A missing or rejected adapter leaves BEER in place. |

**Check compatibility before you play.** The seven BEER options request RTX, hardware ray tracing and DLSS. Check **Runtimes** for DLSS and, for modes that use it, Ray Reconstruction. If your GPU fails the ray tracing check, choose Standard. Some GPUs also fail Native’s minimum requirements, which changing reflection mode cannot fix.

**Check what ran.** Press **F10** and read the BEER status in Graphics. Check the RR indicator separately. DLSS Super Resolution can stay on after RR drops out. A warning about an adapter means NRD will be skipped. You can cancel the selection or save it for later. If you see an unexpected fallback, restart through Play after fixing the warning.

**Optional REBLUR adapter.** The base download omits the SDK adapter. If you have the matching adapter verified by V7, close both programs, put only **Prosecco-Reblur.dll** in **native** inside your Prosecco folder, next to **Prosecco-Native-V7.exe**, then reopen the launcher. Do not put it in the original game or Windows system directory. A generic NRD.dll cannot replace it. To undo, choose the equivalent base mode, close Prosecco and move the adapter out of native.

Look for **V716_REBLUR active** in the current log. It indicates recorded work. A skip entry means that frame retained its original reflections. REBLUR only treats opaque reflections here. It uses camera motion, short history and an approximate distance when a current full-size ray distance is unavailable. Watch moving vehicles for trails. The two experimental modes can use more memory and time. I have no verified gameplay speedup for either.

## Comparing speed

Open **Settings → Graphics → BEER ray reflections**. Restart through **Play** each time you switch mode. For an instrumented run, search Settings for **Graphics card timer** and switch it on before launch. Switch it off again for normal play. No NVIDIA driver profile change is required.

## Apex Neural Rendering (ANR)

1. Close the game and open **Help → Runtimes**. If an older OptiScaler installation is detected in the normal renderer folder, remove it with the launcher first. Check the backup location. A modified or unrecognised plugin can block removal.
2. Use **Install Apex ANR** for the optional package. The launcher keeps the managed Apex B20 files and OptiScaler in a separate Native folder. Do not install a proxy in the original game folder.
3. Choose **Apex ANR 2×** under Graphics and restart through **Play**. Its first start may need extra preparation. Check F9 for actual frames. A selection alone does not show that the generator ran.
4. Choose another generator or turn generation off to return to the regular renderer. Use the uninstall control in **Runtimes** to remove the managed package. Keep the backup until you have checked your other settings.

## Crash sharing

**Help → Automatically send crash reports** is off by default. Enabling it applies to future launches for your Windows account, independently of profiles. I receive a limited summary through Sentry in the EU when a game started through Play fails and the launcher can diagnose it. This includes the build, failure code and stage, elapsed minutes, GPU family, memory tier, driver, selected graphics modes and an RR warning flag.

The summary excludes raw logs, file paths, names, dumps, screenshots and saves. Sentry receives your IP with the connection and can infer approximate location. You can switch sharing off in the same place. Earlier logs are never uploaded by this switch. A complete system freeze or launcher crash may prevent reporting.

## Hardware

Windows 10 or 11 x64, AVX2 and a compatible Direct3D 12 driver are required. Native also checks mesh shaders, enhanced barriers, resource binding, tiled resources and ray tracing capability. If a hardware check fails, keep the exact message and use the earlier installation.

## Returning to the prior version

Close both programs. Open the earlier installation in its original folder. Use a copy of your save for testing. Avoid sharing active data directories between running copies. The optional NVIDIA driver profile persists independently if you enable it.

Your game files stay separate from Prosecco. See [credits](CREDITS.md), [upstream attribution](native/UPSTREAM-ATTRIBUTION.md) and [build notes](V7-BUILD.md).
