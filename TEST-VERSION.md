# Prosecco V7 · Changes and known issues

I moved the Windows release to Native D3D12 and added a separate preparation button. The starter catalog provides 103,518 pipeline descriptions, including 2,682 compute descriptions. Each PC prepares local files from its own game and graphics hardware.

The revised overlay uses the Prosecco glass and clearly separates shown FPS from real FPS. The detailed view shows resolution, VRAM, pipeline counts and reconstruction status. Use the real rate and lows to compare changes.

The launcher now has separate tree transitions and reflected shadow filtering options. Both start off. The first delays some distant tree changes. The second filters selected opaque reflections. Check for popping or lost detail in motion. I removed the custom Dynamic sun shadows launcher control.

Ground mist and wind-blown dust are intermittent. Preview can demonstrate the effect while natural weather stays clear. Sun shafts depend on the light direction and occlusion. Rain visibility and changes of weather should be checked without a mod overriding the weather.

Apex ANR is optional and separate from the regular renderer. The experimental REBLUR adapter is not bundled. See [Setup](SETUP.md) for compatibility and crash sharing.

## What I want to verify

GPU hangs with device errors 0x887A0005 and 0x887A0006 remain under investigation. I changed how the renderer handles invalid ray inputs, GPU resources still in use and a lost RR input. A new spatial fallback uses the current picture. I have not established that all GPU crashes share one cause or that every affected system is fixed.

| Mode | Reflection path | Main check |
| --- | --- | --- |
| Standard | Game reflections with separately selected reconstruction | Compare RR off and on at the same quality |
| BEER | Full raw input and RR | Reference for wet roads, glass and cars |
| BEER+ | Full BEER with edge-aware filtering | Check thin bright reflections at grazing angles |
| BEER + REBLUR | Optional opaque NRD pass on Performance | Compare with Performance and verify V716_REBLUR |
| BEER + REBLUR + RR | Optional opaque NRD pass on BEER before RR | Compare against BEER for trails and loss of detail |
| BEER Lite | Fixed reduced opaque sampling and RR | Look for flicker and changes in reflected brightness |
| BEER Performance | High with full-size target settings, game filtering and DLSS SR | Watch for smearing, reflections changing size and missing water detail |
| BEER Adaptive | Full or rotating two-thirds opaque sampling, with RR | Watch transitions and compare against full BEER, including a 30 FPS cap |

Use the same save, route, input resolution, weather and frame limit. Leave generation off for the first comparison. Let loading finish, then include the same busy street and an interior. Keep the timer setting the same across runs. Timer reports use **V715_RT** in the launcher log, typically every 300 engine frames. Share the mode, observed issue and the time it happened. Redact personal paths before sharing logs.

## Earlier V7 GPU stability work

With Native pacing enabled, I skip the Streamline window proxy while generation is off and keep presentation on the engine queue. Reflex remains available. External generation and explicit presentation overrides take priority. Setting LARP_SL_ON_DEMAND=0 before starting restores the older proxy route. The 6 GB launcher estimate uses 5.5 GiB as an advisory threshold. Live Windows budgets, allocation failures and actual usage still matter.

I am testing a guard for incomplete indirect arguments and a change to how long BEER holds the GPU views it uses. A failed range check skips the unsafe operation. BEER keeps each set of opaque and translucent input views until its command list retires. The cause of the recurring device hang remains open.

To capture more detail during testing, open Settings → Advanced → Performance and enable GPU crash diagnostics before Play. This can affect speed. Ray Reconstruction now follows my choice even when memory is tight or frame generation is on. It can still fall back if required inputs are missing, the device lacks support or rendering fails. This may increase VRAM pressure. I moved first-person view and the FOV slider to the top of HDR & FX. Keep the previous build for comparison.

## F10 Atmosphere

I added a dedicated Atmosphere tab between HDR & FX and Untested. Select Ground mist or Sun shafts and press Enter or A to cycle, or click a row to advance and right-click to step back. The two shortcuts below still work. Both options reset on relaunch. Existing volumetric quality and lighting settings remain in Untested.

Idle means that Auto is waiting for eligible weather or the right time. Waiting means a matching fog command has yet to arrive. Sent means the renderer recorded that input recently. Check the scene itself for visible light or mist. Off leaves the game's own fog alone.

I want one normal play session with all eight trials switched on. F9 shows performance and F10 opens settings. Keep the same save, normal traffic and preferred graphics. A second warm launch is the best time to judge smoothness.

## Weather and atmosphere

I let an eligible rain or storm event wait up to 30 game minutes for a short hold to clear. It must start gently, finish its full cycle and leave ten minutes before the next scheduled change. A clock jump disarms the retry. Missions and forced weather keep priority.

I kept the original seasonal controls. Eligible morning or dusk mist now has a 30-minute window in game time to find enough room. It starts at zero intensity after a delay, varies slowly and ends before the scheduled weather change. Turning off Seasonal weather variation removes the extra events. A clear day is still possible. I also integrated a separate low mist and directional shafts into the existing fog calculation. The overlay and F10 now use Prosecco's compact dark panels. Play automatically prepares missing shaders and pipelines.

## Quick visual check

- Ctrl+F6 cycles Auto → Preview → Off → Auto. Preview requests low mist even at noon. Auto varies near morning and dusk in eligible free roam. Look along a broad outdoor street from ground level.
- Ctrl+F7 cycles Normal → Strong → Off → Normal. Look toward a low sun past trees or buildings. Strong still requires direct sunlight and a valid shadow sample.
- Keep the camera still for each change. Try both off, then enable one at a time. Check clear roads, underpasses, the waterline and indoor transitions. These shortcuts last for this run.
- V709_AIR logs record the matching programs and the first commands with the controls. They do not prove how the image looked.
- Setting PROSECCO_AIR_V709=0 before startup restores the original fog programs. No pack rebuild is needed.

I added V708_MIST and V708_AIR log lines to distinguish a selected weather blend, actual startup field values and recorded render commands. A command alone cannot tell me what was visible.

## One combined run

Drive downtown, turn round and drive back. Walk past a shaded building or into an interior. Watch distant signs, angled road paint, trees, reflections, lamps and shadows. If the weather changes, look at the sky, visible drops and wet ground separately. Check shelter and leaving a mission. Skip weather mods for this run. A clear day is a valid outcome.

For a problem, keep the logs, time and a short description of the scene. Compare real frames separately from generated frames. A combined run can show whether the result is playable. Individual performance gains need controlled comparisons.

## Fresh-install switches

- Lower memory use keeps fewer unused resources on constrained systems. Check return trips for reloading.
- Frame pacing reduces command-list queries and accounts for scheduler delays.
- Streaming priority lifts the lowest game threads to below normal to reduce starvation under load.
- Delay Streamline startup waits for three seconds of usable input before starting Streamline frame generation.
- BEER light budget limits large indirect lighting batches only when an eligible higher preset is active.
- Natural shade adjusts indirect light in eligible ray-traced passes.
- Seasonal weather variation adds gradual morning or evening mist and occasional rain events between scheduled changes. Each season controls which types can appear. Dynamic weather fix must be enabled.
- Timed rain repair aims to restore missing drops during transitions. Rain fix must be enabled.

16× filtering is on separately. It applies to eligible material textures at a slant. Existing choices are preserved. Selecting a frame generator or BEER does not prove it ran. Check activation and fallback logs. The NVIDIA driver profile stays off by default.

## Limits

The low layer uses depth to estimate the street. Flat roofs or water can look like ground, and enclosed areas may suppress it. Check for camera-dependent edges, flicker and excess brightness. I have no matched gameplay evidence for visual or FPS gains in this build. This package has no benchmark or automatic renderer fallback.
