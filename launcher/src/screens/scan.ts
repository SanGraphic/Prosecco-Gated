// Looking for saves and the game: the usual places first, every drive only when asked.
import { api } from '../api'
import { draw, state, trouble } from '../core'
import type { Found } from '../types'

export const scan = {
  found: undefined as Found | undefined,
  /** The quick look, or every drive. */
  going: undefined as 'near' | 'all' | undefined,
  at: '',
  folders: 0,
  /** Every drive was gone through to the end. */
  whole: false,
}

export function hearScan(now: { at: string; folders: number; saves: number }): void {
  if (scan.going !== 'all') return
  scan.at = now.at
  scan.folders = now.folders
  draw()
}

const both = <T>(a: T[], b: T[], id: (item: T) => string): T[] => [...a, ...b.filter(x => !a.some(y => id(y) === id(x)))]

function add(more: Found): void {
  const had = scan.found
  scan.found = had ? {
    ...more, saves: both(had.saves, more.saves, s => s.path), games: both(had.games, more.games, String), settings: both(had.settings, more.settings, String),
  } : more
}

async function look(kind: 'near' | 'all', run: () => Promise<Found>): Promise<void> {
  if (scan.going) return
  scan.going = kind
  scan.at = ''
  scan.folders = 0
  draw()
  try {
    const more = await run()
    if (kind === 'all') scan.whole = !more.stopped
    add(more)
  } catch (error) {
    trouble(error)
  } finally {
    scan.going = undefined
    draw()
  }
}

export const lookNear = (): Promise<void> => {
  // What stood beside the old saves may be different by now.
  scan.found = undefined
  return look('near', () => api.lookForSaves(state.config.paths.dataDir))
}
export const lookEverywhere = () => look('all', () => api.searchForSaves(state.config.paths.dataDir))
export const stopLooking = () => void api.stopSearch().catch(trouble)

/** A folder someone pointed at. Says how many saves were in it. */
export async function lookIn(folder: string): Promise<Found | undefined> {
  try {
    const more = await api.lookInFolder(folder, state.config.paths.dataDir)
    add(more)
    draw()
    return more
  } catch (error) {
    trouble(error)
  }
}
