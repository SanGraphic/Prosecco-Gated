import { open } from '@tauri-apps/plugin-dialog'
import { api } from '../api'
import { ask, draw, say, state, trouble } from '../core'
import { busy } from '../run'
import type { Screen } from '../screen'
import type { Progress } from '../types'
import { h, type Child } from '../ui'
import { bar, buttons, lead, line, link, main, row, small, title, word } from '../view'
import { size, why } from '../words'

const page = {
  checking: false,
  /** While a new version comes in. */
  now: undefined as (Progress & { stage: string }) | undefined,
}

export async function seeUpdate(): Promise<void> {
  if (page.checking) return
  page.checking = true
  draw()
  try {
    state.update = await api.checkUpdate()
    state.updateProblem = undefined
  } catch (error) {
    state.update = undefined
    state.updateProblem = why(error)
  }
  state.kept = await api.keptVersion().catch(() => null)
  page.checking = false
  draw()
}

export function hearUpdate(progress: Progress & { stage: string }): void {
  if (!page.now) return
  page.now = progress
  draw()
}

/** The launcher closes and comes back by itself when these work. */
async function move(run: () => Promise<unknown>): Promise<void> {
  if (page.now || busy()) return
  page.now = { stage: 'downloading', message: '', bytes: 0, total: null }
  draw()
  try {
    await run()
    page.now = { stage: 'installing', message: '', bytes: 0, total: null }
  } catch (error) {
    page.now = undefined
    trouble(error)
  }
  draw()
}

const install = (version: string) => move(() => api.installUpdate(state.config.paths.larpExe, version))

export async function goBack(): Promise<void> {
  if (!state.kept) return
  if (busy()) { say('Close the game first.'); return }
  if (await ask(`Go back to ${state.kept}?`, 'It is still on this PC, so nothing is downloaded. Your saves and settings stay.', 'Go back', 'Stay here')) await move(() => api.goBack(state.config.paths.larpExe))
}

async function fromFolder(): Promise<void> {
  const folder = await open({ title: 'A folder with an unpacked Prosecco', directory: true })
  if (typeof folder !== 'string') return
  try {
    const version = await api.updateInFolder(folder)
    if (await ask(`Install ${version}?`, 'From that folder. Prosecco closes and opens again. Your saves and settings stay.', 'Install it')) await move(() => api.installFromFolder(state.config.paths.larpExe, folder))
  } catch (error) {
    trouble(error)
  }
}

/** The headings, lines and lists of a release's notes. Everything else is plain text. */
export function notes(text: string): Child {
  const out: Child[] = []
  let items: Child[] = []
  let words: string[] = []
  const plain = (line: string) => line.replace(/!\[[^\]]*\]\([^)]*\)/g, '').replace(/\[([^\]]+)\]\([^)]*\)/g, '$1').replace(/[*_`]{1,3}([^*_`]+)[*_`]{1,3}/g, '$1').replace(/<[^>]+>/g, '').trim()
  const flush = () => {
    if (words.length) out.push(h('p', null, words.join(' ')))
    if (items.length) out.push(h('ul', null, items))
    words = []
    items = []
  }
  for (const raw of text.split(/\r?\n/)) {
    const heading = raw.match(/^#{1,6}\s+(.*)/)
    const item = raw.match(/^\s*(?:[-*+]|\d+\.)\s+(.*)/)
    if (heading) { flush(); out.push(h('h3', null, plain(heading[1]))) }
    else if (item) { if (words.length) flush(); items.push(h('li', null, plain(item[1]))) }
    else if (!raw.trim() || /^\s*([-*_]\s*){3,}$/.test(raw)) flush()
    else if (items.length) flush(), words.push(plain(raw))
    else words.push(plain(raw))
  }
  flush()
  return out
}

function others(): Child {
  const off = busy() || !!page.now
  return h('section.part', { key: 'others' }, h('h2', null, 'Other ways'), h('ul.rows', null,
    state.kept && row(state.kept, 'The one before this. Still on this PC.', small('Go back', goBack, { disabled: off }), 'kept'),
    row('From a folder', 'For a version you downloaded and unpacked yourself.', small('Pick the folder', fromFolder, { disabled: off }), 'folder'),
    row('Every version', 'On GTAHub, with its notes.', small('Open the page', () => api.openLink('releases').catch(trouble)), 'releases')))
}

function moving({ stage, bytes, total }: Progress & { stage: string }): Child {
  const loading = stage === 'downloading'
  return [
    title(loading ? 'Pouring.' : 'Nearly there.'),
    lead(loading ? 'The new version comes in and gets checked before anything is replaced.' : 'Prosecco closes and opens again by itself. Give it a moment.'),
    h('div.progress', null, bar(loading && total ? bytes / total : null, 'The new version'), loading && total ? h('p.note', null, `${size(bytes)} of ${size(total)}`) : null),
  ]
}

export const updates: Screen = {
  plate: () => 'V7',
  enter: () => { void api.keptVersion().then(v => { state.kept = v; draw() }).catch(() => undefined) },
  draw() {
    const { update, updateProblem } = state
    const own = state.boot?.appVersion ?? ''
    if (page.now) return moving(page.now)
    if (!update && !page.checking && !updateProblem) return [
      title('Prosecco updates'),
      lead(own + ' · Check GTAHub when you want to update the launcher and engine together.'),
      buttons(line('Check GTAHub', seeUpdate)),
      others(),
    ]
    if (update?.updateAvailable) {
      return [
        title(`${update.latestVersion} is ready.`),
        lead(`You have ${own}. The one you have stays on this PC, so you can always go back.`),
        busy() && word('The game is running. Close it first.'),
        buttons(main('Install it', () => install(update.latestVersion), { disabled: busy() }), h('span.note', null, update.assetSize ? `${size(update.assetSize)}. ` : '', 'Your saves and settings stay.')),
        update.notes.trim() && h('section.card.notes.copyable', { style: 'margin-top:26px' }, h('h2', null, 'What changed'), notes(update.notes)),
        others(),
      ]
    }
    const none = updateProblem ? /404|not found/i.test(updateProblem) : false
    return [
      title(page.checking && !update ? 'Having a look.' : updateProblem ? 'Could not look.' : 'Nothing newer.'),
      lead(page.checking && !update ? 'Asking GTAHub if there is a newer one.' : updateProblem ? (none ? 'There is nothing to be found where the updates are kept. Try again another day.' : updateProblem) : `${own} is the newest there is. Go and drive.`),
      buttons(line(page.checking ? 'Looking' : 'Look again', seeUpdate, { disabled: page.checking })),
      h('p.note', { style: 'margin-top:18px' }, 'Prosecco checks GTAHub only when you ask. The request includes the launcher version. No saves or settings are sent. ', link('Report a problem', () => api.openLink('report-issue').catch(trouble)), '.'),
      others(),
    ]
  },
}
