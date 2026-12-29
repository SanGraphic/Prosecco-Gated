// Every setting by the name it has here, where it belongs, and when it makes sense.
// What can be chosen, and what an unset one means, comes from the native side.
import { state, valueOf } from '../core'
import { beerOn, beerSr, maker, unlocks, warpBlock } from '../parts'
import type { Option } from '../view'
import type { Definition, Launch } from '../types'

/** Trials, tests and settings nothing reads. They are not shown and never set from here. */
export const LEFT_OUT = new Set([
  'dynamic_sun',
  'prepareMode', 'desired_fps', 'graphics_quality_preset', 'texture_quality', 'sharpen_intensity', 'subrenderWorkers', 'driveTrace', 'v6Performance',
  'trialA1', 'trialA2', 'trialT1', 'trialC1', 'trialC3', 'trialT3',
])

/**
 * Matters of taste, of this PC or of what was prepared: a pick never touches them. Everything else on the
 * Graphics, Display, Game and Advanced tabs is about quality or speed, and a pick owns it, like the engine's settings.
 */
const PERSONAL = new Set([
  'shadowTrace', 'dynamic_sun', 'xeMfg',
  'upscaler_sharpener', 'upscaler_sharpening', 'motion_blur', 'motion_blur_scale', 'motion_blur_limit', 'depth_of_field', 'vignette', 'aim_vignette',
  'dark_edges', 'heat_haze', 'whiter_sunlight', 'display_mode', 'ultrawide', 'vsync', 'sync_interval', 'allowTearing', 'frame_pacing',
  'gamma', 'hdr', 'hdr_peak_brightness', 'hdr_paper_white', 'hdr_black_level', 'hdr_brightness', 'perfOverlay', 'panel_scale', 'perf_alerts',
  'hidePipelineBanner', 'gameLanguage', 'skipIntro', 'first_person', 'first_person_fov', 'weatherFix', 'rainFix', 'rain_fix', 'ultimateEdition',
  'viceCityPack', 'useMfgUnlocker', 'mfgUnlocker', 'frame_warp', 'frame_warp_reach', 'aniso16', 'prepareMode', 'gpuCrashDiagnostics', 'cardTimes', 'autoDraw', 'dstorageCacheGb',
])

/** What a setting weighs on, from 1 (a little) to 3 (a lot). */
export type Weight = 'GPU' | 'VRAM' | 'CPU' | 'Delay'

type Copy = [name: string, about: string, weighs?: Partial<Record<Weight, number>>]

const COPY: Record<string, Copy> = {
  // Graphics
  console: ['Console quality', 'The console version the graphics start from. Series X adds detail over Series S, PS5 Pro adds more. A change means preparing the shaders again.', { GPU: 2, VRAM: 3 }],
  upscaler: ['Upscaling', 'Renders below your display resolution and rebuilds a sharp image from it. Auto picks the best method for your GPU. TAAU is the game’s own upscaler.', { GPU: 2 }],
  upscaler_mode: ['Upscaling mode', 'Lower modes render fewer pixels for a higher frame rate. DLAA renders at full resolution for the sharpest image.', { GPU: 3, VRAM: 1 }],
  upscaler_sharpener: ['Sharpening filter', 'RCAS looks most natural. CAS brings out fine detail and needs DLSS. NIS sharpens edges hardest.'],
  upscaler_sharpening: ['Sharpness', 'Raise for crisper detail. Too high adds bright halos around edges.'],
  ray_reconstruction: ['Ray Reconstruction', 'An AI model in place of the game’s denoisers. Cleaner, steadier ray-traced reflections and shadows. BEER Performance and standalone REBLUR use DLSS Super Resolution without it.', { GPU: 2, VRAM: 2 }],
  beerMode: ['BEER ray reflections', 'Choose a reflection mode, then restart through Play.', { GPU: 2, VRAM: 2 }],
  global_illumination_quality: ['Global illumination quality', 'Bounced diffuse lighting and probe resolution. Lowering saves ~75 to 185 MB of VRAM on 6 GB cards.', { GPU: 3, VRAM: 2 }],
  reflection_quality: ['Reflection quality', 'Ray-traced reflection sampling and cache detail. Lowering saves ~60 to 190 MB of VRAM.', { GPU: 3, VRAM: 2 }],
  rt_local_shadows: ['Ray-traced local shadows', 'Ray-traced shadows cast by streetlamps and interior lights. Lowering saves ~50 to 210 MB of VRAM.', { GPU: 2, VRAM: 2 }],
  rt_directional_shadows: ['Ray-traced sun shadows', 'Ray-traced directional sunlight shadows. Lowering reduces RT shadow buffer VRAM.', { GPU: 2, VRAM: 1 }],
  bvh_quality: ['RT structure quality', 'Ray-tracing BVH pool budget. Lowering frees ~50 to 100 MB of RT VRAM.', { GPU: 1, VRAM: 3 }],
  volumetrics_quality: ['Volumetrics quality', 'Volumetric fog and light-shaft froxel detail. Lowering saves ~50 to 160 MB of VRAM.', { GPU: 2, VRAM: 2 }],
  volumetrics_lighting_quality: ['Volumetric lighting quality', 'Lighting resolution inside volumetric fog volumes. Lowering saves ~35 to 150 MB of VRAM.', { GPU: 2, VRAM: 1 }],
  volumetrics_raymarch_resolution_unclamped: ['Volumetric full resolution', 'Unclamped froxel ray-march resolution. Off saves ~85 MB at 1080p.', { GPU: 2, VRAM: 2 }],
  local_shadow_quality: ['Local shadow quality', 'Shadow map atlas size for point and spot lights. Lowering saves ~60 to 200 MB of VRAM.', { GPU: 2, VRAM: 2 }],
  shadow_particle_shadows: ['Particle shadows', 'Casts shadows from smoke and particle effects. Off saves ~25 MB of VRAM.', { GPU: 1, VRAM: 1 }],
  subsurface_scatter_quality: ['Subsurface scattering', 'Skin and foliage light scattering buffer quality.', { GPU: 1, VRAM: 1 }],
  water_quality: ['Water quality', 'Water shading and simulation detail.', { GPU: 1, VRAM: 1 }],
  water_lighting_quality: ['Water lighting quality', 'Volumetric and caustic lighting in water.', { GPU: 1, VRAM: 1 }],
  mirror_quality: ['Mirror quality', 'Planar mirror reflection resolution.', { GPU: 1, VRAM: 1 }],
  ssro_sample_count: ['Screen-space samples', 'Sample count for screen-space reflections and occlusion.', { GPU: 2, VRAM: 1 }],
  texture_streaming_quality: ['Texture streaming quality', 'Streaming pool target for nearby surface textures.', { VRAM: 3 }],
  decoration_resolution_shift: ['Decoration texture shift', 'Downscales decoration textures by a power of two to save VRAM.', { VRAM: 2 }],
  neural_rendering: ['Neural Rendering (DLSS 5)', 'NVIDIA’s AI model redoes the lighting and materials of every frame. Experimental, and heavy: about 600 MB of VRAM at 1080p, on top of a lower frame rate. Needs an RTX GPU, driver 610.88 or newer and an upscaler. RTX 20, 30 and 40 use an unofficial build. Downloads 745 MB once.', { GPU: 3, VRAM: 3 }],
  neural_rendering_scale: ['Neural Rendering resolution', 'The size the AI model works at. 50% needs about 350 MB of VRAM at 1080p and softens fine detail.', { GPU: 3, VRAM: 2 }],
  frame_generation: ['Frame generation', 'Inserts generated frames between rendered ones for smoother motion. Adds some input delay, so it works best from 40 FPS up.', { GPU: 1, VRAM: 2, Delay: 2 }],
  frame_generator: ['Frame generation type', 'DLSS uses NVIDIA Streamline. MFG Unlocker adds an optional third-party plugin. XeSS uses Intel’s own runtime. XeSS + MFG Unlocker tries the plugin instead. On AMD and Intel, choose XeSS upscaling first. Check Runtimes first.'],
  shadow_soft_shadows: ['Shadow softness', 'Softens sunlit shadow edges on buildings and streets. This does not change how often shadows move.', { GPU: 1, VRAM: 1 }],
  shadow_long_shadows: ['Long shadows', 'Allow longer shadows at low sun angles. Check the cost around sunrise and sunset.', { GPU: 1, VRAM: 1 }],
  rt_dynamic_shadows: ['Moving object shadows', 'Include moving objects in ray-traced shadows. Separate from the sun’s position.', { GPU: 1, VRAM: 1 }],
  directional_shadow_quality: ['Sun shadows', 'Test Medium separately from softness. Higher resolution can take more VRAM (~130 MB from Medium to High).', { GPU: 2, VRAM: 2 }],
  tree_quality: ['Tree detail', 'Compare branch movement with the shadow cast on the ground. Try Medium independently.'],
  shadow_alpha_shadow_quality: ['See-through shadows', 'The extra transparency map needs tinted shadows or particle shadows. Compare Medium by itself after enabling one of them.', { GPU: 1, VRAM: 1 }],
  useMfgUnlocker: ['Use MFG Unlocker', 'Allows the third-party runtime for DLSS frame generation on RTX 20/30 or 3× and 4× on RTX 40. Choose the multiplier separately.'],
  frame_warp: ['Reflex 2 (Experimental)', 'Combines Reflex Low Latency and Frame Warp. Uses your latest aim before display. Try it with frame generation off first.'],
  frame_warp_reach: ['Frame Warp reach', 'Maximum camera correction per frame. Start at 1.9°. Higher values can smear the edges.'],
  reflex: ['NVIDIA Reflex', 'Lowers input delay by keeping the CPU from queuing frames ahead of the GPU. Boost also holds GPU clocks high and uses more power.'],
  texture_detail: ['Texture quality', 'Lower this first if you run out of VRAM. Each step halves the texture resolution.', { VRAM: 3 }],
  draw_scale: ['Draw distance', 'How far away the game draws detailed objects. Lowering it raises the frame rate, most in the city.', { CPU: 3, GPU: 2 }],
  autoDraw: ['Automatic draw distance', 'Reduces distance only when real FPS stays below 26. Restores it gradually up to your setting when performance improves. Generated frames do not count.'],
  crowd_density: ['Crowd density', 'How many pedestrians are about. Fewer means less CPU load in busy areas.', { CPU: 2 }],
  traffic_density: ['Traffic density', 'How many moving and parked vehicles. Fewer means less CPU load in busy areas.', { CPU: 2 }],
  motion_blur: ['Motion blur', 'Blurs the picture when the camera or a car moves fast.', { GPU: 1 }],
  depth_of_field: ['Depth of field', 'Blurs whatever is outside the camera’s focus, mostly in cutscenes.', { GPU: 1 }],
  vignette: ['Vignette', 'Darkens the corners of the screen.'],
  aim_vignette: ['Aim and speed vignette', 'Darkens the corners while you aim or drive fast.'],
  dark_edges: ['Dark screen edges', 'Darkens the borders of the image. If the edges look blocky with this off, turn it back on.'],
  heat_haze: ['Heat haze', 'Shimmer above hot roads and engines.', { GPU: 1 }],
  whiter_sunlight: ['Whiter sunlight', 'Turns the yellow sun and warm picture towards white. 0% leaves them as they are.'],
  // Display
  display_mode: ['Display mode', 'Alt+Enter switches between them in the game.'],
  resolution: ['Resolution', 'The size the game outputs. Upscaling works towards it.', { GPU: 3, VRAM: 2 }],
  ultrawide: ['Ultrawide', 'Fills 21:9 and wider displays instead of adding black bars.'],
  vsync: ['VSync', 'Matches frames to the display’s refresh rate to prevent tearing. Adds input delay.', { Delay: 2 }],
  frame_rate: ['Frame rate limit', 'A steady lower limit feels smoother than a higher frame rate that jumps. 120 adds CPU load.', { CPU: 2 }],
  frame_pacing: ['Smooth frame pacing', 'Keeps frames evenly spaced when the game runs below the limit. May add a little input delay.', { Delay: 1 }],
  gamma: ['Gamma', 'Mid-tone brightness in SDR. Higher values look darker.'],
  hdr: ['HDR', 'Turn on HDR in the Windows display settings first.'],
  hdr_peak_brightness: ['Peak brightness', 'Set it to your display’s maximum brightness. Too high clips highlights to white.'],
  hdr_paper_white: ['HUD brightness', 'Brightness of the HUD, menus and subtitles in HDR.'],
  hdr_black_level: ['Black level', 'Lower for deeper blacks. Raise it if dark areas lose detail.'],
  hdr_brightness: ['Picture brightness', 'Overall picture brightness in HDR.'],
  perfOverlay: ['Performance overlay', 'FPS, frame times and memory on top of the game. F9 goes through compact, full and off.'],
  panel_scale: ['Performance overlay size', 'The size of the F9 overlay and its text.'],
  perf_alerts: ['Performance alerts', 'Auto warns only when VRAM, memory or shader compiling costs you FPS. F11 hides an alert.'],
  hidePipelineBanner: ['Hide shader progress bar', 'The bar that shows when the game compiles shaders in the background.'],
  // Game
  gameLanguage: ['Game language', 'Text and subtitles in the game.'],
  skipIntro: ['Skip intro videos', 'Goes straight to loading the game.'],
  first_person: ['First-person view', 'On foot and in vehicles. F7 switches views in the game.'],
  first_person_fov: ['First-person field of view', 'How wide you see, in degrees. Zoom still works.'],
  weatherFix: ['Dynamic weather fix', 'Turn it on if the weather stops changing.'],
  rainFix: ['Rain fix', 'Restores missing rain in free roam. Mission weather is not changed.'],
  rain_fix: ['Rain fix override (F10)', 'Set with F10 in the game, and it wins over the line above. Put it back to use Rain fix again.'],
  ultimateEdition: ['Ultimate Edition', 'Turn it on if you own it.'],
  viceCityPack: ['Vice City Pack', 'Turn it on if you own it.'],
  // Advanced
  dlssPreset: ['DLSS preset', 'Selects the DLSS AI model. Each preset trades sharpness against stability differently. K is the usual one.'],
  dlssInt8: ['DLSS INT8 acceleration', 'Runs DLSS faster on RTX 20 and 30. Performance gains more speed for a small loss in image quality.', { GPU: 2 }],
  scaling_mode: ['Render scale', 'Render resolution when Upscaling is set to TAAU.', { GPU: 3 }],
  taa: ['Temporal anti-aliasing', 'Smooths jagged edges by blending several frames.'],
  motion_blur_scale: ['Motion blur strength', '1 is what the game uses.'],
  motion_blur_limit: ['Motion blur limit', 'The longest a blur can get. 16 is what the game uses.'],
  asyncCompute: ['Async compute', 'Runs some GPU work in parallel for a higher frame rate. Turn it off if the graphics driver crashes.', { GPU: 2 }],
  prepareMode: ['Shader preparation', 'Play verifies all known Native pipelines. Use Prepare shaders to do this without starting the game.'],
  lazyPipelines: ['Native pipeline preparation', 'All known pipelines are prepared before Play.'],
  gpuCrashDiagnostics: ['GPU crash diagnostics', 'Records extra detail for crash reports. Slightly lowers the frame rate.'],
  cardTimes: ['Graphics card timer', 'Logs GPU time by ray tracing stage, DLSS, Ray Reconstruction and real frame rate. Restart to apply. Use the same timer setting for every comparison, then turn it off.'],
  shadowTrace: ['Shadow diagnostics', 'Sample the game clock, submitted sun shadows and cascade filters. Leave off for performance comparisons.'],
  streamGuard: ['VRAM guard', 'Holds back extra textures when VRAM runs short.', { VRAM: 2 }],
  cardBudget: ['VRAM limit', 'Your target in MiB. Windows may give the game less. Raising this slider does not allocate memory. Leave it empty for Auto.', { VRAM: 3 }],
  streamBudget: ['Texture streaming budget', 'Limits the memory for streamed textures. Lower is steadier on small GPUs. Empty means no limit and the best quality.', { VRAM: 3 }],
  keptMipsMb: ['Texture cache', 'Extra VRAM kept for textures the game may need again. Leave it empty for Auto.', { VRAM: 2 }],
  mipBias: ['Texture LOD bias', 'Negative values sharpen distant textures. Too low causes shimmering.'],
  aniso16: ['16× anisotropic filtering', 'Sharpens eligible road and wall textures viewed at an angle. Restart the game to apply.', { GPU: 1 }],
  dstorageCacheGb: ['DirectStorage cache size', 'Disk space for unpacked game data, which speeds up loading.'],
  allowTearing: ['Allow tearing', 'With VSync off, shows frames as soon as they are ready for the lowest delay. G-SYNC and FreeSync need it.'],
  sync_interval: ['Sync interval', 'With VSync on, 2 shows a new frame every second refresh. Only sets the frame rate when the limit is off.'],
  mfgUnlocker: ['Custom MFG Unlocker DLL', 'Optional. Leave this empty to use the version in Runtimes. A custom DLL runs code on your PC. Only choose a file you trust.'],
  // Controller
  dsInput: ['PlayStation controller input', 'Auto works for most controllers. Choose SDL if yours is not detected.'],
  dsTriggers: ['Adaptive triggers', 'DualSense trigger resistance.'],
  dsTriggerStrength: ['Trigger strength', 'Strong matches the PS5 version.'],
  dsHaptics: ['Haptic feedback', 'Detailed DualSense vibration. Needs a USB cable.'],
  dsLightbar: ['Light bar', 'Dynamic changes the colour with what happens in the game.'],
  left_stick_sensitivity: ['Left stick sensitivity', 'Below 100% also lowers the top movement speed.'],
  left_stick_curve: ['Left stick response', 'Quadratic gives finer control near the centre of the stick.'],
  right_stick_sensitivity: ['Right stick sensitivity', 'Below 100% also lowers the top turn speed.'],
  right_stick_curve: ['Right stick response', 'Quadratic gives finer control near the centre of the stick.'],
}

export interface Group {
  title: string
  about?: string
  keys: string[]
}

export const TABS: { id: string; name: string; groups: Group[] }[] = [
  { id: 'graphics', name: 'Graphics', groups: [
    { title: 'Image quality', keys: ['console', 'upscaler', 'upscaler_mode', 'upscaler_sharpener', 'upscaler_sharpening'] },
    { title: 'Detail', keys: ['texture_detail', 'draw_scale', 'autoDraw', 'crowd_density', 'traffic_density'] },
    { title: 'Ray tracing', keys: ['beerMode', 'ray_reconstruction', 'bvh_quality'] },
    { title: 'Lighting, fog and shadows', keys: [
      'global_illumination_quality', 'reflection_quality', 'rt_local_shadows', 'rt_directional_shadows', 'rt_dynamic_shadows',
      'volumetrics_quality', 'volumetrics_lighting_quality', 'volumetrics_raymarch_resolution_unclamped',
      'directional_shadow_quality', 'local_shadow_quality', 'shadow_soft_shadows', 'shadow_alpha_shadow_quality', 'shadow_particle_shadows', 'shadow_long_shadows',
    ] },
    { title: 'Frame generation', keys: ['frame_generation', 'frame_generator', 'useMfgUnlocker'] },
    { title: 'Input latency', keys: ['reflex', 'frame_warp', 'frame_warp_reach'] },
    { title: 'Neural Rendering', keys: ['neural_rendering', 'neural_rendering_scale'] },
    { title: 'Effects', keys: ['motion_blur', 'depth_of_field', 'vignette', 'aim_vignette', 'dark_edges', 'heat_haze', 'whiter_sunlight'] },
  ] },
  { id: 'display', name: 'Display', groups: [
    { title: 'Screen', keys: ['display_mode', 'resolution', 'ultrawide', 'vsync', 'frame_rate', 'frame_pacing'] },
    { title: 'Brightness and HDR', keys: ['gamma', 'hdr', 'hdr_peak_brightness', 'hdr_paper_white', 'hdr_black_level', 'hdr_brightness'] },
    { title: 'Overlays', keys: ['perfOverlay', 'panel_scale', 'perf_alerts', 'hidePipelineBanner'] },
  ] },
  { id: 'game', name: 'Game', groups: [
    { title: 'General', keys: ['gameLanguage', 'skipIntro'] },
    { title: 'Camera', keys: ['first_person', 'first_person_fov'] },
    { title: 'Fixes', keys: ['weatherFix', 'rainFix', 'rain_fix'] },
    { title: 'Owned content', keys: ['ultimateEdition', 'viceCityPack'] },
  ] },
  { id: 'advanced', name: 'Advanced', groups: [
    { title: 'Memory', keys: ['streamGuard', 'cardBudget', 'streamBudget', 'keptMipsMb', 'mipBias', 'aniso16', 'dstorageCacheGb'] },
    { title: 'Performance', keys: ['asyncCompute', 'gpuCrashDiagnostics', 'cardTimes', 'shadowTrace'] },
    { title: 'Rendering', keys: ['dlssPreset', 'dlssInt8', 'scaling_mode', 'taa', 'motion_blur_scale', 'motion_blur_limit', 'mfgUnlocker'] },
    { title: 'Presentation', keys: ['allowTearing', 'sync_interval'] },
  ] },
]

export const CONTROLLER: Group[] = [
  { title: 'Sticks', keys: ['left_stick_sensitivity', 'left_stick_curve', 'right_stick_sensitivity', 'right_stick_curve'] },
  { title: 'PlayStation controllers', keys: ['dsInput', 'dsTriggers', 'dsTriggerStrength', 'dsHaptics', 'dsLightbar'] },
]

function deepGroup(key: string): string {
  if (key.includes('shadow') || key.startsWith('rt_') || key === 'bvh_quality') return 'Shadows and ray tracing'
  if (/(lighting|illumination|transmission|subsurface|volumetrics|lens_flares|timecycle)/.test(key) && !key.startsWith('water_')) return 'Light and fog'
  if (/(water|mirror|reflection|ssro)/.test(key)) return 'Water and mirrors'
  if (key.startsWith('vehicle_') || key.startsWith('ped_')) return 'Cars, people and things'
  if (/(lod|texture|tex_|mip|cull|imposter)/.test(key) && !key.startsWith('weapon_')) return 'Textures and distance'
  return 'Cars, people and things'
}

/** The console's own engine settings, straight from its files. */
export function deep(): Group[] {
  const inTabs = new Set(TABS.flatMap(tab => tab.groups.flatMap(g => g.keys)))
  const titles = ['Shadows and ray tracing', 'Light and fog', 'Water and mirrors', 'Textures and distance', 'Cars, people and things']
  const keys = (state.boot?.definitions ?? []).filter(d => d.advanced && !LEFT_OUT.has(d.key) && !inTabs.has(d.key)).map(d => d.key)
  return titles.map(title => ({ title, keys: keys.filter(key => deepGroup(key) === title) })).filter(g => g.keys.length > 0)
}

/** Every setting a pick owns. */
export function quality(): string[] {
  const shown = TABS.flatMap(tab => tab.groups.flatMap(group => group.keys)).filter(key => !PERSONAL.has(key))
  return [...shown, ...(state.boot?.definitions ?? []).filter(d => d.advanced && d.key !== 'dynamic_sun' && !shown.includes(d.key)).map(d => d.key), 'subrenderWorkers']
    .filter(key => definition(key) || ofLaunch(key))
}

export const definition = (key: string): Definition | undefined => state.boot?.definitions.find(d => d.key === key)

export function nameOf(key: string): string {
  return COPY[key]?.[0] ?? definition(key)?.label ?? key
}

// Evaluate both orders of a combination, including profiles imported from another GPU.
export function combinationWarning(key = '', val: unknown = undefined): string {
  const v = (k: string) => key === k ? val : state.values[k]
  const { launch } = state.config
  const fg = v('frame_generation')
  const provider = v('frame_generator')
  const apex = state.parts?.anr === 'apex'
  const warp = v('frame_warp') === 'on'
  const neural = v('neural_rendering') === 'on'
  const int8 = (key === 'dlssInt8' ? val : launch.dlssInt8 ?? 'off') !== 'off'
  const active = fg === '2x' || fg === '3x' || fg === '4x'
  const mfg = key === 'useMfgUnlocker' ? val === true : launch.useMfgUnlocker
  if (apex || state.parts?.anr === 'checkFiles') return 'A legacy Apex package was found. Open Runtimes to uninstall ANR before using Native. Custom files stay protected.'
  if (warp && active && (provider === 'xess' || provider === 'fsr')) return 'Frame Warp is unavailable with XeSS or FSR frame generation. Turn off Frame Warp or change the generator.'
  if (launch.xeMfg && (warp || neural || int8)) return 'XeMFG needs Frame Warp, Neural Rendering and DLSS INT8 off. Choose plain XeSS to leave XeMFG.'
  if (state.hw?.arch === 'ada' && provider === 'dlss' && (fg === '3x' || fg === '4x') && !mfg)
    return 'For RTX 40 choose DLSS 2× or select DLSS + MFG Unlocker before using 3× or 4×.'
  if (neural && active && provider === 'dlss' && mfg && !apex && (needsAddon() || (state.hw?.arch === 'ada' && fg !== '2x')))
    return 'Neural Rendering is paused with MFG Unlocker. Turn off one of them before playing.'
  return ''
}

export function reflectionWarning(mode: string): string {
  if (!mode || mode === 'standard') return ''
  if (idle('beerMode')) return 'This GPU did not pass the RTX and ray tracing checks. Choose Standard under BEER ray reflections.'
  const missing = (beerSr(mode) ? ['dlss'] : ['dlss','dlss-rr']).filter(id => state.parts?.packages?.some(p => p.id === id && p.status === 'Missing'))
  const anr = state.parts?.anr
  const proxy = anr && anr !== 'missing' && !beerSr(mode)
    ? 'OptiScaler can leave Ray Reconstruction unavailable even with frame generation off. If RR stays off, close the game, uninstall ANR in Runtimes and restart.'
    : ''
  return [adapterWarning(mode), proxy, missing.length ? 'Open Runtimes and install ' + missing.map(id => id === 'dlss' ? 'DLSS' : 'Ray Reconstruction').join(' and ') + ' before playing.' : ''].filter(Boolean).join(' ')
}

export function adapterWarning(mode: string): string {
  if (state.parts?.reblur || (mode !== 'reblur' && mode !== 'reblur_rr')) return ''
  const fallback = mode === 'reblur' ? 'BEER Performance' : 'BEER'
  return 'No local NRD adapter detected in native. Expect ' + fallback + ' until a compatible adapter is available.'
}

const REFLECTION_HELP: Record<string, string> = {
  standard: 'Start here for the game’s reflections and your saved upscaler and Ray Reconstruction settings.',
  lite: 'Try Lite on slower RTX cards. Medium reflections trace two of three opaque samples with Ray Reconstruction.',
  performance: 'Try Performance for speed. High reflections use screen hits, game filtering and DLSS Super Resolution with RR off.',
  adaptive: 'Try Adaptive for uneven frame times. Ray Reconstruction stays on while opaque sampling adjusts under sustained load.',
  beer: 'Choose BEER for full reflection sampling with Ray Reconstruction. Use it as the reference for BEER+.',
  plus: 'Try BEER+ for glossy edges. Full sampling and Ray Reconstruction stay on. Nearby surfaces with different angles or roughness have less influence.',
  reblur: 'Experimental NRD filtering. Compare with Performance. Without a compatible adapter in native, BEER Performance runs instead.',
  reblur_rr: 'Experimental NRD filtering with full sampling and Ray Reconstruction. Compare with BEER. Without a compatible adapter in native, regular BEER runs instead.',
}

export function aboutOf(key: string): string {
  if (key === 'beerMode') {
    const mode = state.config.launch.beerMode
    const check = mode === 'reblur' || mode === 'reblur_rr'
      ? ' Check F10 and look for active V716_REBLUR in the log.'
      : ' Check reflection status in F10.'
    const sr = beerSr(mode)
    const required = sr ? ['dlss'] : ['dlss', 'dlss-rr']
    const missing = required.filter(id => state.parts?.packages?.some(p => p.id === id && p.status === 'Missing'))
    const needs = mode === 'standard' ? 'Choose Standard if your GPU lacks RTX or hardware ray tracing.'
      : 'Needs RTX and hardware RT. Forces DLSS, with Ray Reconstruction ' + (sr ? 'off.' : 'on.')
        + (missing.length ? ' Missing in Runtimes: ' + missing.map(id => id === 'dlss' ? 'DLSS' : 'Ray Reconstruction').join(' and ') + '.' : '')
    return [adapterWarning(mode), REFLECTION_HELP[mode] ?? REFLECTION_HELP.standard, needs,
      'Restart the game through Play.' + check].filter(Boolean).join(' ')
  }
  if (key === 'frame_generator' && state.config.launch.anrTrial) return 'Apex ANR 2× is selected. Switching generator or turning generation off removes its isolated OptiScaler files. Restart through Play.'
  if (key === 'frame_generator' && state.parts?.anr === 'apex') return 'Remove legacy ANR in Runtimes before playing. Then choose DLSS, XeSS or FSR.'
  if (key === 'frame_generator' && !state.setup && bareDlss() && chosen(key) === 'dlss') return 'DLSS cannot run by itself on RTX 20 and 30. Choose DLSS + MFG Unlocker, or FSR.'
  if (key === 'frame_generator' && chosen(key) === 'mfg') return 'DLSS via Streamline with the optional MFG Unlocker. Install both in Runtimes. ' + (needsAddon() ? 'Select FSR or XeSS to do without the plugin.' : 'Select plain DLSS to switch the plugin off.')
  return COPY[key]?.[1] ?? definition(key)?.description ?? ''
}

export function weighsOf(key: string): [Weight, number][] {
  return Object.entries(COPY[key]?.[2] ?? {}) as [Weight, number][]
}

/** Kept with the start, not in the file the game's own menu writes. */
export function ofLaunch(key: string): boolean {
  return key === 'resolution' || (!definition(key) && key in (state.boot?.defaultLaunch ?? {}))
}

export function current(key: string): string | number | boolean | null {
  return ofLaunch(key) ? state.config.launch[key] : state.values[key] ?? 'default'
}

export function standard(key: string): string | number | boolean | null {
  return ofLaunch(key) ? state.boot!.defaultLaunch[key] : 'default'
}

export function changed(key: string): boolean {
  const now = current(key)
  return now !== standard(key) && !(definition(key)?.defaultDetail === now && now !== null)
}

/** Everything that is not how it came, under the heading it has elsewhere. */
export function changedGroups(): Group[] {
  return [...TABS.flatMap(tab => tab.groups.map(g => ({ title: g.title === tab.name ? tab.name : `${tab.name}: ${g.title.toLowerCase()}`, keys: g.keys }))),
    ...CONTROLLER, ...deep().map(g => ({ ...g, title: `Engine: ${g.title.toLowerCase()}` }))]
    .map(g => ({ ...g, keys: g.keys.filter(key => shownNow(key) && changed(key)) })).filter(g => g.keys.length)
}

const VALUES: Record<string, Record<string, string>> = {
  console: { 'series-s': 'Series S', 'series-x': 'Series X' },
  beerMode: { standard: 'Standard', lite: 'BEER Lite', performance: 'BEER Performance', adaptive: 'BEER Adaptive', beer: 'BEER', plus: 'BEER+', reblur: 'BEER + REBLUR', reblur_rr: 'BEER + REBLUR + RR' },
  upscaler: { off: 'Game default (TAAU)', dlss: 'DLSS', fsr: 'FSR', xess: 'XeSS' },
  frame_generator: { anr: 'Apex ANR 2× (experimental)', dlss: 'DLSS (NVIDIA Streamline)', mfg: 'DLSS + MFG Unlocker', xemfg: 'XeSS + MFG Unlocker (experimental)', fsr: 'FSR', xess: 'XeSS' },
  upscaler_mode: {
    native: 'Native / DLAA', 'ultra quality': 'Ultra Quality', quality: 'Quality', balanced: 'Balanced', performance: 'Performance', 'ultra performance': 'Ultra Performance',
  },
  upscaler_sharpener: { rcas: 'RCAS', cas: 'CAS', nis: 'NIS' },
  frame_generation: { off: 'Off', '2x': '2×', '3x': '3×', '4x': '4×' },
  neural_rendering_scale: { '25%': '25%', '50%': '50%', '75%': '75%', '100%': '100%' },
  reflex: { off: 'Off', on: 'On', boost: 'Boost' },
  texture_detail: { full: 'Full', '1 level down': 'Half', '2 levels down': 'Quarter' },
  display_mode: { borderless: 'Borderless', windowed: 'Windowed' },
  perf_alerts: { auto: 'Auto', always: 'Always', off: 'Off' },
  prepareMode: { full: 'Full', balanced: 'Balanced', fast: 'Fast' },
  taa: { 0: 'Off', 1: 'On', 2: 'On (alternate)' },
  gameLanguage: {
    auto: 'System default', 'en-US': 'English', 'fr-FR': 'Français', 'de-DE': 'Deutsch', 'it-IT': 'Italiano', 'es-ES': 'Español (España)',
    'es-MX': 'Español (Latinoamérica)', 'pt-BR': 'Português (Brasil)', 'pt-PT': 'Português (Portugal)', 'ru-RU': 'Русский', 'pl-PL': 'Polski', 'ko-KR': '한국어',
  },
  dlssPreset: { default: 'Default (K)', ...Object.fromEntries('MLKJEDCBA'.split('').map(p => [p, `Preset ${p}`])) },
  dlssInt8: {
    off: 'Off', 'auto-precision': 'Auto, precision', 'auto-performance': 'Auto, performance', 'm-int8': 'Preset M, precision',
    'm-perf': 'Preset M, performance', 'l-int8': 'Preset L, precision', 'l-perf': 'Preset L, performance',
  },
  dsInput: { auto: 'Auto', native: 'Native', sdl: 'SDL' },
  dsTriggerStrength: { strong: 'Strong (PS5)', medium: 'Medium', weak: 'Weak', off: 'Off' },
  dsLightbar: { dynamic: 'Dynamic (game)', off: 'Off', blue: 'Blue', red: 'Red', amber: 'Amber', magenta: 'Magenta', white: 'White' },
  left_stick_curve: { linear: 'Linear', quadratic: 'Quadratic' },
  right_stick_curve: { linear: 'Linear', quadratic: 'Quadratic' },
}

/** What is put after a number, for those that would puzzle without. */
const UNITS: Record<string, string> = { hdr_peak_brightness: ' nits', hdr_paper_white: ' nits', first_person_fov: '°', frame_warp_reach: '°' }

export function sayValue(key: string, value: string): string {
  const known = VALUES[key]?.[value]
  if (known) return known
  if (value === 'default') {
    // What sets the limit when nobody does is the game itself.
    const base = key === 'frame_rate' ? null : key === 'upscaler_mode' ? valueOf(key) : definition(key)?.defaultDetail
    if (!base || key === 'resolution' || (/\s/.test(base) && !VALUES[key]?.[base])) return 'Auto'
    return `Auto (${sayValue(key, base)})`
  }
  if (/^\d+x\d+$/.test(value)) return value.replace('x', ' × ')
  if (UNITS[key] && /^\d+(\.\d+)?$/.test(value)) return value + UNITS[key]
  return value.charAt(0).toUpperCase() + value.slice(1)
}

const SIZES = ['3840x2400', '3840x2160', '3440x1440', '2560x1600', '2560x1440', '1920x1200', '1920x1080', '1680x1050', '1664x936', '1280x800', '1280x720']

/** What the game puts out: the one picked, or the biggest that fits the screen the way the engine picks it. */
export function outputOf(): [number, number] {
  const { console: base, resolution } = state.config.launch
  const sides = (size: string) => size.split('x').map(Number) as [number, number]
  if (/^\d+x\d+$/.test(String(resolution))) return sides(String(resolution))
  const { displayWidth: wide, displayHeight: high } = state.hw ?? {}
  if (!wide || !high) return base === 'series-x' ? [3840, 2160] : [1920, 1080]
  const fitting = SIZES.map(sides).filter(([w, h]) => w <= wide && h <= high && w * h <= (base === 'series-x' ? 3840 * 2400 : 2560 * 1440))
  return fitting.find(([w, h]) => w * high === h * wide) ?? fitting[0] ?? [1280, 720]
}

const SHARES: Record<string, number> = { native: 1, 'ultra quality': 0.77, quality: 2 / 3, balanced: 0.58, performance: 0.5, 'ultra performance': 1 / 3 }

/** "1280 × 720": what an upscaling mode renders at. The engine works in blocks of 16. */
export function renderedAt(mode: string): string {
  const up = state.values.upscaler ?? 'default'
  const share = SHARES[mode === 'default' ? valueOf('upscaler_mode') : mode]
  if (!share || up === 'off') return ''
  const dlss = up === 'dlss' || (up === 'default' && maker(state.hw) === 'nvidia')
  const block = dlss && share === 1 ? 1 : 16
  return outputOf().map(side => Math.max(1, Math.min(Math.floor(side / block), Math.round(side * Math.fround(share) / block))) * block).join(' × ')
}

export type Kind = 'switch' | 'choice' | 'slide' | 'number' | 'file'

const NUMBERS: Record<string, { unit: string; empty: string; step?: number }> = {
  cardBudget: { unit: 'MiB', empty: 'Auto' },
  streamBudget: { unit: 'MB', empty: 'No limit' },
  keptMipsMb: { unit: 'MB', empty: 'Auto' },
  dstorageCacheGb: { unit: 'GB', empty: '256' },
  mipBias: { unit: '', empty: 'Off', step: 0.1 },
}
export const numberOf = (key: string) => NUMBERS[key]

const SLIDES = /^(hdr_.+|gamma|upscaler_sharpening|first_person_fov|draw_scale|crowd_density|traffic_density|whiter_sunlight|panel_scale|(left|right)_stick_sensitivity)$/

export function kindOf(key: string): Kind {
  if (key === 'mfgUnlocker') return 'file'
  if (NUMBERS[key]) return 'number'
  if (SLIDES.test(key)) return 'slide'
  if (ofLaunch(key)) return typeof standard(key) === 'boolean' ? 'switch' : 'choice'
  const d = definition(key)
  // Only where it is known what an unset one means can a switch show it.
  return d && d.choices.join() === 'off,on' && ['on', 'off'].includes(d.defaultDetail ?? '') ? 'switch' : 'choice'
}

/** Full size upscaling is only there where the engine takes it. */
function wholeAllowed(): boolean {
  if (state.config.launch.console !== 'series-s') return true
  const [w, h] = outputOf()
  return maker(state.hw) === 'nvidia' && ['default', 'dlss'].includes(state.values.upscaler ?? 'default') && w * h <= 2560 * 1440
}

export function optionsOf(key: string): Option[] {
  const d = definition(key)
  const rtx = maker(state.hw) === 'nvidia'
  let values = d ? ['default', ...d.choices] : Object.keys(VALUES[key] ?? {})
  // The choice an unset one already means is there once, as that.
  if (d?.defaultDetail && values.includes(d.defaultDetail) && VALUES[key]) values = values.filter(v => v !== 'default')
  if (!rtx && ['upscaler', 'frame_generator'].includes(key)) values = values.filter(v => v !== 'dlss')
  if (key === 'frame_generator' && !state.setup) {
    if (mfgChoice()) values.splice(values.indexOf('dlss') + 1, 0, 'mfg')
    if (bareDlss()) values = values.filter(v => v !== 'dlss')
    if (xeChoice()) values.push('xemfg')
    if (rtx && state.parts?.anrTrial && (!state.parts.anr || state.parts.anr === 'missing')) values.push('anr')

  }
  if (!rtx && key === 'upscaler_sharpener') values = values.filter(v => v !== 'cas')
  if (key === 'upscaler_mode' && !wholeAllowed()) values = values.filter(v => v !== 'native')
  const now = key === 'frame_generator' ? chosen(key) : String(current(key))
  if (now !== 'default' && !values.includes(now)) values.push(now)
  if (key === 'frame_generator' && (!state.parts?.anrTrial || state.setup)) values = values.filter(v => v !== 'anr')
  return values.map(value => {
    const size = key === 'upscaler_mode' && renderedAt(value)
    return { value, label: sayValue(key, value) + (size ? `, ${size}` : '') }
  })
}

export function xeChoice(): boolean {
  const vendor = maker(state.hw)
  return vendor === 'amd' || vendor === 'intel' || (vendor === 'nvidia' && ['turing','ampere','ada','blackwell'].includes(state.hw?.arch ?? ''))
}

// Native DLSS and MFG Unlocker are separate choices on supported GPUs.
export function mfgChoice(): boolean {
  return maker(state.hw) === 'nvidia' && ['turing', 'ampere', 'ada'].includes(state.hw?.arch ?? '')
}

/** RTX 20 and 30, which generate frames with DLSS only through MFG Unlocker or DLSS INT8. */
export function needsAddon(): boolean {
  return maker(state.hw) === 'nvidia' && ['turing', 'ampere'].includes(state.hw?.arch ?? '')
}

/** Plain DLSS would have nothing to run on: such a card, and no DLSS INT8. */
function bareDlss(): boolean {
  return needsAddon() && state.config.launch.dlssInt8 === 'off'
}

/** DLSS frame generation is asked for, with nothing on this card that could make it. Auto uses FSR by itself. */
export function dlssStuck(): boolean {
  const { frame_generator, frame_generation } = state.values
  return bareDlss() && !state.config.launch.useMfgUnlocker && state.parts?.anr !== 'apex'
    && frame_generator === 'dlss' && ['2x', '3x', '4x'].includes(frame_generation ?? '')
}

/** These are launch overrides. Keep the user's underlying settings for Standard. */
export function reflectionOverride(key: string): string | undefined {
  const { launch } = state.config
  if (!beerOn(launch) || maker(state.hw) !== 'nvidia') return undefined
  if (key === 'upscaler') return 'dlss'
  if (key === 'ray_reconstruction') return beerSr(launch.beerMode) ? 'off' : 'on'
  if (key === 'reflection_quality') return launch.beerMode === 'lite' ? 'medium' : beerSr(launch.beerMode) ? 'high' : 'ultra'
  return undefined
}

/** What the page shows as chosen: an unset one stands on what it means. */
export function chosen(key: string): string {
  const forced = reflectionOverride(key)
  if (forced !== undefined) return forced
  const now = String(current(key))
  if (key === 'frame_generator' && state.config.launch.anrTrial && !state.setup) return 'anr'
  if (key === 'frame_generator' && now === 'anr') return 'default'
  if (key === 'frame_generator' && now === 'xess' && state.config.launch.xeMfg && !state.setup) return 'xemfg'
  if (key === 'frame_generator' && now === 'dlss' && !state.setup) {

    if (bareDlss()) return state.config.launch.useMfgUnlocker ? 'mfg' : 'dlss'
    if (mfgChoice() && unlocks(state.hw, state.config, state.values) && ['2x', '3x', '4x'].includes(state.values.frame_generation ?? '')) return 'mfg'
  }
  const base = definition(key)?.defaultDetail
  return now === 'default' && base && VALUES[key]?.[base] ? base : now
}

/** Why a setting does nothing the way things are, or nothing when it does. */
export function idle(key: string): string | undefined {
  const { launch } = state.config
  const now = (k: string) => state.values[k] ?? 'default'
  const rtx = maker(state.hw) === 'nvidia'
  const up = reflectionOverride('upscaler') ?? now('upscaler')
  const extra = now('frame_generation')
  const none = extra === 'default' || extra === 'off'
  if (key === 'beerMode' && (state.fit?.rayTracing === false || (state.hw && (['amd','intel'].includes(maker(state.hw)) || /\bGTX\b/i.test(state.hw.gpu ?? ''))))) {
    return 'Choose Standard on this GPU. Other reflection modes require RTX, hardware ray tracing and DLSS. Restart through Play and check F10.'
  }
  if (!rtx && state.hw && ['dlssPreset', 'dlssInt8', 'ray_reconstruction', 'reflex', 'mfgUnlocker', 'useMfgUnlocker', 'neural_rendering', 'neural_rendering_scale'].includes(key)) return 'Needs an RTX GPU.'
  if (reflectionOverride(key) !== undefined) return 'Set by BEER. Choose Standard under BEER ray reflections to use your own setting.'
  if (launch.dsInput === 'sdl' && ['dsTriggers', 'dsTriggerStrength', 'dsLightbar'].includes(key)) return 'Not with SDL input.'
  if (key === 'dsTriggerStrength' && launch.dsTriggers === false) return 'Turn on Adaptive triggers first.'
  if (key === 'first_person_fov' && now('first_person') !== 'on') return 'Turn on First-person view first.'
  if (/^hdr_/.test(key) && now('hdr') !== 'on') return 'Turn on HDR first.'
  if (['upscaler_mode', 'upscaler_sharpening', 'upscaler_sharpener'].includes(key) && up === 'off') return 'Set Upscaling to DLSS, FSR or XeSS first.'
  if (key === 'upscaler_sharpener' && up === 'xess') return 'Not with XeSS.'
  if (key === 'upscaler_sharpener' && now('upscaler_sharpening') === 'off') return 'Raise Sharpness first.'
  if (['dlssPreset', 'ray_reconstruction'].includes(key) && ['off', 'fsr', 'xess'].includes(up)) return 'Only with DLSS upscaling.'
  if (key === 'neural_rendering' && up === 'off') return 'Set Upscaling to DLSS, FSR or XeSS first.'
  if (state.parts?.anr === 'apex' && ['useMfgUnlocker', 'mfgUnlocker'].includes(key)) return 'Paused while OptiScaler is configured for ANR.'
  if (key === 'neural_rendering' && now(key) === 'on' && state.parts?.anr !== 'apex' && unlocks(state.hw, state.config, state.values)) return 'Paused while MFG Unlocker is selected. Using both can hang the GPU.'
  if (key === 'neural_rendering_scale' && now('neural_rendering') !== 'on') return 'Turn on Neural Rendering first.'
  if (key === 'frame_generator' && none) return 'Turn on Frame generation first.'
  if (key === 'frame_warp' || key === 'frame_warp_reach') {
    if (now('frame_warp') === 'on' && now('reflex') === 'off') return 'Only Frame Warp is selected. Turn on NVIDIA Reflex for both features.'
    const block = warpBlock(state.hw, state.config, state.values)
    if (block) return block
    if (key === 'frame_warp_reach' && now('frame_warp') !== 'on') return 'Turn on Reflex 2 first.'
  }
  if (key === 'mfgUnlocker' && !launch.useMfgUnlocker) return 'Turn on Use MFG Unlocker first.'
  if (key === 'scaling_mode' && up !== 'off') return 'Only when Upscaling is set to TAAU.'
  if (key === 'panel_scale' && !launch.perfOverlay) return 'Turn on the Performance overlay first.'
  if (['motion_blur_scale', 'motion_blur_limit'].includes(key) && now('motion_blur') === 'off') return 'Turn on Motion blur first.'
  return undefined
}

/** Lines that would only puzzle people who never touched them. */
export function shownNow(key: string): boolean {
  return key !== 'rain_fix' || current(key) !== 'default'
}

export function terms(query: string): string[] {
  return [...new Set(query.trim().toLowerCase().split(/\s+/).filter(Boolean))].sort((a, b) => b.length - a.length)
}

export function matches(parts: string[], wanted: string[]): boolean {
  const text = parts.join(' ').toLowerCase()
  return wanted.every(term => text.includes(term))
}

/** What a setting can be found by: its name here, its name in the engine and in F10, and what it can be. */
export function wordsOf(key: string, group = ''): string[] {
  const d = definition(key)
  return [nameOf(key), aboutOf(key), group, key, d?.label ?? '', d?.description ?? '', ...Object.values(VALUES[key] ?? {})]
}

export type LaunchChange = Partial<Launch>
