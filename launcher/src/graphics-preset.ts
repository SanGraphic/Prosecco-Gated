// The native fit check already accounts for the GPU, processor, memory, drive and display.
// Smaller profiles are optional ceilings on that result. They never pretend the PC is faster.
import { api } from './api'
import { change, putBack, remember, say, state, trouble, write, type Change } from './core'
import detail from './detail.json'
import template from './graphics-template.json'
import { busy } from './run'
import { definition, nameOf, sayValue } from './settings/list'
import type { FitCheck, Launch, Values } from './types'

export type Tier = 0 | 4 | 6 | 8 | 12
// The launcher predicts demand. Crossing a conservative recommendation
// is different from a live allocation failure. Keep the measured line.
export function warnEstimate(card: number, estimate: number, line: number): boolean {
  if (!(line > 0 && estimate > line)) return false
  return card >= 5.5 && card <= 6.1 ? estimate > 5.5 : true
}
export const caption = (n: Tier) => n === 0 ? 'Automatic' : n === 6 ? '6 GB Series S 1:1' : n === 12 ? '12 GB+' : n + ' GB'

export function tier(fit: FitCheck): Tier {
  const gb = fit.vramGb ?? 0
  return gb >= 12 ? 12 : gb >= 8 ? 8 : gb >= 6 ? 6 : gb >= 4 ? 4 : 0
}

// Keep scene controls independent from memory-fit changes. Existing user choices still
// count in the estimate, including a custom VRAM limit and render distance.
const memoryKeys = new Set([
  'upscaler', 'upscaler_mode', 'ray_reconstruction', 'frame_generation', 'frame_generator', 'texture_streaming_quality',
])

export function plan(fit: FitCheck, n: Tier) {
  const detected = tier(fit)
  if (n > detected || (n < 6 && n !== detected)) return
  const [, base] = fit.picks
  if (!base) return
  if (base.playTemplate && (n === 6 || n === 8)) {
    const launch: Partial<Launch> = {
      ...template.launch, console: base.console, resolution: base.resolution,
      beerMode: base.beerMode, streamBudget: base.streamBudget,
      ...(base.cardBudget === undefined ? {} : { cardBudget: base.cardBudget }),
    }
    const values: Values = n < detected ? { ...template.settings } : { ...base.settings }
    if (n < detected) launch.streamBudget = null
    return { values, launch, memoryOnly: false, playTemplate: true }
  }
  const lower = n < detected
  const constrainedRam = fit.ramGb != null && fit.ramGb <= 16
  const mobile4050 = n === 6 && detected === 6 && /\bRTX\s+4050\b/i.test(fit.card ?? '')
  const gtx = /\bGTX\b/i.test(fit.card ?? '')
  const uiPool = n === 6 || n === 8
  const memoryOnly = uiPool || gtx
  const values: Values = memoryOnly
    ? Object.fromEntries(Object.entries(base.settings).filter(([key]) => memoryKeys.has(key)))
    : { ...base.settings }
  const launch: Partial<Launch> = {
    ...(memoryOnly ? {} : { console: base.console }),
    resolution: base.resolution, beerMode: base.beerMode,
    streamBudget: base.streamBudget,
  }
  const rtDlss = !gtx && fit.rayTracing !== false && values.upscaler === 'dlss'
  const community = mobile4050 && base.verdict === 'fits' && base.beerMode === 'beer'
  if (n === 6) {
    launch.streamBudget = Math.min(base.streamBudget ?? 2560, 2560)
    values.texture_streaming_quality = base.settings.texture_streaming_quality === 'low' ? 'low' : 'medium'
    if (lower || mobile4050) {
      const [w, h] = base.resolution.split('x').map(Number)
      if (w > 1920 && w * 9 === h * 16) launch.resolution = '1920x1080'
    }
  }
  if (n === 8 && fit.lineGb > 0) {
    const medium = fit.lineGb >= 6 && !constrainedRam && base.settings.texture_streaming_quality !== 'low'
    values.texture_streaming_quality = medium ? 'medium' : 'low'
    if (!medium) launch.streamBudget = Math.min(base.streamBudget ?? 2560, 2560)
  }
  if (lower || gtx || n < 6) {
    values.frame_generation = 'off'
    delete values.frame_generator
  }
  if (gtx && values.upscaler === 'dlss') values.upscaler = 'fsr'
  if (!rtDlss || lower || (mobile4050 && !community) || values.ray_reconstruction !== 'on') {
    values.ray_reconstruction = 'off'
    launch.beerMode = 'standard'
  }
  return { values, launch, memoryOnly }
}
// Only reset graphics fields a hardware pick or a console detail mode can own.
// Leave display preferences, controls, file locations and explicit driver/CPU limits alone.
export function preview(fit: FitCheck, n: Tier) {
  const target = plan(fit, n)
  if (!target) return
  const owned = new Set([
    ...fit.picks.flatMap(p => Object.keys(p.settings)), ...Object.keys(detail.ps5Pro), ...Object.keys(detail.seriesX),
    'texture_streaming_quality', 'frame_generator', 'reflex', 'neural_rendering', 'neural_rendering_scale', 'taa', 'scaling_mode',
  ])
  const values: Values = {}
  const launch: Partial<Launch> = {}
  const rows: [string, string, string][] = []
  for (const k of new Set([...owned, ...Object.keys(target.values)])) {
    const from = state.values[k] ?? 'default'
    // In first-run setup, fill the untouched scene controls from Recommended.
    if (!target.playTemplate && (k === 'frame_generation' || k === 'frame_generator') && n === tier(fit) && !/\bGTX\b/i.test(fit.card ?? '') &&
        (state.values.frame_generation ?? 'default') !== 'default') continue
    const freshScene = state.setup && n === tier(fit) && n === 6 &&
      /\bRTX\s+4050\b/i.test(fit.card ?? '') && from === 'default' &&
      ['texture_detail', 'draw_scale', 'crowd_density', 'traffic_density'].includes(k)
    if (target.memoryOnly && !memoryKeys.has(k) && !freshScene) continue
    const next = (freshScene ? fit.picks[1].settings[k] : target.values[k]) ?? 'default'
    if (from === next || (!freshScene && !definition(k) && !(k in target.values))) continue
    values[k] = next
    rows.push([nameOf(k), sayValue(k, from), sayValue(k, next)])
  }
  for (const [k, next] of Object.entries(target.launch)) {
    const from = state.config.launch[k]
    if (next === undefined || from === next) continue
    const label = (v: unknown) => (k === 'streamBudget' || k === 'cardBudget') ? v == null ? 'Auto' : v + ' MiB' : sayValue(k, String(v))
    launch[k] = next
    rows.push([k === 'console' ? 'Console base' : nameOf(k), label(from), label(next)])
  }
  return { target, rows, changes: { values, launch }, tier: n, fit }
}

export type Preview = NonNullable<ReturnType<typeof preview>>
export function estimate({ values, launch }: Change) {
  const actual = { ...state.values, ...values }
  for (const [k, v] of Object.entries(actual)) if (v === 'default') delete actual[k]
  return api.howFull({ ...state.config, launch: Object.assign({}, state.config.launch, launch) }, actual)
}

let saving = false
export async function applyProfile(p: Preview): Promise<boolean> {
  if (saving || busy() || p.fit !== state.fit || !p.rows.length) return false
  const fresh = preview(p.fit, p.tier)
  if (!fresh || JSON.stringify(fresh.rows) !== JSON.stringify(p.rows)) return false
  saving = true
  const before = remember()
  try {
    if (!await change(p.changes)) {
      await putBack(before)
      return false
    }
    const saved = await write(() => api.loadSettings(before.config.paths.dataDir))
    if (Object.entries(p.changes.values).some(([k, v]) => (saved[k] ?? 'default') !== v)) {
      throw new Error('The graphics settings could not be verified. Check the settings folder.')
    }
    const after = remember()
    say(caption(p.tier) + ' graphics applied for the next launch.', ['Undo', () => {
      if (busy() || JSON.stringify(after) !== JSON.stringify(remember())) {
        say('Settings changed or the game is running. Your latest choices have been kept.')
        return
      }
      void putBack(before)
    }])
    return true
  } catch (error) {
    await putBack(before)
    trouble(error)
    return false
  } finally {
    saving = false
  }
}
