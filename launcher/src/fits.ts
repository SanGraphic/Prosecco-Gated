// The three starting points, and what they are made of: every setting that is about quality or speed.
import { api } from './api'
import template from './graphics-template.json'
import { askWhich, change, putBack, remember, say, state, trouble, write } from './core'
import { changed, current, ofLaunch, quality, standard } from './settings/list'
import type { FitCheck, Launch, Pick, Values } from './types'
import type { Child } from './ui'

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
