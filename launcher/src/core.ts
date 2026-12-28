// What the launcher knows, and the few things every screen does with it.
import { api } from './api'
import { why } from './words'
import type { Child } from './ui'
import type {
  Bootstrap, Config, CurrentSaves, FitCheck, Hardware, HowFull, Launch, LookBack, PartStatus, Room, UpdateInfo, Values,
} from './types'

export type Place =
  | 'home' | 'find' | 'fit' | 'ready' | 'settings' | 'game' | 'sets'
  | 'drives' | 'benchmark' | 'saves' | 'mods' | 'help' | 'health' | 'parts' | 'logs' | 'updates' | 'credits'

export interface Notice {
  text: string
  bad?: boolean
  act?: [string, () => void]
}

export interface Question {
  title: string
  text: string
  yes: string
  no: string
  /** Between the text and the buttons. */
  more?: Child
  /** Nothing when it was left without an answer. */
  answer(yes?: boolean): void
}

export const state = {
  boot: undefined as Bootstrap | undefined,
  /** Why the launcher could not read its own files at the start. */
  broken: undefined as string | undefined,
  config: undefined as unknown as Config,
  values: {} as Values,
  place: 'home' as Place,
  /** Setting up for the first time: the steps show at the top. */
  setup: false,
  hw: undefined as Hardware | undefined,
  fit: undefined as FitCheck | undefined,
  full: undefined as HowFull | undefined,
  look: undefined as LookBack | undefined,
  saves: undefined as CurrentSaves | undefined,
  room: undefined as Room | undefined,
  parts: undefined as PartStatus | undefined,
  prepared: 'yes' as 'yes' | 'older' | 'no',
  /** Why the game folder is not one, or nothing when it is. */
  gameProblem: undefined as string | undefined,
  update: undefined as UpdateInfo | undefined,
  updateProblem: undefined as string | undefined,
  kept: null as string | null,
  notice: undefined as Notice | undefined,
  question: undefined as Question | undefined,
}

let render = () => {}
let queued = false

export function onDraw(run: () => void): void {
  render = run
}

/** Many changes in one go draw once. */
export function draw(): void {
  if (queued) return
  queued = true
  queueMicrotask(() => {
    queued = false
    render()
  })
}

const leaving: (() => void)[] = []
/** Runs when the screen that is up now is left. */
export function onLeave(run: () => void): void {
  leaving.push(run)
}

/** The screens passed on the way here, for the way back. */
const trail: Place[] = []

function show(place: Place): void {
  for (const run of leaving.splice(0)) run()
  state.place = place
  draw()
  queueMicrotask(() => {
    document.querySelector('.scroll')?.scrollTo(0, 0)
    document.querySelector<HTMLElement>('h1')?.focus({ preventScroll: true })
  })
}

export function go(place: Place): void {
  if (state.place === place) return
  const passed = trail.indexOf(place)
  if (place === 'home') trail.length = 0
  else if (passed >= 0) trail.length = passed
  else trail.push(state.place)
  show(place)
}

export function before(): Place | undefined {
  return trail[trail.length - 1] ?? (state.place === 'home' || state.setup ? undefined : 'home')
}

export function back(): void {
  const place = before()
  if (!place) return
  trail.pop()
  show(place)
}

let fading: ReturnType<typeof setTimeout> | undefined

export function say(text: string, act?: Notice['act']): void {
  clearTimeout(fading)
  const notice: Notice = { text, act }
  state.notice = notice
  fading = setTimeout(() => hush(notice), act ? 20_000 : 7_000)
  draw()
}

/** Stays until it is closed or replaced. */
export function trouble(error: unknown): void {
  clearTimeout(fading)
  state.notice = { text: why(error), bad: true }
  draw()
}

export function hush(notice = state.notice): void {
  if (state.notice !== notice) return
  state.notice = undefined
  draw()
}

export const ask = async (title: string, text: string, yes: string, no = 'Never mind', more?: Child): Promise<boolean> => await askWhich(title, text, yes, no, more) ?? false

/** For when `no` is an answer too. Nothing when it was left without one. */
export function askWhich(title: string, text: string, yes: string, no: string, more?: Child): Promise<boolean | undefined> {
  state.question?.answer()
  return new Promise(resolve => {
    state.question = {
      title, text, yes, no, more,
      answer(said) {
        state.question = undefined
        draw()
        resolve(said)
      },
    }
    draw()
  })
}

// ---- what is written to disk

/** One write after another, in the order they were asked for. */
let writes: Promise<unknown> = Promise.resolve()

export function write<T>(run: () => Promise<T>): Promise<T> {
  const next = writes.then(run, run)
  writes = next.catch(() => undefined)
  return next
}

export function written(): Promise<unknown> {
  return writes
}

/** The built-in set stays as it is. The first change starts one of their own. */
function ownSet(): void {
  if (state.config.activeProfile !== 'Default') return
  const taken = Object.keys(state.config.profiles).map(name => name.toLowerCase())
  let name = 'Everyday'
  for (let n = 2; taken.includes(name.toLowerCase()); n++) name = `Everyday ${n}`
  state.config.activeProfile = name
}

export function keepConfig(): Promise<void> {
  return write(() => api.saveConfig(structuredClone(state.config)))
}

let measuring = 0

/** How full the glass is with the settings as they are now. */
export async function measure(): Promise<void> {
  const mine = ++measuring
  try {
    const full = await api.howFull(state.config, state.values)
    if (mine !== measuring) return
    state.full = full
    draw()
  } catch {
    // The glass keeps its last level. Nothing else depends on this.
  }
}

const changed: (() => void)[] = []
export function onChanged(run: () => void): void {
  changed.push(run)
}

export interface Change {
  values?: Values
  launch?: Partial<Launch>
}

/** Puts settings in place at once, then on disk. False when that failed. */
export async function change({ values = {}, launch = {} }: Change): Promise<boolean> {
  const leavingAnr = !!state.config.launch.anrTrial && !launch.anrTrial &&
    ('frame_generator' in values || ('frame_generation' in values && values.frame_generation !== '2x') ||
      !!launch.xeMfg || !!launch.useMfgUnlocker || launch.anrTrial === false)
  if (leavingAnr) launch = { ...launch, anrTrial: false }
  const real = Object.values(values).some(v => v !== 'default') || Object.keys(launch).length > 0
  const old = state.config.activeProfile
  if (real && state.setup && old === 'Default') state.config.factoryApplied = true
  else if (real) ownSet()
  for (const [key, value] of Object.entries(values)) {
    if (value === 'default') delete state.values[key]
    else state.values[key] = value
  }
  Object.assign(state.config.launch, launch)
  void measure()
  draw()
  try {
    if (Object.keys(launch).length || old !== state.config.activeProfile) await keepConfig()
    if (Object.keys(values).length) {
      await write(async () => {
        await api.saveSettings(state.config.paths.dataDir, values)
      })
    }
    if (leavingAnr) await retireApex()
    for (const run of changed) run()
    return true
  } catch (error) {
    trouble(error)
    await reload()
    return false
  }
}

// Only the isolated trial is removed automatically. Legacy and custom providers stay protected.
export async function retireApex(): Promise<void> {
  const exe = state.config.paths.larpExe
  try {
    const parts = await api.parts(exe, true)
    if (parts.anrTrial && parts.anrTrial !== 'missing') {
      await api.uninstallAnr(exe, true, true)
      if (state.config.paths.larpExe === exe) state.parts = await api.parts(exe, true)
    }
  } catch (error) {
    // Normal play uses the clean renderer directory even when a custom or locked file prevents removal.
    trouble(error)
  }
}

/** The settings as they are on disk: the F10 menu writes them too. */
export async function reload(): Promise<boolean> {
  const { dataDir } = state.config.paths
  if (!dataDir) return false
  try {
    state.values = await write(() => api.loadSettings(dataDir))
  } catch (error) {
    trouble(error)
    return false
  }
  void measure()
  draw()
  return true
}

export interface Before {
  values: Values
  config: Config
}

export function remember(): Before {
  return structuredClone({ values: state.values, config: state.config })
}

/** Back to how it was, for whatever was changed since. */
export async function putBack(before: Before): Promise<void> {
  const values: Values = {}
  for (const key of new Set([...Object.keys(before.values), ...Object.keys(state.values)])) {
    const was = before.values[key] ?? 'default'
    if (was !== (state.values[key] ?? 'default')) values[key] = was
  }
  if (!await change({ values, launch: before.config.launch })) return
  if (state.config.activeProfile !== before.config.activeProfile) {
    state.config.activeProfile = before.config.activeProfile
    await keepConfig().catch(trouble)
  }
  draw()
}

/** A path the launcher needs, checked before it is kept. */
export async function setPath(key: 'gameDir' | 'larpExe' | 'dataDir' | 'cacheDir' | 'bindings' | 'modsDir', path: string): Promise<boolean> {
  const { paths } = state.config
  const was = paths[key]
  try {
    if (path || (key !== 'bindings' && key !== 'modsDir')) await api.checkPath(key, path)
    paths[key] = path
    await keepConfig()
    if (key === 'gameDir') state.gameProblem = undefined
    if (key === 'dataDir') await reload()
    draw()
    return true
  } catch (error) {
    paths[key] = was
    trouble(error)
    return false
  }
}

export async function checkGame(): Promise<void> {
  const { gameDir } = state.config.paths
  try {
    if (!gameDir) throw new Error('No game folder yet')
    await api.checkPath('gameDir', gameDir)
    state.gameProblem = undefined
  } catch (error) {
    state.gameProblem = why(error)
  }
  draw()
}

export async function lookBack(): Promise<void> {
  const { dataDir } = state.config.paths
  const [look, saves] = await Promise.all([
    api.lookBack(dataDir).catch(() => undefined),
    api.currentSaves(dataDir).catch(() => undefined),
  ])
  state.look = look
  state.saves = saves
  draw()
}

export async function seeFit(): Promise<void> {
  try {
    state.fit = await api.fitCheck(state.config)
  } catch (error) {
    trouble(error)
  }
  draw()
}

export async function seeRoom(): Promise<void> {
  state.room = await api.room(state.config).catch(() => undefined)
  draw()
}

/** What Windows' clipboard takes, also when a call came before it. */
export async function copy(text: Promise<string>, done: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(await text)
    say(done)
  } catch (error) {
    trouble(error)
  }
}

/** The set in use, as the screens call it. */
export function setName(name = state.config.activeProfile): string {
  return name === 'Default' ? 'Built-in' : name
}

/** The value in force, given what an unset one means. */
export function valueOf(key: string): string {
  const set = state.values[key]
  if (set !== undefined) return set
  if (key === 'upscaler_mode') return state.config.launch.console === 'series-s' ? 'quality' : 'performance'
  return state.boot?.definitions.find(d => d.key === key)?.defaultDetail ?? ''
}
