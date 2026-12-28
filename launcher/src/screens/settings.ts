// Every setting there is, in tabs. The first one fills many of them in at once.
import { draw, go, onLeave, setName, state } from '../core'
import { run } from '../run'
import type { Screen } from '../screen'
import { ACTIONS, keys, listenForKeys, readKeys, stopWaiting } from '../settings/keys'
import { changed, changedGroups, deep, matches, shownNow, TABS, terms, wordsOf, CONTROLLER, type Group } from '../settings/list'
import { asks, CONSOLES, consoleNow, LOOKS, lookNow, usePreset, weigh, type Preset } from '../presets'
import { reset, set, setting } from '../settings/rows'
import { h, type Child } from '../ui'
import { icon, lead, link, main, note, small, title, word } from '../view'
import { gb } from '../words'
import { controls, keyRow } from './controls'
import { folders } from './game'
import { beginGraphics, graphicsPanel } from './graphics-preset'

/** How full the glass is, and what that means. */
function fullness(): Child {
  const { full } = state
  if (!full || full.vramGb <= 0 || full.verdict === 'unknown') return state.fit?.card ? `On your ${state.fit.card}` : null
  const over = full.verdict === 'over'
  return [h('span', null, `Needs ${gb(full.needsGb)} GB. `), h('span', { class: over ? 'over' : 'fine' },
    full.needsGb > full.vramGb ? 'Too much for your card.' : over ? 'Busy streets get tight.' : full.verdict === 'tight' ? 'Just fits.' : 'Plenty of room.')]
}

const whenItCounts = () => run.stage === 'playing' ? 'The game is running with the settings it started with. Changes count from the next start.' : 'Changes count from the next time you press Play.'

const at = { tab: 'presets', query: '' }

/** Every setting that can be put back in one go: the lines of a tab, never the keys. */
function linesOf(id: string): string[] {
  const groups = id === 'engine' ? deep() : TABS.find(t => t.id === id)?.groups ?? []
  return groups.flatMap(g => g.keys).filter(key => shownNow(key) && changed(key))
}

const NAMES: [id: string, name: string][] = [['presets', 'Presets'], ...TABS.slice(0, 2).map(t => [t.id, t.name] as [string, string]), ['controls', 'Controls'], ...TABS.slice(2).map(t => [t.id, t.name] as [string, string]), ['engine', 'Engine'], ['launcher', 'Launcher']]

/** The way to only those that are not how they came. */
function changedLink(): Child {
  const n = changedGroups().reduce((all, g) => all + g.keys.length, 0)
  return n > 0 && [' ', link(`${n} changed`, () => openTab('changed'), { 'aria-pressed': at.tab === 'changed' })]
}

function openTab(id: string): void {
  stopWaiting()
  at.tab = id
  at.query = ''
  draw()
  document.querySelector('.scroll')?.scrollTo(0, 0)
}

/** From anywhere, straight to one of the tabs. */
export function openSettings(tab = 'graphics'): void {
  openTab(tab)
  go('settings')
}

export function searchSettings(): void {
  go('settings')
  queueMicrotask(() => document.getElementById('search')?.focus())
}

function group({ title, about, keys: list }: Group, wanted: string[] = [], keep?: (key: string) => boolean): Child {
  const shown = list.filter(key => shownNow(key) && (!keep || keep(key)))
  return shown.length ? h('section.part', { key: title }, h('h2', null, title), about && note(about), h('ul.rows', null, shown.map(key => setting(key, wanted)))) : null
}

function found(): Child {
  const wanted = terms(at.query)
  const groups = [...TABS.flatMap(tab => tab.groups.map(g => ({ ...g, title: g.title === tab.name ? tab.name : `${tab.name}: ${g.title.toLowerCase()}` }))),
    ...CONTROLLER, ...deep().map(g => ({ ...g, title: `Engine: ${g.title.toLowerCase()}` }))]
  const lists = groups.map(g => group(g, wanted, key => matches(wordsOf(key, g.title), wanted))).filter(Boolean)
  const pressed = keys.now ? ACTIONS.flatMap(([name, , list]) => list.filter(a => matches([a.name, a.about ?? '', name, 'key keyboard controls'], wanted))) : []
  if (!lists.length && !pressed.length) return h('div.part', null, lead(`Nothing here is called “${at.query.trim()}”. Try a shorter word.`))
  return [lists, pressed.length ? h('section.part', { key: 'keys' }, h('h2', null, 'Keys'), h('ul.rows', null, pressed.map(a => keyRow(a, wanted)))) : null]
}

function preset(p: Preset, on: boolean, mark: Child = null): Child {
  const full = asks[p.id]
  const over = full?.verdict === 'over'
  const card = state.full?.vramGb ?? 0
  return h('button.pick.preset', { key: p.id, type: 'button', 'aria-pressed': on, onclick: () => usePreset(p).then(weigh) },
    mark, h('b', null, p.name), h('small', null, p.about),
    p.facts && h('span.inside-pick', null, p.facts.map(([name, value]) => h('span', { key: name }, name, h('strong', null, value)))),
    h('i', { class: over ? 'over' : '' }, p.wants && card && card < p.wants - 0.5 ? `Wants ${p.wants} GB`
      : full && full.vramGb > 0 && full.verdict !== 'unknown' ? `${gb(full.needsGb)} of ${Math.round(full.vramGb)} GB` : ''))
}

function presets(): Child {
  const now = consoleNow()
  const look = lookNow()
  return [
    graphicsPanel(() => void weigh()),
    h('details.gfx-more', { key: 'more-presets' }, h('summary', null, 'Advanced console and quality presets'),
    h('section.part', { key: 'consoles' }, h('h2', null, 'Console preset'),
      h('div.picks.three', { role: 'group', 'aria-label': 'Console preset' }, CONSOLES.map(p => preset(p, p.id === now, h('span.mark-of', { 'aria-hidden': 'true' }, { 'series-s': 'S', 'series-x': 'X' }[p.id] ?? '5')))),
      h('p.note', { style: 'margin-top:10px' }, 'Sets the console version the graphics start from. Going from one to another means preparing the shaders again.')),
    h('section.part', { key: 'looks' }, h('h2', null, 'Quality preset'),
      h('div.picks.four', { role: 'group', 'aria-label': 'Quality preset' }, LOOKS.map(p => preset(p, p === look))),
      h('p.note', { style: 'margin-top:10px' }, 'Sets upscaling, texture quality, draw distance, and crowd and traffic density. Goes on top of the console preset. Frame generation stays as it is.')),
    ),
    !state.setup && h('div.after', { key: 'more' }, small('Saved sets', () => go('sets'))),
  ]
}

function changes(): Child {
  const groups = changedGroups()
  if (!groups.length) return h('div.part', null, lead('Nothing. Every setting is how it came.'))
  const all = groups.flatMap(g => g.keys)
  return [groups.map(g => group(g)), h('div.after', { key: 'back' }, small('Reset all of these', () => reset(all)))]
}

export function daylight(): Child {
  const entries = [
    ['shadow_long_shadows', 'on', 'Long sun shadows'],
    ['shadow_soft_shadows', 'high', 'High softness'],
    ['directional_shadow_quality', 'medium', 'Medium sun shadows'],
  ]
  return h('section.part', { key: 'daylight' }, h('h2', null, 'Sun shadows'),
    h('div.buttons', null, entries.map(([key, value, title]) => {
      const selected = state.values[key] === value
      const supported = state.boot?.definitions.some(d => d.key === key && d.choices.includes(value))
      return supported && small(selected ? 'Reset ' + title : title, () => set(key, selected ? 'default' : value),
        { key, 'aria-pressed': selected })
    })),
    note('Reset uses the game default. Undo restores your previous choice. Shadow diagnostics are in Advanced.'))
}

function tab(): Child {
  if (at.tab === 'changed') return changes()
  if (at.tab === 'presets') return presets()
  if (at.tab === 'launcher') return [
    !state.setup && h('div.buttons', { style: 'margin-top:20px' },
      small('Mods', () => go('mods')), small('Save profiles', () => go('sets')), small('Runtimes', () => go('parts'))),
    folders(),
  ]
  if (at.tab === 'controls') return controls()
  if (at.tab === 'engine') {
    return [word('Experimental engine controls. Some can cause rendering errors.'), daylight(), deep().map(g => group(g)), putBackTab()]
  }
  return [at.tab === 'graphics' && !state.setup && word('Install or check Frame Warp, MFG Unlocker and frame generation providers.', small('Runtimes', () => go('parts'))),
    TABS.find(t => t.id === at.tab)!.groups.map(g => group(g)), putBackTab()]
}

function putBackTab(): Child {
  const lines = linesOf(at.tab)
  return lines.length > 0 && h('div.after', { key: 'back' }, small(`Reset this tab (${lines.length})`, () => reset(lines)))
}

export const settings: Screen = {
  plate: fullness,
  enter() {
    beginGraphics()
    void weigh()
    if (!keys.wait) void readKeys()
    onLeave(listenForKeys())
    onLeave(() => { at.query = '' })
  },
  draw() {
    const searching = !!at.query.trim()
    return [
      h('div.titles', null, title('Settings'),
        h('label.field.find-one', null, icon('search', 18), h('input', {
          id: 'search', type: 'text', placeholder: 'Search every setting', 'aria-label': 'Search every setting', value: at.query, autocomplete: 'off', spellcheck: 'false',
          oninput: (e: Event) => { at.query = (e.target as HTMLInputElement).value; draw() },
          onkeydown: (e: KeyboardEvent) => { if (e.key === 'Escape' && at.query) { e.stopPropagation(); at.query = ''; draw() } },
        }))),
      state.setup ? note('What you picked is filled in. Change what you like, then carry on.', changedLink())
        : note(whenItCounts(), ' You are on ', link(setName(), () => go('sets')), ' with', changedLink() || ' nothing changed'),
      h('div.tools', null, h('div.tabs', { role: 'group', 'aria-label': 'Kinds of settings' }, NAMES.map(([id, name]) =>
        h('button', { key: id, type: 'button', 'aria-pressed': !searching && id === at.tab, onclick: () => openTab(id) }, name)))),
      searching ? found() : tab(),
      state.setup && h('div.go', { key: 'go' }, main('Carry on', () => go('ready')), h('span.note', null, 'Next: review runtimes and finish setup. Native preparation starts when you press Play.')),
    ]
  },
}
