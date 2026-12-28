// Their saves, and every other save on this PC.
import { open } from '@tauri-apps/plugin-dialog'
import { api } from '../api'
import { ask, draw, lookBack, say, state, trouble } from '../core'
import { busy } from '../run'
import type { Screen } from '../screen'
import type { Backup, FoundSaves, FoundSlot, Slot } from '../types'
import { h, type Child } from '../ui'
import { buttons, icon, lead, line, link, main, row, small, title, word } from '../view'
import { atDayAt, count, leaf, onDay, onDayAt } from '../words'
import { lookEverywhere, lookIn, lookNear, scan, stopLooking } from './scan'

const page = {
  /** The one that is open on the right. */
  chosen: '',
  /** Their saves beside the found ones, slot by slot. */
  comparing: undefined as FoundSaves | undefined,
  ticked: new Set<string>(),
  bringing: false,
  backups: [] as Backup[],
  working: false,
  result: '',
}

const idOf = ({ profile, name }: Slot) => `${profile}/${name}`
const sorted = (all: FoundSaves[]) => [...all].sort((a, b) => Number(a.copy) - Number(b.copy) || (b.newest ?? 0) - (a.newest ?? 0))
const foundSaves = () => sorted(scan.found?.saves ?? [])

async function seeBackups(): Promise<void> {
  page.backups = await api.backups(state.config.paths.dataDir).catch(() => [])
  draw()
}

/** Beside the saves in use now: the newest one decides. */
function age(at: number | null): string {
  const mine = state.saves?.newest
  if (!at || !mine) return ''
  return at > mine ? 'Newer than yours' : at < mine ? 'Older than yours' : 'The same as yours'
}

async function pickFolder(): Promise<void> {
  const folder = await open({ title: 'A folder with saves', directory: true })
  if (typeof folder !== 'string') return
  const found = await lookIn(folder)
  if (!found) return
  if (found.saves.length) page.chosen = found.saves[0].path
  say(found.saves.length ? `${count(found.saves.length, 'set of saves', 'sets of saves')} in there.` : 'No saves in that folder, or in the folders just inside it.')
}

// ---- one by one

function compare(saves: FoundSaves): void {
  page.comparing = saves
  // An empty slot can only win by it. Anything else is theirs to say.
  page.ticked = new Set(saves.slots.filter(s => s.beside === 'empty').map(s => idOf(s.slot)))
  draw()
  queueMicrotask(() => document.querySelector<HTMLElement>('h1')?.focus())
}

function tick(slot: FoundSlot): void {
  const id = idOf(slot.slot)
  if (!page.ticked.delete(id)) page.ticked.add(id)
  draw()
}

function happens(slot: FoundSlot, on: boolean): Child {
  const newer = slot.beside === 'yoursNewer'
  if (slot.beside === 'same') return h('em', null, 'The same save')
  if (on) return slot.beside === 'empty' ? h('em', null, 'Fills an empty slot') : h('em', { class: newer ? 'over' : '' }, newer ? 'Replaces a newer one' : 'Replaces yours')
  return h('em', null, slot.beside === 'empty' ? 'Left out' : newer ? 'Kept. Yours is newer' : 'Kept. Theirs is newer')
}

async function undo(backupId: string): Promise<void> {
  try {
    const kept = await api.restore(state.config.paths.dataDir, backupId)
    page.result = ''
    say(kept ? 'Put back. What was there a moment ago is kept too.' : 'Put back.')
  } catch (error) {
    trouble(error)
  }
  await Promise.all([lookBack(), seeBackups()])
}

async function bring(saves: FoundSaves): Promise<void> {
  if (page.bringing) return
  const slots = saves.slots.filter(s => page.ticked.has(idOf(s.slot))).map(s => s.slot)
  page.bringing = true
  draw()
  try {
    const preview = await api.previewSaves(saves.path, state.config.paths.dataDir)
    const replacing = saves.slots.filter(s => page.ticked.has(idOf(s.slot)) && s.beside !== 'empty').length
    const warning = replacing
      ? `${count(replacing, 'selected slot')} will replace an existing save. Prosecco first makes and checks a backup of your current saves.`
      : 'Only the selected empty slots will be filled. Existing saves stay in place.'
    if (!await ask('Import these saves?', `${warning} The source files are only read.`, 'Import saves', 'Go back')) return
    const done = await api.bringInSaves(preview, slots, saves.name)
    page.comparing = undefined
    await Promise.all([lookBack(), seeBackups(), lookNear()])
    const { backupId } = done
    page.result = `${count(done.slots, 'save')} imported from ${saves.name}. Find them in the game's load menu.`
    say(page.result, backupId ? ['Undo', () => void undo(backupId)] : undefined)
  } catch (error) {
    trouble(error)
  } finally {
    page.bringing = false
    draw()
  }
}

function comparing(saves: FoundSaves): Child {
  const cell = (label: string | null, at: number | null) => h('span', null, label ?? 'A save', at ? h('small', null, onDayAt(at)) : null)
  const n = page.ticked.size
  const have = (state.saves?.slots ?? 0) > 0
  return [
    title('Review saves to import'),
    lead(`Choose slots from ${saves.name}. Unselected slots stay as they are.`),
    h('div.theirs', { role: 'group', 'aria-label': 'Saves to bring in' },
      h('div', { 'aria-hidden': 'true' }, h('span'), h('span', null, 'Slot'), h('span', null, 'Current save'), h('span', null, `From ${saves.name}`), h('span', null, 'After import')),
      saves.slots.map(slot => {
        const id = idOf(slot.slot)
        const on = page.ticked.has(id)
        return h('button', { key: id, type: 'button', role: 'checkbox', 'aria-checked': on, disabled: slot.beside === 'same' || page.bringing, onclick: () => tick(slot) },
          h('span.box', { 'aria-hidden': 'true' }, icon('tick')), h('b', null, slot.slot.title),
          slot.yours ? cell(slot.yours.label, slot.yours.newest) : h('span', null, 'Empty'), cell(slot.label, slot.newest), happens(slot, on))
      })),
    h('div.buttons', { style: 'margin-top:22px' },
      main(page.bringing ? 'Importing…' : !n ? 'Select saves to continue' : `Review and import ${n}`, () => bring(saves), { disabled: !n || page.bringing || busy() }),
      line('Back to sources', () => { page.comparing = undefined; draw() }, { disabled: page.bringing })),
    h('p.note', { style: 'margin-top:18px' }, busy() ? 'This waits until the game is closed.'
      : `${have ? 'A copy of all your saves is made and checked first. If that copy fails, nothing comes in. ' : ''}The ones in ${saves.name} are only read.`),
  ]
}

// ---- the overview

function inside(saves: FoundSaves): Child {
  const newSlots = saves.slots.filter(s => s.beside !== 'same').length
  return h('section.card.inside', { key: 'inside' }, h('h2', null, '2. Preview saves'),
    h('ul.save-preview', null, saves.slots.map(s => h('li', { key: idOf(s.slot) }, h('div', null, h('strong', null, s.slot.title), h('p', null, s.label ?? 'A save')), s.newest ? h('time', null, onDayAt(s.newest)) : null))),
    newSlots ? main('Choose saves to import', () => compare(saves)) : h('p.note', { style: 'margin-top:14px' }, 'You already have all of these.'))
}

function yours(): Child {
  const { saves } = state
  return h('section.part', { key: 'yours' }, h('h2', null, 'Current saves'), h('ul.rows', null,
    row(saves?.slots ? count(saves.slots, 'save') : 'No saves yet',
      saves ? [saves.label && saves.newest ? `Last one: ${saves.label}, ${atDayAt(saves.newest)}.` : 'The first drive makes one.', h('br'), h('span.path', null, saves.dataDir)] : null,
      [small('Open the folder', () => api.openSaves(state.config.paths.dataDir).catch(trouble)), saves?.slots ? small('Back up saves', backUp, { disabled: page.working }) : null])))
}

async function backUp(): Promise<void> {
  page.working = true
  draw()
  try {
    await api.backUp(state.config.paths.dataDir)
    say('Copied, and checked.')
  } catch (error) {
    trouble(error)
  }
  page.working = false
  await seeBackups()
}

async function putBackCopy(backup: Backup): Promise<void> {
  if (await ask('Put this copy back?', `All your saves go back to how they were at this copy, ${atDayAt(backup.created)}. What you have now is copied first.`, 'Put it back')) await undo(backup.id)
}

const REASONS: [RegExp, (rest: string) => string][] = [
  [/^Before import from (.*)$/, from => `Before bringing in saves from ${from}`],
  [/^Before restore$/, () => 'Before putting back an older copy'],
  [/^Before update to v(.*)$/, to => `Before moving to ${to}`],
  [/^Manual backup$/, () => 'Made by you'],
]

function reason(text: string): string {
  for (const [from, to] of REASONS) {
    const hit = text.match(from)
    if (hit) return to(hit[1] ?? '')
  }
  return text
}

function copies(): Child {
  const { backups } = page
  if (!backups.length) return null
  return h('section.part', { key: 'copies' }, h('h2', null, 'Backups'), h('ul.rows', null, backups.slice(0, 8).map(b =>
    row(onDayAt(b.created), `${reason(b.reason)}. ${count(b.slots, 'save')}.`, small('Restore backup', () => putBackCopy(b), { disabled: busy(), 'aria-label': `Put back the copy of ${atDayAt(b.created)}` }), b.id))),
  backups.length > 8 && h('p.note', { style: 'margin-top:12px' }, `And ${backups.length - 8} older ones, in the folder.`))
}

function headline(all: FoundSaves[]): string {
  if (scan.going === 'near' && !scan.found) return 'Checking common save folders…'
  if (all.length) return count(all.length, 'source') + ' found. Your originals stay in place.'
  return 'No other saves found yet. Choose the folder from your previous build.'
}

export const saves: Screen = {
  plate: () => state.saves?.newest ? `Your newest save: ${atDayAt(state.saves.newest)}` : 'No saves yet',
  enter() {
    page.comparing = undefined
    void lookBack()
    void seeBackups()
    if (!scan.found && !scan.going) void lookNear()
  },
  draw() {
    if (page.comparing) return comparing(page.comparing)
    const all = foundSaves()
    const chosen = all.find(s => s.path === page.chosen) ?? all[0]
    const searching = scan.going === 'all'
    const says = headline(all)
    const search = [
      buttons(searching ? small('Stop looking', stopLooking) : small('Search all drives', lookEverywhere, { disabled: !!scan.going }), line('Browse for a save folder', pickFolder, { disabled: !!scan.going })),
      searching ? h('p.note.path', { role: 'status', key: 'at' }, scan.folders ? `${count(scan.folders, 'folder')} so far. ${scan.at}` : 'Starting.') : null,
    ]
    return [
      title('Import saves'), lead('Choose a detected source or browse for a folder. Preview each slot before importing.'),
      page.result && h('p.save-result', { role: 'status' }, page.result),
      h('p.note', { role: 'status' }, says),
      h('div.save-search', null, search),
      busy() && word('The game is running. You can look, but nothing comes in until it is closed.'),
      chosen ? h('div.two.save-sources', null,
        h('div.picks', { role: 'group', 'aria-label': 'Detected save sources' }, h('h2', null, '1. Choose a source'), all.map(s =>
          h('button.pick', { key: s.path, type: 'button', 'aria-pressed': s === chosen, onclick: () => { page.chosen = s.path; draw() } },
            h('span', null, h('b', null, s.copy ? 'A backup' : s.name), h('small', null, s.copy && s.newest ? `${leaf(s.path)}, kept on ${onDay(s.newest)}` : s.path)),
            h('small', null, count(s.slots.length, 'save'), age(s.newest) && '. ', h('br'), age(s.newest))))),
        inside(chosen))
        : null,
      yours(), copies(),
    ]
  },
}
