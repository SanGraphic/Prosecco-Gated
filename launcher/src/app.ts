// The window: the glass and the name on the left, one screen on the right.
import { getCurrentWindow } from '@tauri-apps/api/window'
import { back, before, draw, go, hush, onDraw, state, trouble, written, type Place } from './core'
import { ABOVE, bowl, fromTop, Glass, PLATE } from './glass'
import { busy, run } from './run'
import type { Fill, Screen } from './screen'
import { h, mount, type Child } from './ui'
import { icon, line, link, main } from './view'
import { gb } from './words'
import { api } from './api'
import { keysWritten } from './settings/keys'
import { credits } from './screens/credits'
import { drives } from './screens/drives'
import { find, fit, ready } from './screens/first'
import { game } from './screens/game'
import { health, help } from './screens/help'
import { logs } from './screens/logs'
import { parts } from './screens/parts'
import { essentials } from './screens/menu'
import { home } from './screens/home'
import { mods } from './screens/mods'
import { saves } from './screens/saves'
import { sets } from './screens/sets'
import { searchSettings, settings } from './screens/settings'
import { updates } from './screens/updates'

const screens: Record<Place, Screen> = {
  home, find, fit, ready, settings, game, sets, drives, benchmark: home, saves, mods, help, health, parts, logs, updates, credits,
}

const NAMES: Partial<Record<Place, string>> = {
  home: 'home', settings: 'settings', help: 'help', updates: 'updates', drives: 'drives', benchmark: 'the benchmark', mods: 'mods', sets: 'your sets', game: 'folders', find: 'finding your game', fit: 'graphics', saves: 'saves', parts: 'runtimes', logs: 'the log', ready: 'preparing', health: 'the checks',
}

const STEPS: [Place, string][] = [['find', 'Your game'], ['fit', 'Graphics'], ['ready', 'Finish']]

/** What the settings ask of the card. */
function asked(): Fill {
  const { full } = state
  if (!full || full.vramGb <= 0 || full.verdict === 'unknown') return { level: 0.5 }
  return { level: Math.min(1, full.needsGb / full.vramGb), safe: full.lineGb / full.vramGb, line: `${gb(full.lineGb)} GB` }
}

// ---- the frame

function head(): Child {
  const from = before()
  const at = state.setup ? STEPS.findIndex(([place]) => place === (state.place === 'settings' ? 'fit' : state.place)) : -1
  if (at >= 0) {
    // The steps that were taken lead back. The way on is on the page itself.
    return h('ol.steps', { 'aria-label': 'Setup steps' }, STEPS.map(([place, name], i) =>
      h('li', { key: place, 'aria-current': i === at ? 'step' : null }, i < at && !busy() ? h('button', { type: 'button', onclick: () => go(place) }, `${i + 1}. ${name}`) : `${i + 1}. ${name}`)))
  }
  if (state.place !== 'home' && from) return h('button.back', { type: 'button', onclick: back }, icon('back'), `Back to ${NAMES[from] ?? 'where you were'}`)
  const version = 'V7'
  if (state.update?.updateAvailable) return h('span.version', null, version + '. ', link(`${state.update.latestVersion} is ready`, () => go('updates')))
  return h('span.version', null, state.update ? `${version}, up to date` : version)
}

function frame(): Child {
  const window = getCurrentWindow()
  return h('header', { 'data-tauri-drag-region': true },
    essentials() ?? head(),
    h('div.window', null,
      h('button', { type: 'button', 'aria-label': 'Minimise', onclick: () => window.minimize() }, icon('minimise')),
      h('button', { type: 'button', 'aria-label': 'Maximise', onclick: () => window.toggleMaximize() }, icon('maximise')),
      h('button', { type: 'button', 'aria-label': 'Close', onclick: () => window.close() }, icon('close'))))
}

function notice(): Child {
  const { notice } = state
  if (!notice) return null
  return h('div.notice', { key: 'notice', class: notice.bad ? 'bad' : '', role: notice.bad ? 'alert' : 'status' },
    h('p', null, notice.text),
    notice.act && link(notice.act[0], () => { const act = notice.act![1]; hush(); act() }),
    h('button.shut', { type: 'button', 'aria-label': 'Close this message', onclick: () => hush() }, icon('close', 14)))
}

let came: Element | null = null

function question(): Child {
  const { question } = state
  if (!question) return null
  const answer = (yes?: boolean) => {
    question.answer(yes)
    if (came instanceof HTMLElement && came.isConnected) came.focus({ preventScroll: true })
  }
  return h('dialog', {
    key: `ask ${question.title}`, 'aria-labelledby': 'ask', 'aria-describedby': 'ask-more',
    oncancel: (e: Event) => { e.preventDefault(); answer() },
    // Enter held down on the button that asked must not answer as well.
    onkeydown: (e: KeyboardEvent) => { if (e.repeat && (e.key === 'Enter' || e.key === ' ')) e.preventDefault() },
    ref: (el: HTMLDialogElement) => queueMicrotask(() => { came = document.activeElement; if (el.isConnected) el.showModal() }),
  },
  h('h2', { id: 'ask' }, question.title), h('p', { id: 'ask-more' }, question.text), question.more,
  h('div.buttons', null, line(question.no, () => answer(false), { autofocus: true }), main(question.yes, () => answer(true))))
}

// ---- the glass beside it

let glass: Glass
let paint: { pane: (next: Child[]) => void; main: (next: Child[]) => void }
let pane: HTMLElement
let shown: Place | undefined

/** Where the words beside the safe line go. */
function mark(fill: Fill): Child {
  if (fill.safe === undefined) return null
  const tall = pane.clientHeight - PLATE
  const left = pane.clientWidth / 2 + (bowl(fill.safe) * 1.018 * 1.16279 * tall) / 2 + 8
  return h('div.mark', { style: `top:${(ABOVE + fromTop(fill.safe) * tall).toFixed(1)}px;left:${left.toFixed(1)}px` },
    h('span', { 'aria-hidden': 'true' }), h('p', null, 'Safe up to', h('br'), fill.line))
}

function render(): void {
  if (!state.boot) return
  if (shown !== state.place) {
    shown = state.place
    screens[shown].enter?.()
  }
  const screen = screens[state.place]
  const fill = screen.fill?.() ?? asked()
  if (glass.level !== fill.level || glass.safe !== (fill.safe ?? glass.safe) || glass.plain !== (fill.safe === undefined)) {
    glass.level = fill.level
    glass.plain = fill.safe === undefined
    if (fill.safe !== undefined) glass.safe = fill.safe
    glass.changed()
  }
  glass.rest(run.stage === 'playing')
  paint.pane([mark(fill), h('div.plate', null, h('strong', null, 'Prosecco'), h('p', null, screen.plate?.() ?? 'V7'))])
  paint.main([
    frame(),
    h('div.scroll', { key: 'scroll' }, h('div.screen', { key: state.place, class: `${state.place}${screen.middle ? ' middle' : ''}` }, h('div', null, screen.draw()))),
    notice(), question(),
  ])
}

export function build(): void {
  const root = document.getElementById('app')!
  pane = document.createElement('aside')
  const right = document.createElement('main')
  root.append(pane, right)
  paint = { pane: mount(pane), main: mount(right) }
  const { body } = document
  glass = new Glass(document.getElementById('glass') as HTMLCanvasElement, pane, () => body.classList.remove('opening'))
  new ResizeObserver(() => {
    document.documentElement.style.setProperty('--pane', `${pane.clientWidth}px`)
    glass.changed()
    draw()
  }).observe(pane)
  onDraw(render)
  const skip = () => glass.skip()
  addEventListener('pointerdown', skip, { once: true })
  addEventListener('keydown', skip, { once: true })
  addEventListener('keydown', e => {
    if (e.defaultPrevented || state.question) return
    if (e.key === 'Escape') {
      if (state.notice) hush()
      else back()
    } else if ((e.ctrlKey || e.metaKey) && !e.altKey && (e.key === 'k' || e.key === 'f') && !state.setup) {
      e.preventDefault()
      searchSettings()
    }
  })
}

/** The name first, which then pours into the glass. */
export function startGlass(): void {
  glass.start()
}

let closing = false

export async function onClose(event: { preventDefault(): void }): Promise<void> {
  event.preventDefault()
  if (closing) return
  closing = true
  try {
    // A write that hangs must not keep the window open for good.
    await Promise.race([Promise.all([keysWritten(), written()]), new Promise(done => setTimeout(done, 5000))])
    if (!await api.finishClose()) trouble(run.stage === 'idle' ? 'Prosecco is still busy with an update. It can be closed after that.'
      : run.stage === 'preparing' ? 'Prosecco is still preparing the game. Pause that first, then close.'
        : 'The game is still running. Close the game first.')
  } catch (error) {
    trouble(error)
  } finally {
    closing = false
  }
}
