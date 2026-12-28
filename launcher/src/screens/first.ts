// The first start: the game, the fit check, the settings (settings.ts), then runtimes and shaders.
// All but the first are also there later.
import { open } from '@tauri-apps/plugin-dialog'
import { api } from '../api'
import { back, draw, go, putBack, reload, remember, say, seeFit, seeRoom, setPath, state, trouble, type Before } from '../core'
import { isPick, usePick, whole, type Value } from '../fits'
import { partName } from '../parts'
import { busy, install, missingParts, play, prepare, run, secondsLeft, seeParts, stop, stopFetching, wantedParts } from '../run'
import type { Screen } from '../screen'
import type { Fact, FitCheck, Pick, Standing } from '../types'
import { h, type Child } from '../ui'
import { bar, buttons, lead, line, link, main, note, row, small, title, word } from '../view'
import { count, gb, list, numeral, size, span, why } from '../words'
import { standing } from './parts'
import { openSettings } from './settings'
import { current, definition, nameOf, sayValue } from '../settings/list'
import { lookEverywhere, lookIn, lookNear, scan, stopLooking } from './scan'
import { beginGraphics, graphicsPanel } from './graphics-preset'

/** The version the engine is made for. */
const MADE_FOR = '1.0.2.1'

const step = {
  game: '',
  /** What is known of each folder: the version, or why it will not do. */
  about: {} as Record<string, { version?: string | null; problem?: string }>,
  adopted: 0,
  /** The settings as they were when the fit check came up. */
  was: undefined as Before | undefined,
}

// ---- 1. the game

async function inspect(folder: string): Promise<void> {
  if (step.about[folder]) return
  step.about[folder] = {}
  try {
    await api.checkPath('gameDir', folder)
    step.about[folder] = { version: await api.gameVersion(folder).catch(() => null) }
  } catch (error) {
    step.about[folder] = { problem: why(error) }
  }
  draw()
}

function choose(folder: string): void {
  step.game = folder
  void inspect(folder)
  draw()
}

async function lookForGame(everywhere = false): Promise<void> {
  await (everywhere ? lookEverywhere() : lookNear())
  const games = scan.found?.games ?? []
  games.forEach(folder => void inspect(folder))
  if (!step.game && games.length) choose(games[0])
}

async function pickGame(): Promise<void> {
  const folder = await open({ title: 'The folder with the game', directory: true, defaultPath: step.game || undefined })
  if (typeof folder !== 'string') return
  // One folder too high is the usual slip.
  const inside = await lookIn(folder)
  choose(inside?.games[0] ?? folder)
}

async function useGame(): Promise<void> {
  if (!await setPath('gameDir', step.game)) return
  void seeFit()
  if (state.setup) go('fit')
  else { say('Found. Play works again.'); go('home') }
}

function gameNote(folder: string): Child {
  const about = step.about[folder]
  if (!about || (about.version === undefined && !about.problem)) return 'Having a look.'
  if (about.problem) return h('span', { class: 'over' }, about.problem)
  if (about.version === MADE_FOR) return `Version ${MADE_FOR}, the right one.`
  return about.version ? h('span', { class: 'over' }, `Version ${about.version}. Prosecco is made for ${MADE_FOR}, so this one may not start.`)
    : 'The game is there. Its version could not be read.'
}

async function adopt(from: string): Promise<void> {
  try {
    step.adopted = await api.adoptSettings(from, state.config.paths.dataDir)
    await reload()
    step.was = undefined
    say(step.adopted ? `${count(step.adopted, 'setting')} brought over.` : 'There was nothing in there that this version uses.')
  } catch (error) {
    trouble(error)
  }
}

function brought(): Child {
  const { found } = scan
  if (!found) return null
  const saves = found.saves.filter(s => !s.copy)
  return [
    found.settings.length > 0 && !step.adopted && word('An earlier Prosecco left its settings here.', link('Bring them over', () => adopt(found.settings[0]))),
    step.adopted > 0 && word(`${count(step.adopted, 'setting')} brought over from an earlier Prosecco.`),
    saves.length > 0 && word(`Saves found in ${list([...new Set(saves.map(s => s.name))].slice(0, 3))}.`, link('Preview and import saves', () => go('saves'))),
  ]
}

export const find: Screen = {
  middle: true,
  plate: () => state.setup ? 'Four steps and you are driving' : null,
  fill: () => ({ level: 0.12 }),
  enter() {
    step.game ||= state.gameProblem ? '' : state.config.paths.gameDir
    if (!scan.found && !scan.going) void lookForGame()
  },
  draw() {
    const games = [...new Set([...(scan.found?.games ?? []), step.game].filter(Boolean))]
    const bad = !!step.about[step.game]?.problem
    const searching = scan.going === 'all'
    return [
      title(state.setup ? 'First, the game.' : 'Where did it go?', 'big'),
      lead('Prosecco needs your own copy of the Xbox Series S version. It does not come with one, and it cannot get you one.'),
      games.length ? h('div.card', { key: 'games' },
        h('h3', null, games.length > 1 ? `Found ${numeral(games.length).toLowerCase()}` : 'Found one'),
        games.length > 1 ? h('div.picks', { role: 'group', 'aria-label': 'The game, in these folders' }, games.map(folder =>
          h('button.pick', { key: folder, type: 'button', 'aria-pressed': folder === step.game, onclick: () => choose(folder) }, h('span', null, h('b', null, folder), h('small', null, gameNote(folder))))))
          : [h('p.path', null, step.game), h('p.note', null, gameNote(step.game))],
        buttons(main('Use this one', useGame, { disabled: !step.game || bad }), line('Pick another folder', pickGame)))
        : h('div.card', { key: 'none' }, h('h3', null, scan.going ? 'Looking' : 'Not in the usual places'),
          h('p.note', { style: 'margin-top:6px' }, scan.going === 'near' ? 'Checking where games are usually kept.' : 'Point to the folder with game_scarlett_master.exe in it, or let Prosecco go through every drive. That can take a few minutes.'),
          buttons(main('Pick the folder', pickGame), searching ? line('Stop looking', stopLooking) : line('Search every drive', () => lookForGame(true), { disabled: !!scan.going }))),
      searching ? h('p.note.path', { style: 'margin-top:16px', role: 'status' }, scan.folders ? `${count(scan.folders, 'folder')} so far. ${scan.at}` : 'Starting.')
        : scan.whole && !games.length ? h('p.note', { style: 'margin-top:16px' }, 'Every drive searched. It is not on this PC, or in a folder Windows keeps closed.') : null,
      games.length > 0 && !searching && !scan.whole && state.setup ? h('p.note', { style: 'margin-top:16px' }, 'Not the one? ', link('Search every drive', () => lookForGame(true)), '.') : null,
      state.setup && brought(),
    ]
  },
}

// ---- 2. what fits

const NAMES: Record<Pick['id'], string> = { smoother: 'Smoother', recommended: 'Recommended', sharper: 'Sharper' }

const STANDS: Record<Standing, string> = {
  tuned: 'Draws on sessions on this card and your current estimated memory budget.',
  estimate: 'Worked out from cards like yours. Nobody has timed it on this one yet.',
  guess: 'A careful start, because Prosecco does not know this card.',
}

const WORDS: Record<Standing, string> = { tuned: 'Tuned', estimate: 'Estimate', guess: 'Guess' }

function pickAbout(pick: Pick): string {
  if (pick.id === 'smoother') return 'More FPS, softer image. Uses the least VRAM.'
  if (pick.id === 'sharper') return 'Sharper image, better reflections. More dips when the city gets busy.'
  if (pick.standing === 'tuned' && pick.settings.frame_generator === 'dlss') return 'Built from Prosecco’s own sessions on this same card. New since then: a few lower engine settings, and DLSS makes the extra frames. Nobody has timed either yet.'
  return STANDS[pick.standing]
}

function full({ verdict, needsGb }: Pick, { vramGb }: FitCheck): string {
  if (verdict === 'over') return vramGb && needsGb <= vramGb ? 'A little over' : 'Too much'
  return { fits: 'Fits', tight: 'Just fits', unknown: '' }[verdict]
}

/** What a pick comes down to, by the names the settings have. */
function inside(pick: Pick): [string, string][] {
  const { settings: set } = pick
  const mode = set.upscaler === 'off' ? undefined : set.upscaler_mode
  const line = (key: string, value: string | undefined): [string, string][] => value ? [[nameOf(key), sayValue(key, value)]] : []
  return [
    ...line('upscaler_mode', mode).map(([, says]): [string, string] => ['Upscaling', says]), ...line('texture_detail', set.texture_detail), ...line('draw_scale', set.draw_scale), ...line('crowd_density', set.crowd_density),
    ['Ray reflections', sayValue('beerMode', pick.beerMode)], ...line('frame_generation', set.frame_generation),
    ...(pick.needsGb > 0 ? [['VRAM', `${gb(pick.needsGb)} GB`] as [string, string]] : []),
  ]
}

function verdict({ picks, vramGb, card, heldBack }: FitCheck): [string, string] {
  const at = picks[1].verdict
  const slow = heldBack === 'both' ? ' Your processor and memory are on the small side too, so crowds and traffic start lower.'
    : heldBack === 'processor' ? ' Your processor is on the small side, so crowds and traffic start lower.'
      : heldBack === 'memory' ? ' This PC has little memory, so crowds and traffic start lower.' : ''
  if (!card || !vramGb || at === 'unknown') return ['A careful start.', 'Prosecco could not read enough about your graphics card, so it starts low. You can turn things up afterwards.' + slow]
  if (at === 'fits') return ['Recommended fits the estimate.', 'Busy scenes may still use more memory.' + slow]
  if (at === 'over') return ['Recommended exceeds the memory target.', 'Busy scenes may stutter.' + slow]
  return ['Little memory to spare.', 'Busy scenes may stutter.' + slow]
}

function facts(fit: FitCheck): Child {
  const small = fit.vramGb !== null && fit.vramGb < 8
  const needs = state.room?.diskNeedsGb ?? 20
  const free = fit.freeGb ?? state.room?.diskFreeGb ?? null
  const tight = free !== null && free < needs
  const fact = (name: string, value: string, says: string, off: boolean) =>
    h('li', { class: off ? 'off' : '' }, h('div', null, name, h('strong', null, value)), h('span.state', { class: off ? 'over' : '' }, says))
  return h('ul.facts', null,
    fact('Graphics card', fit.card ?? 'Not recognised', fit.standing === 'guess' ? 'New to us' : 'Good', fit.standing === 'guess'),
    fact('Graphics memory', fit.vramGb ? `${fit.vramGb} GB` : 'Not known', !fit.vramGb ? 'Unsure' : small ? 'Tight' : 'Good', small || !fit.vramGb),
    fact('Ray tracing', fit.rayTracing === null ? 'Not known' : fit.rayTracing ? 'In the card' : 'Not in this card', fit.rayTracing ? 'Good' : fit.rayTracing === null ? 'Unsure' : 'A problem', !fit.rayTracing),
    fact('Free disk space', free === null ? 'Not known' : `${Math.floor(free)} GB free`, free === null ? 'Unsure' : tight ? `Wants ${Math.ceil(needs)}` : 'Good', free === null || tight))
}

const PARTS: Record<Fact['part'], string> = {
  card: 'Graphics card', memory: 'Graphics memory', processor: 'Processor', ram: 'Memory', drive: 'Drive', screen: 'Screen', scheduling: 'GPU scheduling', battery: 'Power',
}

/** What there is to say about a part, by the state it is in. */
const SAYS: Record<string, string> = {
  'card unknown': 'New to Prosecco, so it starts carefully.',
  'memory small': 'This card has limited VRAM. Check the estimate and texture settings before applying.',
  'memory taken': 'Other programs hold a good part of it right now, so textures go down a step. Close them and look again for the full set.',
  'memory unknown': 'Not known, so it starts low.',
  'processor slow': 'On the slow side for a busy city, so that starts quieter.',
  'processor good': 'Fast enough to leave the city to your graphics card.',
  'processor unknown': 'Not known, so nothing was changed for it.',
  'ram short': 'Under 16 GB, so the city starts quieter.',
  'ram good': 'Enough, so nothing was changed for it.',
  'ram unknown': 'Not known, so nothing was changed for it.',
  'drive good': 'Fast enough, so nothing was changed for it.',
  'drive cacheOnDisk': 'The prepared files are on a hard drive, and the game reads them all the time. An SSD helps more than any setting.',
  'drive gameOnDisk': 'The game is on a hard drive. New places can take a moment to load. An SSD fixes that.',
  'drive unknown': 'Windows does not say what kind it is, so nothing was changed for it.',
  'screen sixty': 'Your card comes near 60 FPS by itself and this screen shows no more, so extra frames stay off.',
  'scheduling good': 'On, so DLSS can make the extra frames. Nobody has compared it with XeSS in this game yet.',
  'scheduling off': 'Off in Windows, and DLSS needs it. XeSS makes the extra frames instead.',
  'scheduling unknown': 'Windows does not say, so XeSS makes the extra frames.',
  'battery battery': 'Plug in for full speed. Nothing was changed for it.',
}

/** What a part decided, with the engine's own settings counted and not named. */
function decided({ decided: all }: Fact): string {
  const engine = all.filter(([key]) => definition(key)?.advanced)
  const said = all.filter(pair => !engine.includes(pair)).map(([key, value]) => `${nameOf(key)}: ${key === 'streamBudget' ? `${value} MiB` : sayValue(key, value)}`)
  if (engine.length) said.push(count(engine.length, 'setting') + ' under Engine')
  return said.length ? `It decides ${list(said)}.` : ''
}

function reasons({ facts }: FitCheck): Child {
  return h('section.part', { key: 'why' }, h('h2', null, 'What decided it'),
    note('For Recommended. Tuned draws on sessions on this card. The exact settings shown here are a starting point. Estimate and Guess indicate less evidence for this hardware.'),
    h('ul.rows', null, facts.map(fact => row([PARTS[fact.part], fact.is && `: ${fact.is}`],
      [SAYS[`${fact.part} ${fact.state}`], ' ', decided(fact)],
      [fact.part === 'scheduling' && fact.state === 'off' && small('Turn it on', () => go('health')),
        fact.state === 'cacheOnDisk' && small('Use another drive', () => go('game')),
        fact.standing && h('span.state', { class: fact.standing === 'tuned' ? '' : 'dim' }, WORDS[fact.standing])], fact.part))))
}

/** The settings of their own a pick would replace: what each is, and what it would be. */
function theirOwn(keys: string[], to: Record<string, Value>): Child {
  const says = (key: string, value: Value) => value === null ? 'Auto' : typeof value === 'boolean' ? value ? 'On' : 'Off' : sayValue(key, String(value))
  const shown = keys.slice(0, 7)
  return h('ul.own', null, shown.map(key => h('li', { key }, h('strong', null, nameOf(key)), `: ${says(key, current(key))}, would be ${says(key, to[key])}`)),
    keys.length > shown.length && h('li', { key: 'more' }, `And ${keys.length - shown.length} more.`))
}

/** What is in force now: one of the three, or a mix of their own. */
const pickedNow = () => state.fit?.picks.find(p => isPick(p, state.fit!))

export const fit: Screen = {
  plate() {
    const { full: now } = state
    if (now && now.vramGb > 0) return [`Needs ${gb(now.needsGb)} of ${Math.round(now.vramGb)} GB`]
    return state.fit?.card ? `On your ${state.fit.card}` : null
  },
  enter() {
    void seeRoom()
    beginGraphics()
    // Only keep a snapshot. Applying the suggested settings is the player's choice.
    if (!step.was || !state.setup) step.was = remember()
  },
  draw() {
    const { fit: at } = state
    if (!at) return [title('Graphics'), graphicsPanel(), link('Manual settings', () => openSettings('graphics'))]
    const [says, more] = verdict(at)
    const now = pickedNow()
    const { was } = step
    // What they came with is one of the choices, unless it is one of the three anyway.
    const theirs = was && (step.adopted > 0 || Object.keys(was.values).length > 0) && !at.picks.some(p => { const { values, launch } = whole(p, at); return Object.entries(values).every(([k, v]) => (was.values[k] ?? 'default') === v) && Object.entries(launch).every(([k, v]) => was.config.launch[k] === v) })
    // Older custom picks still lead to the manual settings screen.
    const then = async (use: Promise<unknown>) => { if (await use !== false) openSettings('graphics') }
    return [
      title('Graphics'), graphicsPanel(() => go(state.setup ? 'ready' : 'home')),
      h('details.gfx-more', null, h('summary', null, 'Advanced settings'),
      h('div.after', null, link('Manual settings', () => openSettings('graphics'))), lead(says + ' ' + more), facts(at),
      h('h2', { style: 'margin-top:18px' }, 'Pick a start'),
      note(!now && !state.setup && h('strong', null, 'You have a mix of your own now. '), 'A pick sets everything that decides your FPS and puts the rest of those settings back. HDR, motion blur, controls and other matters of taste stay yours. The next page shows it all, so you can change what you like. ', link('Use a console preset instead', () => openSettings('presets'))),
      h('div.picks', { role: 'group', 'aria-label': 'Pick a start' }, at.picks.map(p =>
        h('button.pick', { key: p.id, type: 'button', 'aria-pressed': p === now, onclick: () => then(usePick(p, theirOwn)) },
          h('b', null, NAMES[p.id]), h('i', null, full(p, at)), h('small', null, pickAbout(p)),
          h('span.inside-pick', null, inside(p).map(([name, value]) => h('span', { key: name }, name, h('strong', null, value))))))),
      theirs && h('div.buttons', { style: 'margin-top:14px' }, line(step.adopted ? 'Keep the ones I brought over' : 'Keep the ones I had', () => then(putBack(was)), { style: 'height:48px;font-size:14px' })),
      at.others.length > 0 && note(`This PC also has ${list(at.others)}. The game uses ${at.card ?? 'the other one'}.`),
      reasons(at)),
    ]
  },
}

// ---- 4. runtimes and shaders

const share = () => run.total ? run.done / run.total : null

/** "64% ready" */
export function percent(): string {
  const at = share()
  return at === null ? 'Getting going' : `${Math.floor(at * 100)}% ready`
}

export function fetching(): Child {
  const { part } = run
  if (!part) return null
  return h('div.progress', { key: 'fetching' }, bar(part.total ? part.bytes / part.total : null, `Installing ${part.title}`),
    note(`${part.title}, ${part.at} of ${part.of}${part.total ? `. ${size(part.bytes)} of ${size(part.total)}` : ''}`))
}

export function preparing(): Child {
  const left = secondsLeft()
  return h('div.progress', { key: 'preparing' }, bar(share(), 'Preparing the game'),
    note(run.total ? `${run.done.toLocaleString('en-GB')} of ${run.total.toLocaleString('en-GB')}. ` : 'Counting what there is to do. ',
      left === undefined ? 'The time left shows in a moment.' : `About ${span(Math.max(60, left))} left.`),
    run.short && h('p.note.over', null, run.short === 'ram' ? 'Memory is short, so it works on a few at a time. Closing other programs speeds it up.'
      : 'Windows has little memory left to give, so it works on a few at a time. Closing other programs speeds it up. Help has a check for it.'))
}

function done(): void {
  state.setup = false
  go('home')
}

function partList(): Child {
  const own = wantedParts()
  return own.length > 0 && h('ul.got', null, own.map(part => {
    const [says, kind] = standing(part)
    return h('li', { key: part.id, class: part.status === 'Missing' ? 'off' : '' }, h('span', null, partName(part)), h('span.state', { class: kind === 'over' && part.status === 'Missing' ? 'dim' : kind }, says))
  }))
}

export const ready: Screen = {
  middle: true,
  plate: () => run.stage === 'fetching' ? 'Installing runtimes' : null,
  enter() { void seeParts(); void seeRoom() },
  draw() {
    const missing = missingParts()
    if (run.stage === 'fetching') return [title('Installing runtimes.', 'big'), lead('Files are checked before use.'), fetching(), partList(), h('div.buttons', null, line('Stop', stopFetching))]
    return [title('Finish setup.', 'big'),
      lead('Prepare shaders runs the full check without starting the game. Play also waits for all known pipelines. The first start takes longer. Finishing setup will not start the game.'),
      partList(),
      run.problem && word(run.problem, link('Runtimes', () => go('parts')), true),
      h('div.buttons', { style: 'margin-top:28px' },
        missing.length > 0 && main('Install required runtimes', () => install(missing), { disabled: busy() }),
        line('Finish setup', done), link('Runtimes', () => go('parts')))]
  },
}
