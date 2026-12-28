import { open } from '@tauri-apps/plugin-dialog'
import { api } from '../api'
// Keys, mouse and controller.
import { ask, draw, state } from '../core'
import { bindingChanged, bindingConflicts, bindingDefaults } from '../settings/bindings'
import {
  importKeys, type BindingImportPreview, ACTIONS, actionName, anyKeyChanged, dropKey, keyName, keys, putKeyBack, readKeys, resetKeys, setKeys, stopWaiting, waitFor, press, type Action,
} from '../settings/keys'
import { CONTROLLER } from '../settings/list'
import { lit, setting } from '../settings/rows'
import type { Bindings, BindingsFile } from '../types'
import { h, type Child, type VNode } from '../ui'
import { choose, icon, link, note, pills, toggle, word } from '../view'
import { list, why } from '../words'

const at = { tab: 'keys' }

function waiting(): VNode {
  return h('span.buttons.waiting', { key: 'waiting' },
    h('span.cap.wait', { role: 'status' }, 'Press a key or a mouse button'),
    link('Use Esc', () => press('Esc')), link('Never mind', stopWaiting))
}

export function keyRow({ key, name, about }: Action, wanted: string[] = []): VNode {
  const now = keys.now!
  const single = !!state.boot?.singleKeyActions.includes(key)
  const mine = now.keys[key] ?? []
  const clashes = bindingConflicts(now.keys, state.boot?.singleKeyActions ?? []).get(key) ?? []
  const wait = keys.wait?.action === key ? keys.wait : undefined
  return h('li.row.set', { key },
    h('div', null, h('strong', null, lit(name, wanted), bindingChanged(now, key) && h('i', null, 'changed')),
      about && h('p', null, lit(about, wanted)),
      clashes.map(({ index, others }) => h('p.over', null, `${keyName(mine[index])} also does: ${list(others.map(actionName)).toLowerCase()}.`)),
      single && mine.length > 1 && h('p.over', null, 'Only the first of these works. Remove the others.')),
    h('div.side', null,
      bindingChanged(now, key) && h('button.reset', { type: 'button', 'aria-label': `Put back: ${name}`, title: 'Back to how it came', onclick: () => putKeyBack(key) }, icon('undo')),
      mine.map((token, i) => wait?.index === i ? waiting() : h('span.caps', { key: `${token} ${i}` },
        h('button.cap', { type: 'button', 'aria-label': `${name}: ${keyName(token)}. Press to change it.`, onclick: () => waitFor(key, i) }, keyName(token)),
        h('button.drop', { type: 'button', 'aria-label': `Take ${keyName(token)} off ${name}`, onclick: () => dropKey(key, i) }, icon('close', 12)))),
      wait?.index === null ? waiting()
        : !(single && mine.length) && h('button.cap', { type: 'button', 'aria-label': `Add a key for ${name}`, onclick: () => waitFor(key, null) }, icon('add'))))
}

type Flag = { [K in keyof Bindings]: Bindings[K] extends boolean ? K : never }[keyof Bindings]
type Word = 'prompts' | 'vehicleAutoCenter' | 'sprintMode'

function own(key: keyof typeof bindingDefaults, name: string, about: string, control: Child): VNode {
  const changed = bindingChanged(keys.now!, key)
  return h('li.row.set', { key }, h('div', null, h('strong', null, name, changed && h('i', null, 'changed')), about && h('p', null, about)),
    h('div.side', null, changed && h('button.reset', { type: 'button', 'aria-label': `Put back: ${name}`, title: 'Back to how it came', onclick: () => putKeyBack(key) }, icon('undo')), control))
}

const flag = (key: Flag & keyof typeof bindingDefaults, name: string, about = '') =>
  own(key, name, about, toggle(name, keys.now![key], on => setKeys({ [key]: on })))

const pickOne = (key: Word, name: string, about: string, options: [string, string][]) =>
  own(key, name, about, (options.reduce((all, [, label]) => all + label.length, 0) > 25 ? choose : pills)(name, keys.now![key], options.map(([value, label]) => ({ value, label })), to => setKeys({ [key]: to })))

function speed(key: 'aimSensitivity' | 'sensitivity', name: string, about: string, [min, max, step]: [number, number, number], [least, most]: [number, number]): VNode {
  const now = keys.now![key]
  const share = Math.min(1, Math.max(0, (now - min) / (max - min)))
  // Whole numbers to look at. The file keeps the real ones.
  const shown = Math.round((now / bindingDefaults[key]) * 100)
  const off = key === 'aimSensitivity' && !keys.now!.nativeAim
  return own(key, name, off ? 'Turn on Raw mouse aim first.' : about, h('span.slide', null, h('input', {
    type: 'range', min, max, step, value: String(Math.min(max, Math.max(min, now))), disabled: off, 'aria-label': name, 'aria-valuetext': `${shown}%`, style: `--at:${share * 100}%`,
    oninput: (e: Event) => setKeys({ [key]: Number((e.target as HTMLInputElement).value) }, false),
    onchange: (e: Event) => setKeys({ [key]: Math.min(most, Math.max(least, Number((e.target as HTMLInputElement).value))) }),
  }), h('output', null, `${shown}%`)))
}

function mouse(): Child {
  return [
    h('section.part', { key: 'mouse' }, h('h2', null, 'Mouse'), h('ul.rows', null,
      flag('nativeAim', 'Raw mouse aim', 'Aims with direct mouse input, without controller-style acceleration.'),
      speed('aimSensitivity', 'Aim sensitivity', 'How fast the camera turns with raw mouse aim.', [0.0001, 0.01, 0.0001], [0.00005, 0.05]),
      speed('sensitivity', 'Weapon wheel sensitivity', 'Camera speed in menus and the weapon wheel, and when raw mouse aim is off.', [0.01, 0.5, 0.005], [0.005, 5]),
      flag('invertY', 'Invert Y axis', 'Moving the mouse up looks down.'),
      flag('menuMouse', 'Mouse cursor in menus', 'Click menus and drag the map with the mouse.'),
      flag('wheelWeaponSwitch', 'Scroll wheel switches weapons'))),
    h('section.part', { key: 'keyboard' }, h('h2', null, 'Keyboard'), h('ul.rows', null,
      pickOne('prompts', 'Button icons', 'Which button icons the game shows.', [['auto', 'Auto'], ['keys', 'Keyboard'], ['xbox', 'Xbox'], ['playstation', 'PlayStation']]),
      pickOne('sprintMode', 'Sprint input', 'How the Sprint key is sent to the game. Match your in-game controller layout.', [['tap', 'Tap A'], ['holda', 'Hold A'], ['click', 'Click LS'], ['hold', 'Hold LS']]),
      flag('nativeActions', 'Extra PC keys', 'Separate keys for what a controller puts on one button, such as headlights and diving.'),
      flag('autoPadLayout', 'Match controller layout', 'Keeps keyboard keys in step with the controller layout chosen in the game.'),
      flag('keyboardDriving', 'Keyboard vehicle controls', 'PC-style controls for driving and flying. F5 switches it in the game.'),
      pickOne('vehicleAutoCenter', 'Vehicle camera auto-centre', 'Recentres the vehicle camera after you stop moving the mouse. Console uses the original timing. F8 switches it in the game.', [['auto', '1.5 s'], ['on', 'Console'], ['off', 'Off']]))),
  ]
}

function unread(): Child {
  if (keys.reading || !keys.problem) return note('Reading your keys.')
  return word(keys.problem, h('span.buttons', null, link('Read it again', () => void readKeys()), keys.source && link('Start again with the usual keys', reset)), true)
}

async function reset(): Promise<void> {
  if (await ask('Put all keys back?', 'Every key goes back to how it came. Mouse and controller settings stay as they are.', 'Put them back')) resetKeys()
}

let preview: { file: BindingImportPreview; target: BindingsFile['source'] } | undefined
let importProblem: string | undefined
let importing = false

async function previewKeys(): Promise<void> {
  const source = keys.source
  if (!source || importing) return
  stopWaiting()
  importing = true
  preview = undefined
  importProblem = undefined
  draw()
  try {
    const path = await open({ title: 'Preview key bindings', filters: [{ name: 'INI file', extensions: ['ini'] }] })
    if (typeof path === 'string') preview = { file: await api.previewBindingsImport(path), target: source }
  } catch (error) {
    importProblem = why(error)
  } finally {
    importing = false
    draw()
  }
}

async function applyKeys(): Promise<void> {
  const ready = preview
  if (!ready || importing) return
  if (keys.source?.path !== ready.target.path || keys.source?.digest !== ready.target.digest) {
    importProblem = 'The destination changed. Preview the import again.'
    preview = undefined
    draw()
    return
  }
  if (!await ask('Import these key bindings?', 'Replace the supported controls in ' + ready.target.path + ' with this preview?', 'Import key bindings')) return
  if (ready !== preview || importing) return
  importing = true
  draw()
  try {
    await importKeys(ready.file, ready.target)
    preview = undefined
    importProblem = undefined
  } catch (error) {
    importProblem = why(error)
  } finally {
    importing = false
    draw()
  }
}

function importControls(): Child {
  const file = preview?.file
  const items = (title: string, names: string[]): Child =>
    h('p', null, title + ' - ' + (names.join(', ') || 'None'))
  return h('section.part', null,
    keys.source && note('Key bindings file - ' + keys.source.path),
    keys.source && !importing && link('Preview key bindings from an INI file', () => void previewKeys()),
    importing && note('Reading or importing key bindings.'),
    importProblem && word(importProblem, null, true),
    file && h('div', null,
      h('h2', null, 'Import preview'),
      note(file.source.path),
      items('Recognized', file.recognized.map(name => Object.hasOwn(file.bindings.keys, name)
        ? name + ' (' + (file.bindings.keys[name].join(' / ') || 'Unbound') + ')' : name)),
      items('Skipped', file.unrecognized),
      items('Defaulted actions', file.defaulted.map(name => name + ' (' + file.bindings.keys[name].join(' / ') + ')')),
      items('Actions left unbound', file.unbound),
      note('The current Enabled setting and unknown destination entries are preserved.'),
      !importing && h('span.buttons', null,
        link('Import key bindings', () => void applyKeys()),
        link('Cancel preview', () => { preview = undefined; importProblem = undefined; draw() }))))
}

/** Keys, mouse and controller, as a tab of the settings. */
export const controls = (): Child => [
  h('div.titles', { style: 'margin-top:10px' }, h('div.tabs', { role: 'group', 'aria-label': 'Kinds of controls' }, [['keys', 'Key bindings'], ['mouse', 'Mouse and keyboard'], ['pad', 'Controller']].map(([id, name]) =>
    h('button', { key: id, type: 'button', 'aria-pressed': id === at.tab, onclick: () => { stopWaiting(); at.tab = id; draw() } }, name))),
  at.tab === 'keys' && anyKeyChanged() && link('Put all keys back', reset)),
  at.tab === 'keys' && importControls(),
  at.tab === 'pad' ? CONTROLLER.map(g => h('section.part', { key: g.title }, h('h2', null, g.title), h('ul.rows', null, g.keys.map(key => setting(key)))))
    : !keys.now ? h('div.part', null, unread())
      : [keys.now.enabled === false && word('The keyboard and mouse are turned off in your key file (Enabled = 0). Nothing below works until that is changed.', null, true),
        at.tab === 'mouse' ? mouse() : [
          ACTIONS.map(([name, about, actions]) => h('section.part', { key: name }, h('h2', null, name), about && note(about), h('ul.rows', null, actions.map(a => keyRow(a))))),
        ]],
]
