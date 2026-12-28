// The keyboard and mouse file: read, changed one key at a time, written in order.
import { api } from '../api'
import { draw, keepConfig, say, state, trouble } from '../core'
import type { Bindings, BindingsFile } from '../types'
import { why } from '../words'
import { bindingChanged, defaultKeys, resetBinding } from './bindings'

export type BindingImportPreview = {
  source: BindingsFile['source']
  recognized: string[]
  unrecognized: string[]
  defaulted: string[]
  unbound: string[]
  bindings: Bindings
}

export const keys = {
  now: undefined as Bindings | undefined,
  source: undefined as BindingsFile['source'] | undefined,
  problem: undefined as string | undefined,
  reading: false,
  /** Waiting for a press: for which action, and which of its keys. Null adds one. */
  wait: undefined as { action: string; index: number | null } | undefined,
}

let turn = 0
let writes: Promise<unknown> = Promise.resolve()

export function keysWritten(): Promise<unknown> {
  return writes
}

export async function importKeys(preview: BindingImportPreview, expected: BindingsFile['source']): Promise<void> {
  const mine = ++turn
  const config = structuredClone(state.config)
  const pending = writes.then(async () => {
    const imported = await api.importBindings(config, expected, preview.source)
    if (mine === turn) {
      take(imported)
      say('Key bindings imported.')
    }
  })
  writes = pending.catch(() => {})
  await pending
}

function take(file: BindingsFile): void {
  keys.now = file.bindings ?? undefined
  keys.source = file.source
  keys.problem = file.error ?? undefined
}

export async function readKeys(): Promise<void> {
  await writes
  const mine = ++turn
  keys.reading = true
  try {
    const file = await api.loadBindings(state.config)
    if (mine === turn) take(file)
  } catch (error) {
    if (mine !== turn) return
    keys.now = undefined
    keys.problem = why(error)
  } finally {
    if (mine === turn) keys.reading = false
    draw()
  }
}

/** Every save replaces the whole file, so they go one after another and only the last one shows. */
function save(done: string, reset = false): Promise<unknown> {
  const { source } = keys
  if (!source || (!keys.now && !reset)) return writes
  const mine = ++turn
  const copy = structuredClone(keys.now)
  draw()
  writes = writes.then(async () => {
    try {
      const file = await (reset ? api.resetBindings(state.config, source) : api.saveBindings(state.config, source, copy!))
      // The saves that wait go by the file as this one left it.
      Object.assign(source, file.source)
      if (mine !== turn) return
      take(file)
      keys.source = source
      // Next to the game nothing may be written on some PCs. Then it is kept with the saves.
      if (state.config.paths.bindings !== file.source.path) {
        state.config.paths.bindings = file.source.path
        await keepConfig()
      }
      say(done)
    } catch (error) {
      if (mine !== turn) return
      if (error === 'bindings-changed') {
        keys.now = keys.source = undefined
        keys.problem = 'Something else changed the key file, so your last change was not saved. Read it again and repeat it.'
      } else trouble(error)
    }
    draw()
  })
  return writes
}

const COUNTS = 'Saved. It counts from the next start.'

export function setKeys(change: Partial<Bindings>, keep = true): void {
  if (!keys.now) return
  Object.assign(keys.now, change)
  if (keep) void save(COUNTS)
  else draw()
}

export function putKeyBack(key: string): void {
  if (!keys.now) return
  resetBinding(keys.now, key)
  void save('Back to how it came.')
}

export function resetKeys(): void {
  keys.wait = undefined
  if (keys.now) {
    for (const key of Object.keys(defaultKeys)) resetBinding(keys.now, key)
    void save('All keys are back to how they came.')
  } else void save('All keys are back to how they came.', true)
}

export function anyKeyChanged(): boolean {
  return !!keys.now && Object.keys(defaultKeys).some(key => bindingChanged(keys.now!, key))
}

export function dropKey(action: string, index: number): void {
  if (!keys.now) return
  keys.now.keys[action] = (keys.now.keys[action] ?? []).filter((_, i) => i !== index)
  void save('Key removed. It counts from the next start.')
}

/** Puts `token` where the press was asked for. */
export function placed(list: string[], index: number | null, token: string, single: boolean): string[] {
  const at = list.findIndex(key => key.toLowerCase() === token.toLowerCase())
  const next = [...list]
  if (index === null) {
    if (at < 0 && !(single && list.length)) next.push(token)
  } else if (at >= 0 && at !== index) next.splice(index, 1) // It has that key already.
  else next[index] = token
  return next
}

export function press(token: string): void {
  if (!keys.wait || !keys.now) return
  const { action, index } = keys.wait
  keys.wait = undefined
  keys.now.keys[action] = placed(keys.now.keys[action] ?? [], index, token, !!state.boot?.singleKeyActions.includes(action))
  void save(COUNTS)
}

export function waitFor(action: string, index: number | null): void {
  keys.wait = { action, index }
  draw()
}

export function stopWaiting(): void {
  if (!keys.wait) return
  keys.wait = undefined
  draw()
}

// ---- what was pressed, in the words of the file

const NAMED: Record<string, string> = {
  Backspace: 'Backspace', Tab: 'Tab', Enter: 'Enter', NumpadEnter: 'Enter', ShiftLeft: 'Shift', ShiftRight: 'Shift',
  ControlLeft: 'Ctrl', ControlRight: 'Ctrl', AltLeft: 'Alt', AltRight: 'Alt', CapsLock: 'CapsLock', Space: 'Space',
  ArrowLeft: 'Left', ArrowUp: 'Up', ArrowRight: 'Right', ArrowDown: 'Down',
}
const CODES: Record<string, number> = {
  PageUp: 0x21, PageDown: 0x22, End: 0x23, Home: 0x24, Insert: 0x2d, Delete: 0x2e, Semicolon: 0xba, Equal: 0xbb, Comma: 0xbc,
  Minus: 0xbd, Period: 0xbe, Slash: 0xbf, Backquote: 0xc0, BracketLeft: 0xdb, Backslash: 0xdc, BracketRight: 0xdd, Quote: 0xde,
}

/** Letters go by the layout of the keyboard, everything else by where the key is. */
export function tokenOf({ code, key }: { code: string; key: string }): string | null {
  if (/^Numpad\d$/.test(code)) return 'Num' + code.slice(6)
  if (/^Digit\d$/.test(code)) return code.slice(5)
  if (/^[a-z0-9]$/i.test(key)) return key.toUpperCase()
  if (/^Key[A-Z]$/.test(code)) return code.slice(3)
  if (NAMED[code]) return NAMED[code]
  if (/^F([1-9]|1[0-2])$/.test(code)) return code
  return code in CODES ? '0x' + CODES[code].toString(16).toUpperCase().padStart(2, '0') : null
}

export function mouseToken(button: number): string | null {
  return ['Mouse1', 'Mouse3', 'Mouse2', 'Mouse4', 'Mouse5'][button] ?? null
}

const SAID: Record<string, string> = {
  Mouse1: 'Left click', Mouse2: 'Right click', Mouse3: 'Middle click', Mouse4: 'Mouse 4', Mouse5: 'Mouse 5',
  WheelUp: 'Wheel up', WheelDown: 'Wheel down', CapsLock: 'Caps Lock', Left: 'Left arrow', Up: 'Up arrow', Right: 'Right arrow', Down: 'Down arrow',
}
const SAID_CODES: Record<number, string> = {
  0x14: 'Caps Lock', 0x21: 'Page Up', 0x22: 'Page Down', 0x23: 'End', 0x24: 'Home', 0x2d: 'Insert', 0x2e: 'Delete',
  0xa0: 'Left Shift', 0xa1: 'Right Shift', 0xa2: 'Left Ctrl', 0xa3: 'Right Ctrl', 0xa4: 'Left Alt', 0xa5: 'Right Alt',
  0xba: ';', 0xbb: '=', 0xbc: ',', 0xbd: '-', 0xbe: '.', 0xbf: '/', 0xc0: '`', 0xdb: '[', 0xdc: '\\', 0xdd: ']', 0xde: "'",
}

export function keyName(token: string): string {
  if (SAID[token]) return SAID[token]
  if (/^Num\d$/.test(token)) return `Num ${token.slice(3)}`
  if (!/^0x[0-9a-f]{2}$/i.test(token)) return token
  const code = parseInt(token, 16)
  if (code >= 0x70 && code <= 0x7b) return `F${code - 0x6f}`
  if (code >= 0x60 && code <= 0x69) return `Num ${code - 0x60}`
  return SAID_CODES[code] ?? token
}

/** While a press is awaited, the next one is for the file and nothing else. */
export function listenForKeys(): () => void {
  const ours = (e: Event) => (e.target as Element | null)?.closest?.('.waiting')
  const swallow = (e: Event) => { e.preventDefault(); e.stopPropagation() }
  const off = new AbortController()
  const on = { capture: true, signal: off.signal, passive: false }
  addEventListener('keydown', e => {
    if (!keys.wait) return
    // The buttons beside it still work from the keyboard.
    if (ours(e) && ['Tab', 'Enter', ' '].includes(e.key) && document.activeElement?.matches('.waiting .link')) return
    swallow(e)
    if (e.key === 'Escape') stopWaiting()
    else if (!e.repeat) {
      const token = tokenOf(e)
      if (token) press(token)
    }
  }, on)
  addEventListener('mousedown', e => {
    if (!keys.wait || ours(e)) return
    swallow(e)
    const token = mouseToken(e.button)
    // What the same press would do on the page is not wanted.
    for (const kind of ['mouseup', 'click', 'auxclick', 'contextmenu'] as const) addEventListener(kind, swallow, { capture: true, once: true, signal: off.signal })
    setTimeout(() => { for (const kind of ['mouseup', 'click', 'auxclick', 'contextmenu'] as const) removeEventListener(kind, swallow, true) }, 600)
    if (token) press(token)
  }, on)
  addEventListener('wheel', e => {
    if (!keys.wait || !e.deltaY) return
    swallow(e)
    press(e.deltaY < 0 ? 'WheelUp' : 'WheelDown')
  }, on)
  return () => { off.abort(); stopWaiting() }
}

// ---- what can be done with them

export interface Action {
  key: string
  name: string
  about?: string
}

export const ACTIONS: [title: string, about: string, actions: Action[]][] = [
  ['On foot', '', [
    { key: 'MoveUp', name: 'Forward', about: 'Also the accelerator when you drive.' },
    { key: 'MoveDown', name: 'Back', about: 'Also the brake.' },
    { key: 'MoveLeft', name: 'Left' },
    { key: 'MoveRight', name: 'Right' },
    { key: 'A', name: 'Run and confirm', about: 'Shift runs. Enter says yes in menus.' },
    { key: 'Sprint', name: 'Sprint by itself', about: 'One key that keeps you sprinting. Empty unless you want it.' },
    { key: 'X', name: 'Jump and climb' },
    { key: 'LS', name: 'Crouch' },
    { key: 'RB', name: 'Take cover', about: 'Fires from a car.' },
    { key: 'Y', name: 'Get in or out' },
    { key: 'Dive', name: 'Dive', about: 'While swimming.' },
  ]],
  ['Fighting', '', [
    { key: 'RT', name: 'Fire', about: 'Hold O with it for a gentle squeeze.' },
    { key: 'LT', name: 'Aim', about: 'Hold U with it for a gentle squeeze.' },
    { key: 'B', name: 'Reload, hit, go back' },
    { key: 'LB', name: 'Weapon wheel', about: 'Hold it, pick with the mouse, scroll through what is there.' },
    { key: 'SwitchShoulder', name: 'Other shoulder', about: 'While aiming.' },
    { key: 'QuickThrow', name: 'Quick throw', about: 'Throws while you aim, and sets off what you planted.' },
    { key: 'Focus', name: 'Special ability', about: 'One key for both sticks at once.' },
    { key: 'RS', name: 'Look behind' },
  ]],
  ['Driving and flying', '', [
    { key: 'Handbrake', name: 'Handbrake' },
    { key: 'Horn', name: 'Horn' },
    { key: 'Headlights', name: 'Headlights' },
    { key: 'VehicleAim', name: 'Aim from a car', about: 'Without braking.' },
    { key: 'AircraftYawLeft', name: 'Turn the nose left' },
    { key: 'AircraftYawRight', name: 'Turn the nose right' },
    { key: 'AircraftPitchForward', name: 'Nose down', about: 'With both of these set, forward and back become the throttle.' },
    { key: 'AircraftPitchBack', name: 'Nose up' },
    { key: 'AircraftGear', name: 'Landing gear' },
  ]],
  ['Phone, map and menus', '', [
    { key: 'Menu', name: 'Pause' },
    { key: 'View', name: 'Map' },
    { key: 'DpadUp', name: 'Phone', about: 'Up in menus.' },
    { key: 'DpadDown', name: 'Quick navigation', about: 'Down in menus. Hold it and press Space for another camera.' },
    { key: 'DpadLeft', name: 'Radio', about: 'Left in menus.' },
    { key: 'DpadRight', name: 'Talk or use', about: 'Right in menus.' },
  ]],
  ['Small jobs', 'Hot-wiring, picking locks and fishing want the right stick. These stand in for it.', [
    { key: 'RightStickMouse', name: 'Mouse as right stick', about: 'While you hold it.' },
    { key: 'LookUp', name: 'Right stick up' },
    { key: 'LookDown', name: 'Right stick down' },
    { key: 'LookLeft', name: 'Right stick left' },
    { key: 'LookRight', name: 'Right stick right' },
  ]],
]

export const actionName = (key: string): string =>
  ACTIONS.flatMap(([, , list]) => list).find(action => action.key === key)?.name ?? key
