// The pieces every screen is made of.
import { h, type Child, type VNode } from './ui'

const PATHS: Record<string, string> = {
  next: 'M6 3l5 5-5 5',
  back: 'M10 2.5L4.500 8l5.500 5.500',
  minimise: 'M3 8h10',
  maximise: 'M3.500 3.500h9v9h-9z',
  close: 'M3.500 3.500l9 9M12.500 3.500l-9 9',
  search: 'M11 11l3.500 3.500M12 7a5 5 0 1 1-10 0 5 5 0 0 1 10 0z',
  tick: 'M3 8.500l3.500 3.500L13 4.500',
  add: 'M8 3v10M3 8h10',
  settings: 'M2 4.500h6.500M12 4.500h2M2 11.500h2M7.500 11.500H14M12 4.500a1.750 1.750 0 1 1-3.500 0 1.750 1.750 0 0 1 3.500 0zM7.500 11.500a1.750 1.750 0 1 1-3.500 0 1.750 1.750 0 0 1 3.500 0z',
  parts: 'M8 2l6 3-6 3-6-3zM2 8l6 3 6-3M2 11l6 3 6-3',
  drives: 'M2.300 12.500a6.500 6.500 0 1 1 11.400 0M8 9.500l3-3.500',
  saves: 'M3 2.500h7.500l2.500 2.500v8.500H3zM5.500 2.500v3.500h4v-3.500M5.500 13.500v-4h5v4',
  mods: 'M8 5v6M5 8h6M2.500 2.500h11v11h-11z',
  help: 'M6 6.200a2 2 0 1 1 2.800 1.900c-.5.300-.8.600-.8 1.200M8 11.500v.1M14.500 8a6.500 6.500 0 1 1-13 0 6.500 6.500 0 0 1 13 0z',
  updates: 'M8 2.500v7.500M4.500 6.800L8 10.300l3.500-3.500M3 13.500h10',
  undo: 'M3 6h6.500a3.500 3.500 0 0 1 0 7H6M3 6l3-3M3 6l3 3',
}

export function icon(name: string, size = 16): VNode {
  return h('svg', { width: size, height: size, viewBox: '0 0 16 16', fill: 'none', stroke: 'currentColor', 'stroke-width': 1.6,
    'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true' }, h('path', { d: PATHS[name] }))
}

type Press = (event: MouseEvent) => unknown

function press(kind: string, label: Child, onclick: Press, more: Record<string, unknown> = {}): VNode {
  return h(`button.${kind}`, { type: 'button', onclick, ...more }, label)
}

/** The one thing to press. */
export const main = (label: Child, onclick: Press, more?: Record<string, unknown>) => press('main', label, onclick, more)
export const line = (label: Child, onclick: Press, more?: Record<string, unknown>) => press('line', label, onclick, more)
export const small = (label: Child, onclick: Press, more?: Record<string, unknown>) => press('small', label, onclick, more)
export const link = (label: Child, onclick: Press, more?: Record<string, unknown>) => press('link', label, onclick, more)

/** Takes the focus when the screen comes up. */
export function title(text: Child, kind = ''): VNode {
  return h('h1', { tabindex: -1, class: kind, key: 'title' }, text)
}

export const lead = (...text: Child[]) => h('p.lead', null, ...text)
export const note = (...text: Child[]) => h('p.note', null, ...text)
export const buttons = (...kids: Child[]) => h('div.buttons', null, ...kids)

export interface Option {
  value: string
  label: string
  disabled?: boolean
}

export function pills(label: string, value: string, options: Option[], pick: (value: string) => unknown, disabled = false): VNode {
  return h('div.pills', { role: 'group', 'aria-label': label }, options.map(o =>
    h('button', {
      key: o.value, type: 'button', 'aria-pressed': o.value === value, disabled: disabled || !!o.disabled,
      onclick: () => { if (o.value !== value) pick(o.value) },
    }, o.label)))
}

export function choose(label: string, value: string, options: Option[], pick: (value: string) => unknown, disabled = false): VNode {
  return h('span.choose', null, h('select', {
    'aria-label': label, value, disabled, onchange: (e: Event) => pick((e.target as HTMLSelectElement).value),
  }, options.map(o => h('option', { key: o.value, value: o.value, disabled: !!o.disabled }, o.label))))
}

export function toggle(label: string, on: boolean, flip: (on: boolean) => unknown, disabled = false): VNode {
  return h('button.toggle', { type: 'button', role: 'switch', 'aria-checked': on, 'aria-label': label, disabled, onclick: () => flip(!on) },
    h('span', { 'aria-hidden': 'true' }))
}

export function bar(share: number | null, label: string): VNode {
  return h('div.bar', {
    role: 'progressbar', 'aria-label': label, 'aria-valuemin': 0, 'aria-valuemax': 100,
    'aria-valuenow': share === null ? null : Math.round(share * 100), class: share === null ? 'unsure' : '',
  }, h('span', { style: `width:${Math.min(100, Math.max(0, (share ?? 0.3) * 100)).toFixed(1)}%` }))
}

/** Something that needs a word: `bad` in coral, the rest quiet. */
export function word(text: Child, acts: Child = null, bad = false): VNode {
  return h('div.word', { class: bad ? 'bad' : '', role: bad ? 'alert' : null }, h('p', null, text), acts)
}

/** A line of a list: what it is, more about it, and what can be done. */
export function row(name: Child, about: Child, side: Child, key?: string): VNode {
  return h('li.row', { key }, h('div', null, h('strong', null, name), about ? h('p', null, about) : null), h('div.side', null, side))
}
