import { go, state, type Place } from '../core'
import { h, type Child } from '../ui'

const destinations: [Place, string][] = [
  ['home', 'Play'], ['sets', 'Save profiles'], ['settings', 'Settings'], ['saves', 'Saves'], ['mods', 'Mods'], ['help', 'Help'],
]

/** Navigation only. Visiting the Play tab must never start the game. */
export function essentials(): Child {
  if (state.setup || !destinations.some(([place]) => place === state.place)) return null
  return h('nav.essentials', { key: 'essentials', 'aria-label': 'Launcher' },
    destinations.map(([id, label]) => {
      const update = id === 'help' && state.update?.updateAvailable
      return h('button', { key: id, type: 'button', onclick: () => go(id),
        'aria-current': id === state.place ? 'page' : null,
        'aria-label': update ? 'Help, update available' : label },
        label, update && h('span.update-dot', { 'aria-hidden': 'true' }))
    }))
}
