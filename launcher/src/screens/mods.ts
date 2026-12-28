// Mods. The game runs without any, and says so.
import { open } from '@tauri-apps/plugin-dialog'
import { api } from '../api'
import { ask, change, draw, say, state, trouble } from '../core'
import { busy } from '../run'
import type { Screen } from '../screen'
import type { InstalledMod, ModList, ReadyMod, Shelf } from '../types'
import { h, type Child } from '../ui'
import { lead, link, main, row, small, title, toggle, word } from '../view'
import { count, list, size, why } from '../words'

const page = {
  shelf: undefined as Shelf | undefined,
  installed: undefined as InstalledMod[] | undefined,
  loose: undefined as ModList | undefined,
  problem: '',
  /** The mod that is being put in, taken out or switched. */
  working: '',
}

const NEXT = 'In the game from the next start.'

async function see(): Promise<void> {
  const { config } = state
  try {
    // One after another: the list may install what waits on it.
    page.shelf = await api.readyMods(config)
    const [installed, loose] = await Promise.all([api.installedMods(config), api.looseMods(config)])
    Object.assign(page, { installed, loose, problem: '' })
    if (page.shelf.installed.length) say(`${list(page.shelf.installed)} installed by itself. ${NEXT}`)
  } catch (error) {
    page.problem = why(error)
  }
  draw()
}

async function work(id: string, run: () => Promise<string | void>): Promise<void> {
  if (page.working) return
  page.working = id
  draw()
  try {
    const done = await run()
    if (done) say(done)
  } catch (error) {
    trouble(error)
  }
  page.working = ''
  await see()
}

export async function switchOff(id: string, name: string): Promise<void> {
  try {
    await api.switchMod(state.config, id, false)
    say(`${name} is off. It counts from the next start.`)
  } catch (error) {
    trouble(error)
  }
}

const install = (mod: ReadyMod) => work(mod.id, async () => {
  const names = await api.addReadyMod(state.config, mod.id)
  return `${list(names.length ? names : [mod.name])} installed. ${NEXT}`
})

async function fromZip(): Promise<void> {
  const path = await open({ title: 'A mod, as a zip', filters: [{ name: 'Mod', extensions: ['zip'] }] })
  if (typeof path !== 'string') return
  try {
    const offer = await api.inspectMod(state.config, path)
    const { about } = offer
    const yes = await ask(offer.replaces ? `Replace ${about.name} ${offer.replaces}?` : `Install ${about.name}?`,
      about.what || 'It does not say what it does.', offer.replaces ? 'Replace it' : 'Install it', 'Never mind',
      h('ul.facts', { style: 'margin-top:18px' },
        h('li', null, h('div', null, 'By', h('strong', null, about.author || 'Nobody in particular'))),
        h('li', null, h('div', null, 'Inside', h('strong', null, `${count(offer.files, 'file')}, ${size(offer.bytes)}`))),
        offer.programs.length > 0 && h('li.off', null, h('div', null, 'Runs its own code in the game. Only do this for someone you trust.', h('strong', null, list(offer.programs)))),
        offer.lacks.length > 0 && h('li.off', null, h('div', null, 'Needs these first', h('strong', null, list(offer.lacks)))),
        offer.leftOut.length > 0 && h('li.off', null, h('div', null, 'Left out, because a mod has no business with them', h('strong', null, list(offer.leftOut.slice(0, 5)))))))
    if (yes) await work(about.id, async () => { await api.installMod(state.config, path, offer.sha256); return `${about.name} installed. ${NEXT}` })
  } catch (error) {
    trouble(error)
  }
}

async function remove(mod: InstalledMod): Promise<void> {
  const text = mod.neededBy.length ? `${list(mod.neededBy)} ${mod.neededBy.length === 1 ? 'needs' : 'need'} it, and will not work without it.` : 'Its files go. Your saves and settings stay.'
  if (await ask(`Remove ${mod.name}?`, text, 'Remove it', 'Keep it')) await work(mod.id, async () => { await api.removeMod(state.config, mod.id); return `${mod.name} is gone.` })
}

const by = (version: string, author: string) => [version, author && `by ${author}`].filter(Boolean).join(' ')

function ready({ mods, problems }: Shelf): Child {
  const { working } = page
  // What is in the game already has its own line below.
  const waiting = mods.filter(mod => mod.state !== 'installed')
  const side = (mod: ReadyMod): Child => {
    if (mod.state === 'byHand') return h('span.state.dim', null, 'Put in by hand')
    const mine = working === mod.id
    return main(mine ? 'One moment' : mod.state === 'update' ? 'Update' : 'Install', () => install(mod), { disabled: !!working || busy(), 'aria-label': `Install ${mod.name}`, style: 'height:44px;padding:0 24px;font-size:14px' })
  }
  return h('section.part', { key: 'ready' }, h('h2', null, 'One press away'),
    waiting.length ? h('ul.rows', null, waiting.map(mod => row(mod.name, [
      /[.!?]$/.test(mod.what) ? mod.what : `${mod.what}.`, h('br'), by(mod.version, mod.author), mod.bytes > 0 ? `, ${size(mod.bytes)}` : '',
      mod.brings.length > 0 && mod.state === 'new' ? `. Brings ${list(mod.brings)} along` : '',
      mod.lacks.length > 0 && h('span.over', null, `. Needs ${list(mod.lacks)}, which is not here`),
      '.',
    ], side(mod), mod.id))) : h('p.note', null, mods.length ? 'Everything on the list is in your game.' : 'Nothing on the list at the moment.'),
    problems.map(text => word(text, null, true)))
}

function mine(installed: InstalledMod[]): Child {
  if (!installed.length) return null
  const off = state.config.launch.disableNativeMods
  return h('section.part', { key: 'mine' }, h('h2', null, 'In your game'), h('ul.rows', null, installed.map(mod => row(mod.name, [
    by(mod.version, mod.author), '. ',
    mod.id === 'vicehook' && mod.enabled ? 'Its menu is on F4. ' : null,
    mod.missing ? h('span.over', null, `${count(mod.missing, 'file')} went missing. Install it again. `) : null,
    mod.lacks.length ? h('span.over', null, `Needs ${list(mod.lacks)}, which is not here. `) : null,
    !mod.proven && mod.enabled && !mod.missing ? 'Not driven with yet. ' : null,
    mod.neededBy.length ? `${list(mod.neededBy)} ${mod.neededBy.length === 1 ? 'uses' : 'use'} it.` : null,
  ], [
    link('Remove', () => remove(mod), { 'aria-label': `Remove ${mod.name}` }),
    toggle(mod.name, mod.enabled, on => work(mod.id, async () => { await api.switchMod(state.config, mod.id, on); return on ? `${mod.name} is on. ${NEXT}` : `${mod.name} is off from the next start.` }), !!page.working || busy() || off),
  ], mod.id))))
}

function loose({ mods, vise, warnings, folders }: ModList): Child {
  // The one from the list has its own line above.
  const byHand = vise && !page.installed?.some(m => m.id === 'vicehook')
  const items = [
    ...(byHand ? [{ key: 'vicehook', name: 'ViceHook', about: 'What scripts and plugins run on. Its menu is on F4.', on: vise.enabled, stuck: !vise.canToggle, flip: (on: boolean) => api.switchViceHook(state.config, on) }] : []),
    ...mods.filter(m => !m.viaViceHook).map(m => ({ key: m.path, name: m.name, about: m.shadowed ? 'Another file with this name is used instead.' : size(m.size), on: m.enabled, stuck: m.conflict,
      flip: (on: boolean) => api.switchLoose(state.config, m.path, on) })),
    ...(['plugins', 'scripts'] as const).flatMap(kind => (vise?.[kind] ?? []).map(item => ({ key: kind + item.name, name: item.name, about: kind === 'scripts' ? 'A script for ViceHook.' : 'A plugin for ViceHook.', on: item.enabled, stuck: item.conflict || !vise!.canToggle,
      flip: (on: boolean) => api.switchScript(state.config, kind === 'scripts' ? 'script' : 'plugin', item.name, on) }))),
  ]
  return [
    warnings.map(text => word(text, null, true)),
    items.length > 0 && h('section.part', { key: 'loose' }, h('h2', null, 'Files put in by hand'), h('ul.rows', null, items.map(item =>
      row(item.name, [item.about, item.stuck && h('span.over', null, ' It is there twice, on and off. Remove one of them in the folder.')],
        toggle(item.name, item.on, on => work(item.key, async () => { await item.flip(on); return `${item.name} is ${on ? 'on' : 'off'} from the next start.` }), !!page.working || busy() || item.stuck), item.key)))),
    folders.length > 0 && h('div.buttons', { key: 'folder', style: 'margin-top:18px' }, small('Open the mods folder', () => api.openMods(state.config, 'mods').catch(trouble))),
  ]
}

export const mods: Screen = {
  plate() {
    if (state.config.launch.disableNativeMods || page.loose?.noMods) return 'Mods are off'
    if (page.problem) return 'Check your mods'
    if (!page.installed || !page.loose) return 'Checking mods…'
    const { mods, vise } = page.loose
    // The package list excludes plugins copied by hand. The same file can also
    // appear in both lists, so avoid a combined count or claiming it has loaded.
    if (mods.length || vise) return 'Mod files detected'
    const on = page.installed.filter(m => m.enabled).length
    return on ? `${count(on, 'mod')} enabled` : page.installed.length ? 'No mods enabled' : 'No mods found'
  },
  enter: () => void see(),
  draw() {
    const { launch } = state.config
    return [
      h('div.titles', null, title('Mods'), small('Install from a zip', fromZip, { disabled: busy() || !!page.working })),
      lead('Prosecco runs fine without any of this. Mods are other people’s work. Changes count from the next start.'),
      busy() && word('The game is running. You can look, but nothing changes until it is closed.'),
      page.problem && word(page.problem, link('Try again', see), true),
      launch.disableNativeMods && word('Mods are off, all of them.', link('Turn them back on', () => change({ launch: { disableNativeMods: false } }).then(see))),
      page.shelf ? ready(page.shelf) : !page.problem && h('p.note', { style: 'margin-top:28px' }, 'Having a look.'),
      page.installed && mine(page.installed),
      page.loose && loose(page.loose),
      h('section.part', { key: 'how' }, h('h2', null, 'How it goes'), h('ul.rows', null,
        row('Install by itself', 'A mod someone puts on the list goes in without a press.', toggle('Install by itself', launch.autoMods, on => change({ launch: { autoMods: on } }).then(() => on ? see() : undefined))),
        row('Use mods', 'Off starts the game clean. Nothing gets removed.', toggle('Use mods', !launch.disableNativeMods, on => change({ launch: { disableNativeMods: !on } }).then(see))))),
    ]
  },
}
