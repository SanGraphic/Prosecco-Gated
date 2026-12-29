// The three starting points, and what they are made of: every setting that is about quality or speed.
import { api } from './api'
import template from './graphics-template.json'
import { askWhich, change, putBack, remember, say, state, trouble, write } from './core'
import { changed, chosen, current, ofLaunch, outputOf, quality, standard } from './settings/list'
import type { FitCheck, Launch, Pick, Values } from './types'
import type { Child } from './ui'

const BASE_SERIES_S_1080P_MIB = 5650
const REF_OUTPUT_MP = 2.0736
const REF_INTERNAL_MP = 0.9216

const DEFAULT_BASELINE: Record<string, string> = {
  upscaler: 'dlss',
  upscaler_mode: 'quality',
  texture_detail: 'full',
  global_illumination_quality: 'medium',
  bounced_light_detail: 'medium',
  reflection_quality: 'medium',
  rt_local_shadows: 'low',
  rt_directional_shadows: 'low',
  bvh_quality: 'high',
  volumetrics_quality: 'medium',
  volumetrics_lighting_quality: 'low',
  directional_shadow_quality: 'medium',
  local_shadow_quality: 'medium',
  shadow_soft_shadows: 'medium',
  shadow_alpha_shadow_quality: 'low',
  shadow_grass_shadows: 'low',
  subsurface_scatter_quality: 'medium',
  water_quality: 'medium',
  water_lighting_quality: 'medium',
  mirror_quality: 'medium',
  ssro_sample_count: '2',
  texture_streaming_quality: 'medium',
  decoration_resolution_shift: '1',
  taa: '1',
  frame_generator: 'dlss',
  neural_rendering_scale: '100%',
  draw_scale: '100%',
  crowd_density: '100%',
  traffic_density: '100%',
  resolution: '1920x1080',
}

const TRACKED_VRAM_KEYS = new Set([
  'resolution',
  'upscaler',
  'upscaler_mode',
  'texture_detail',
  'global_illumination_quality',
  'bounced_light_detail',
  'reflection_quality',
  'rt_local_shadows',
  'rt_directional_shadows',
  'rt_dynamic_shadows',
  'rt_lod_light_shadows',
  'bvh_quality',
  'volumetrics_quality',
  'volumetrics_lighting_quality',
  'volumetrics_raymarch_resolution_unclamped',
  'directional_shadow_quality',
  'local_shadow_quality',
  'shadow_soft_shadows',
  'shadow_alpha_shadow_quality',
  'shadow_particle_shadows',
  'shadow_long_shadows',
  'shadow_grass_shadows',
  'subsurface_scatter_quality',
  'water_quality',
  'water_lighting_quality',
  'mirror_quality',
  'ssro_sample_count',
  'texture_streaming_quality',
  'decoration_resolution_shift',
  'frame_generation',
  'frame_generator',
  'ray_reconstruction',
  'neural_rendering',
  'neural_rendering_scale',
  'frame_warp',
  'draw_scale',
  'crowd_density',
  'traffic_density',
  'hdr',
  'taa',
  'vrs_enabled',
  'map_msaa',
])

export function vramDeltasEnabled(): boolean {
  try {
    return typeof localStorage === 'undefined' || localStorage.getItem('prosecco.vramDeltas') !== '0'
  } catch {
    return true
  }
}

export function isVramTracked(key: string): boolean {
  return TRACKED_VRAM_KEYS.has(key)
}

export function defaultVramBaseline(key: string): string {
  return DEFAULT_BASELINE[key] ?? 'off'
}

function normRes(res: [number, number]): [number, number] {
  return res[0] > 0 && res[1] > 0 ? res : [1920, 1080]
}

function stripWrap(raw: string): string {
  const s = raw.trim()
  for (const [prefix, suffix] of [['title (', ')'], ['default (', ')'], ['Auto (', ')']]) {
    if (s.startsWith(prefix) && s.endsWith(suffix)) return s.slice(prefix.length, -suffix.length).trim()
  }
  return s
}

function isDefaultToken(s: string): boolean {
  const low = s.toLowerCase()
  return low === '' || low === 'default' || low === 'title'
}

function parseRes(raw: string, fallback: [number, number]): [number, number] | null {
  const s = stripWrap(raw)
  if (isDefaultToken(s)) return normRes(fallback)
  const m = /^(\d+)\s*[xX×]\s*(\d+)$/.exec(s)
  if (!m) return null
  const w = Number(m[1])
  const h = Number(m[2])
  return w > 0 && h > 0 ? [w, h] : null
}

function parsePct(raw: string, fallback: number): number | null {
  const s = stripWrap(raw)
  if (isDefaultToken(s)) return fallback
  if (s.endsWith('%')) {
    const v = Number(s.slice(0, -1).trim())
    return Number.isFinite(v) ? v / 100 : null
  }
  const v = Number(s)
  return Number.isFinite(v) ? (v > 5 ? v / 100 : v) : null
}

function qualityTier(raw: string, fallback: string): number | null {
  const s = stripWrap(raw)
  const eff = (isDefaultToken(s) ? fallback : s).toLowerCase()
  if (eff === 'low') return 0
  if (eff === 'medium') return 1
  if (eff === 'high') return 2
  if (eff === 'ultra') return 3
  return null
}

function switchOn(raw: string, fallback: boolean): boolean | null {
  const s = stripWrap(raw).toLowerCase()
  if (isDefaultToken(s)) return fallback
  if (s === 'on' || s === 'true' || s === '1') return true
  if (s === 'off' || s === 'false' || s === '0') return false
  return null
}

function clamp(v: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, v))
}

function costMib(key: string, rawValue: string, resolution: [number, number]): number | null {
  const res = normRes(resolution)
  const outMp = (res[0] * res[1]) / 1_000_000
  const resScale = clamp(Math.sqrt(outMp / REF_OUTPUT_MP), 0.65, 1.85)
  const extra = Math.max(0, Math.round((outMp - REF_OUTPUT_MP) * 45))
  const val = stripWrap(rawValue)
  const eff = (isDefaultToken(val) ? defaultVramBaseline(key) : val).toLowerCase()

  switch (key) {
    case 'resolution': {
      const parsed = parseRes(rawValue, res)
      if (!parsed) return null
      const mp = (parsed[0] * parsed[1]) / 1_000_000
      const output = clamp(Math.round((mp - REF_OUTPUT_MP) * 105), -120, 2000)
      const internal = clamp(Math.round((mp * (4 / 9) - REF_INTERNAL_MP) * 260), -180, 3000)
      return output + internal
    }
    case 'upscaler_mode': {
      const scales: Record<string, number> = {
        auto: 2 / 3,
        quality: 2 / 3,
        native: 1,
        'ultra quality': 0.77,
        balanced: 0.58,
        performance: 0.5,
        'ultra performance': 1 / 3,
      }
      const scale = scales[eff]
      if (scale === undefined) return null
      return clamp(Math.round((outMp * scale * scale - REF_INTERNAL_MP) * 260), -180, 3000)
    }
    case 'upscaler': {
      const base = eff === 'dlss' ? 35 : eff === 'xess' ? 30 : eff === 'fsr' ? 20
        : (eff === 'off' || eff === 'taau' || eff === 'game default (taau)') ? 0 : null
      return base === null ? null : Math.round(base * resScale)
    }
    case 'texture_detail':
      if (eff === 'full') return 0
      if (eff === '1 level down' || eff === 'half') return -150
      if (eff === '2 levels down' || eff === 'quarter') return -250
      return null
    case 'global_illumination_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : Math.round([120, 195, 280, 380][t] * resScale)
    }
    case 'bounced_light_detail': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : Math.round([40, 75, 120, 175][t] * resScale)
    }
    case 'reflection_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : Math.round([90, 150, 235, 340][t] * resScale)
    }
    case 'rt_local_shadows': {
      const t = qualityTier(rawValue, 'low')
      return t === null ? null : Math.round([45, 95, 165, 255][t] * resScale)
    }
    case 'rt_directional_shadows': {
      const t = qualityTier(rawValue, 'low')
      return t === null ? null : Math.round([35, 70, 125, 195][t] * resScale)
    }
    case 'rt_dynamic_shadows': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? Math.round(45 * resScale) : 0
    }
    case 'rt_lod_light_shadows': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? 25 : 0
    }
    case 'bvh_quality': {
      const t = qualityTier(rawValue, 'high')
      return t === null ? null : [140, 190, 242, 330][t]
    }
    case 'volumetrics_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : Math.round([55, 105, 175, 265][t] * resScale)
    }
    case 'volumetrics_lighting_quality': {
      const t = qualityTier(rawValue, 'low')
      return t === null ? null : Math.round([30, 65, 115, 180][t] * resScale)
    }
    case 'volumetrics_raymarch_resolution_unclamped': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? Math.round(85 * resScale) : 0
    }
    case 'directional_shadow_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : [96, 160, 290, 450][t]
    }
    case 'local_shadow_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : [80, 140, 225, 340][t]
    }
    case 'shadow_soft_shadows': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : Math.round([20, 45, 85, 140][t] * resScale)
    }
    case 'shadow_alpha_shadow_quality': {
      const t = qualityTier(rawValue, 'low')
      return t === null ? null : [15, 40, 80, 135][t]
    }
    case 'shadow_particle_shadows': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? 25 : 0
    }
    case 'shadow_long_shadows': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? 35 : 0
    }
    case 'shadow_grass_shadows': {
      const t = qualityTier(rawValue, 'low')
      return t === null ? null : [10, 25, 50, 85][t]
    }
    case 'subsurface_scatter_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : Math.round([15, 30, 55, 90][t] * resScale)
    }
    case 'water_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : [35, 65, 110, 175][t]
    }
    case 'water_lighting_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : [15, 35, 65, 105][t]
    }
    case 'mirror_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : [30, 60, 110, 180][t]
    }
    case 'ssro_sample_count': {
      const base = eff === '1' ? 20 : eff === '2' ? 35 : eff === '4' ? 60 : eff === '8' ? 95 : null
      return base === null ? null : Math.round(base * resScale)
    }
    case 'texture_streaming_quality': {
      const t = qualityTier(rawValue, 'medium')
      return t === null ? null : [-150, 0, 180, 420][t]
    }
    case 'decoration_resolution_shift':
      return eff === '0' ? 90 : eff === '1' ? 0 : eff === '2' ? -45 : eff === '3' ? -70 : null
    case 'frame_generation':
      return eff === 'off' ? 0 : eff === '2x' ? 290 + extra : eff === '3x' ? 340 + extra : eff === '4x' ? 390 + extra : null
    case 'frame_generator':
      return (eff === 'dlss' || eff === 'mfg' || eff === 'anr') ? 0 : (eff === 'fsr' || eff === 'xess' || eff === 'xemfg') ? 45 : null
    case 'ray_reconstruction': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? 310 + extra : 0
    }
    case 'neural_rendering': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? 260 + Math.round(160 * (outMp / REF_OUTPUT_MP)) : 0
    }
    case 'neural_rendering_scale': {
      const p = parsePct(rawValue, 1)
      if (p === null) return null
      const s = clamp(p, 0.25, 1)
      return 260 + Math.round(160 * (outMp / REF_OUTPUT_MP) * s * s)
    }
    case 'frame_warp': {
      const on = switchOn(rawValue, false)
      const warpExtra = Math.max(0, Math.round((outMp - REF_OUTPUT_MP) * 25))
      return on === null ? null : on ? 310 + warpExtra : 0
    }
    case 'draw_scale': {
      const p = parsePct(rawValue, 1)
      return p === null ? null : Math.round((clamp(p, 0.2, 1.5) - 1) * 240)
    }
    case 'crowd_density': {
      const p = parsePct(rawValue, 1)
      return p === null ? null : Math.round((clamp(p, 0, 1.5) - 1) * 80)
    }
    case 'traffic_density': {
      const p = parsePct(rawValue, 1)
      return p === null ? null : Math.round((clamp(p, 0, 1.5) - 1) * 110)
    }
    case 'hdr': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? Math.max(24, Math.round(outMp * 24)) : 0
    }
    case 'taa': {
      const base = eff === '0' ? 0 : eff === '1' ? 45 : eff === '2' ? 65 : null
      return base === null ? null : Math.round(base * resScale)
    }
    case 'vrs_enabled': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? Math.round(12 * resScale) : 0
    }
    case 'map_msaa': {
      const on = switchOn(rawValue, false)
      return on === null ? null : on ? 24 : 0
    }
    default:
      return null
  }
}

/** Signed MiB delta when switching `key` from `fromValue` to `toValue` at `resolution`. */
export function vramDeltaMib(key: string, fromValue: string, toValue: string, resolution: [number, number]): number | null {
  const from = costMib(key, fromValue, resolution)
  if (from === null) return null
  const to = costMib(key, toValue, resolution)
  if (to === null) return null
  return to - from
}

/** Formats a signed MiB delta cleanly ("-130 MB", "+85 MB", "0 MB"). */
export function formatVramDelta(deltaMib: number): string {
  if (deltaMib > 0) return `+${deltaMib} MB`
  if (deltaMib < 0) return `${deltaMib} MB`
  return '0 MB'
}

/** Estimates total local VRAM demand in MiB at `resolution`, calibrated 1:1 with `vram_delta.rs`. */
export function estimatedTotalVramMib(resolution: [number, number], lookup: (key: string) => string | undefined): number {
  const res = normRes(resolution)
  let total = BASE_SERIES_S_1080P_MIB + (vramDeltaMib('resolution', '1920x1080', `${res[0]}x${res[1]}`, res) ?? 0)
  const fgVal = lookup('frame_generation')
  const fgActive = fgVal !== undefined && ['2x', '3x', '4x'].includes(stripWrap(fgVal).toLowerCase())
  const nrVal = lookup('neural_rendering')
  const nrActive = nrVal !== undefined && stripWrap(nrVal).toLowerCase() === 'on'

  for (const key of TRACKED_VRAM_KEYS) {
    if (key === 'resolution' || key === 'neural_rendering' || key === 'neural_rendering_scale') continue
    if (key === 'frame_generator' && !fgActive) continue
    const val = lookup(key)
    if (val !== undefined) total += vramDeltaMib(key, 'default', val, res) ?? 0
  }
  if (nrActive) {
    const scale = lookup('neural_rendering_scale') ?? '100%'
    total += costMib('neural_rendering_scale', scale, res) ?? 0
  }
  return Math.max(512, total)
}

/** Returns the active/saved baseline value string for `key` used for pre-Apply delta previews. */
export function baselineVramValue(key: string): string {
  if (key === 'resolution') {
    const raw = String(state.config.launch.resolution ?? 'default')
    if (/^\d+x\d+$/i.test(raw)) return raw
    const [w, h] = outputOf()
    return `${w}x${h}`
  }
  const now = String(chosen(key))
  return now || 'default'
}

/** Signed MiB delta from the currently saved/active setting to `nextValue`. */
export function previewVramDeltaMib(key: string, nextValue: string, resolution: [number, number] = outputOf()): number | null {
  if (!vramDeltasEnabled() || !isVramTracked(key)) return null
  return vramDeltaMib(key, baselineVramValue(key), nextValue, resolution)
}

/**
 * Everything a pick sets. What it does not name goes back to how it came, so that the same pick is the same on
 * every PC.
 */
export function whole(pick: Pick, fit: FitCheck, includeTemplate = true): { values: Values; launch: Partial<Launch> } {
  const keys = quality()
  const values: Values = Object.fromEntries(keys.filter(key => !ofLaunch(key)).map(key => [key, 'default']))
  for (const other of fit.picks) for (const key of Object.keys(other.settings)) values[key] = 'default'
  return {
    values: { ...values, ...pick.settings },
    launch: { ...Object.fromEntries(keys.filter(ofLaunch).map(key => [key, standard(key)])), console: pick.console, resolution: pick.resolution, beerMode: pick.beerMode, streamBudget: pick.streamBudget,
      ...(includeTemplate && pick.playTemplate ? { ...template.launch, cardBudget: pick.cardBudget ?? state.config.launch.cardBudget } : {}) },
  }
}

/** Whether the settings are this pick, to the last key. */
export function isPick(pick: Pick, fit: FitCheck): boolean {
  const { values, launch } = whole(pick, fit)
  return Object.entries(values).every(([key, value]) => (state.values[key] ?? 'default') === value) &&
    Object.entries(launch).every(([key, value]) => state.config.launch[key] === value)
}

const KEY = 'prosecco.pick'
export type Value = string | number | boolean | null

/** What the last pick set, or nothing when none was used with this version. */
function lastPick(): Record<string, Value> | undefined {
  try {
    return JSON.parse(localStorage.getItem(KEY) ?? 'null') ?? undefined
  } catch {
    return undefined
  }
}

/** The settings someone chose for themselves, which this pick would replace. */
export function ownChoices(pick: Pick, fit: FitCheck): string[] {
  const { values, launch } = whole(pick, fit)
  const last = lastPick()
  // An earlier version kept no note of its pick. What a pick could have set is not taken for their own.
  const picked = (key: string, now: Value) => (key === 'frame_generator' && now === 'xess') || fit.picks.some(p => {
    const all = whole(p, fit)
    return (all.values[key] ?? all.launch[key]) === now
  })
  return Object.entries({ ...values, ...launch } as Record<string, Value>).filter(([key, next]) => {
    const now = current(key)
    return now !== next && (last ? now !== (last[key] ?? standard(key)) : changed(key) && !picked(key, now))
  }).map(([key]) => key)
}

/** Reads the settings again: another program, or a file that cannot be written, may have had its way. */
async function arrived(values: Values): Promise<boolean> {
  const there = await write(() => api.loadSettings(state.config.paths.dataDir))
  return Object.entries(values).every(([key, value]) => (there[key] ?? 'default') === value)
}

/** `about` tells what of their own is at stake. Without it nothing is asked. */
export async function usePick(pick: Pick, about?: (keys: string[], to: Record<string, Value>) => Child): Promise<boolean> {
  const { fit } = state
  if (!fit) return false
  const to = whole(pick, fit)
  const own = about ? ownChoices(pick, fit) : []
  if (own.length) {
    const one = own.length === 1
    const replace = await askWhich(`Replace ${one ? 'a setting' : `${own.length} settings`} of your own?`,
      `${one ? 'You changed this one yourself.' : 'You changed these yourself.'} The pick is meant to be used whole, but you can keep ${one ? 'it' : 'them'}.`,
      one ? 'Replace it' : 'Replace them', one ? 'Keep mine' : 'Keep all of mine', about!(own, { ...to.values, ...to.launch } as Record<string, Value>))
    if (replace === undefined) return false
    if (!replace) for (const key of own) {
      delete to.values[key]
      delete to.launch[key]
    }
  }
  const was = remember()
  if (!await change(to)) return false
  try {
    if (!await arrived(to.values)) throw new Error('Not every setting was saved. Close the game if it is running, and pick again.')
  } catch (error) {
    trouble(error)
    return false
  }
  const all = whole(pick, fit)
  try {
    localStorage.setItem(KEY, JSON.stringify({ ...all.values, ...all.launch }))
  } catch {
    // Without the note it only asks a little more than it has to.
  }
  // On the first start there is nothing to go back to.
  if (!state.setup) say('Settings picked. They count from the next start.', ['Undo', () => void putBack(was)])
  return true
}
