// Ready-made settings: like a console, or for speed or looks. What fits this very card is in fits.ts.
import { api } from './api'
import detail from './detail.json'
import { change, draw, putBack, remember, say, state, valueOf, type Change } from './core'
import { whole } from './fits'
import { maker } from './parts'
import { definition, nameOf, sayValue, standard } from './settings/list'
import type { HowFull, Values } from './types'

export interface Preset {
  id: string
  name: string
  about: string
  /** What it comes down to, for the card. */
  facts?: [string, string][]
  /** Of graphics memory, below which it is not meant. */
  wants?: number
  set(): Change
}

// Adapted from recompdev/tequila v0.3.0 (49973e7, GPL-3.0) and LMB v0.6.3. On top of Series X. The fit check uses the same lists.
const PRO: Values = detail.ps5Pro

/** Only what this engine knows and takes. */
function pro(): Values {
  return Object.fromEntries(Object.entries(PRO).filter(([key, value]) => state.boot?.definitions.some(d => d.key === key && d.choices.includes(value))))
}

/** PS5 Pro is Series X with more detail. With most of it in place it still is one, whatever was changed since. */
export function consoleNow(): 'series-s' | 'series-x' | 'ps5-pro' {
  if (state.config.launch.console !== 'series-x') return 'series-s'
  const all = Object.entries(pro())
  return all.filter(([key, value]) => state.values[key] === value).length > all.length / 2 ? 'ps5-pro' : 'series-x'
}

/** Takes the extra detail out again, but nothing the person set differently. */
function plain(console: string): Change {
  const values: Values = {}
  if (consoleNow() === 'ps5-pro') {
    for (const [key, value] of Object.entries(pro())) if (state.values[key] === value) values[key] = 'default'
    if (state.values.reflex === 'boost') values.reflex = 'default'
    // The BEER reflections are made of what Ray Reconstruction leaves.
    if (state.values.ray_reconstruction === 'on' && state.config.launch.beerMode === 'standard') values.ray_reconstruction = 'default'
  }
  return { values, launch: { console } }
}

export const CONSOLES: (Preset & { short: string })[] = [
  { id: 'series-s', name: 'Xbox Series S', short: 'Series S', about: '1080p. Asks the least of your card.', set: () => plain('series-s') },
  { id: 'series-x', name: 'Xbox Series X', short: 'Series X', about: '1440p to 4K, with more to see.', wants: 8, set: () => plain('series-x') },
  { id: 'ps5-pro', name: 'PS5 Pro', short: 'PS5 Pro', about: '1440p to 4K, with traced shadows and the most detail.', wants: 12,
    set: () => ({ values: { ...pro(), ...(maker(state.hw) === 'nvidia' ? { ray_reconstruction: 'on', reflex: 'boost' } : {}) }, launch: { console: 'series-x' } }) },
]

const UPSCALER = { nvidia: 'dlss', amd: 'fsr', intel: 'xess', unknown: 'fsr' } as const

/** What a look leaves to the card: the engine's settings, Neural Rendering and the memory limits, as recommended. */
function rest(): Change {
  const { fit } = state
  if (!fit) return {}
  const { values, launch } = whole(fit.picks[1], fit, false)
  const beneath = (key: string) => definition(key)?.advanced || key.startsWith('neural_rendering') || key === 'scaling_mode' || key === 'taa'
  const { console: _, resolution: __, beerMode: ___, ...limits } = launch
  return { values: Object.fromEntries(Object.entries(values).filter(([key]) => beneath(key))), launch: limits }
}

function look(id: string, name: string, about: string, upscaler_mode: string, draw_scale: string, crowd: string, texture_detail = 'full'): Preset {
  return { id, name, about,
    facts: ([['upscaler_mode', upscaler_mode], ['texture_detail', texture_detail], ['draw_scale', draw_scale], ['crowd_density', crowd], ['traffic_density', crowd]] as const).map(([key, value]) => [nameOf(key), sayValue(key, value)]),
    set: () => ({ ...rest(), values: { ...rest().values, upscaler: UPSCALER[maker(state.hw)], upscaler_mode, texture_detail, draw_scale, crowd_density: crowd, traffic_density: crowd } }) }
}

export const LOOKS: Preset[] = [
  look('max-fps', 'Max FPS', 'Highest FPS. Softer image.', 'performance', '50%', '40%', '1 level down'),
  look('performance', 'Performance', 'Smooth FPS with clean visuals.', 'balanced', '70%', '50%'),
  look('balanced', 'Balanced', 'Best mix of sharpness and FPS.', 'quality', '80%', '75%'),
  look('quality', 'Quality', 'Full draw distance and crowds.', 'quality', '100%', '100%'),
]

/** The one in force, if every setting it sets is still the way it left it. */
export const lookNow = (): Preset | undefined => LOOKS.find(p => {
  const { values = {}, launch = {} } = p.set()
  return Object.entries(values).every(([key, value]) => value === 'default' ? !(key in state.values) : valueOf(key) === value) &&
    Object.entries(launch).every(([key, value]) => (state.config.launch[key] ?? standard(key)) === value)
})

export async function usePreset(preset: Preset): Promise<void> {
  const was = remember()
  const to = preset.set()
  if (!await change(to)) return
  const again = to.launch?.console && to.launch.console !== was.config.launch.console
  // While setting up the page shows it, and the shaders come later anyway.
  if (!state.setup) say(`${preset.name} it is, from the next start.${again ? ' The shaders have to be prepared again.' : ''}`, ['Undo', () => void putBack(was)])
}

/** What each of them asks of this card, next to everything else that is set. */
export const asks: Record<string, HowFull | undefined> = {}
let asking = 0

export async function weigh(): Promise<void> {
  const mine = ++asking
  await Promise.all([...CONSOLES, ...LOOKS].map(async preset => {
    const { values = {}, launch = {} } = preset.set()
    const all = Object.fromEntries(Object.entries({ ...state.values, ...values }).filter(([, value]) => value !== 'default'))
    const full = await api.howFull({ ...state.config, launch: { ...state.config.launch, ...launch } as typeof state.config.launch }, all).catch(() => undefined)
    if (mine === asking) asks[preset.id] = full
  }))
  if (mine === asking) draw()
}
