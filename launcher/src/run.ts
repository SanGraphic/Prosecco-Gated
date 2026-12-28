// Fetching the parts, preparing the game, playing it, and what is left when it closes.
import { api } from './api'
import { change, draw, keepConfig, lookBack, reload, say, state, trouble, written } from './core'
import { record } from './log'
import { needed, partName, toFetch } from './parts'
import { why } from './words'
import type { Crash, LogLine, Part, Progress, RunStatus, Suspect } from './types'

export type Stage = 'idle' | 'fetching' | 'starting' | 'playing' | 'preparing' | 'stopping'

export const run = {
  stage: 'idle' as Stage,
  /** While fetching: the part, and its place in the row. */
  part: undefined as { id: string; title: string; at: number; of: number; bytes: number; total: number | null } | undefined,
  /** The row of downloads under way, and whether it was told to stop. */
  batch: undefined as number | undefined,
  halted: false,
  done: 0,
  total: 0,
  /** When preparing began, and how much was done then: for the time left. */
  since: { at: 0, done: 0 },
  /** Few new files at a time, because this is short. */
  short: undefined as 'commit' | 'ram' | undefined,
  thenPlay: false,
  /** Preparing was stopped, by the person or by a fault. */
  paused: false,
  problem: undefined as string | undefined,
  /** Why the last drive had to do without the BEER reflections. */
  withoutBeer: undefined as string | undefined,
  /** This start is the benchmark's, so its page comes up afterwards. */
  flight: false,
}

/** What the last start ended with, until it is closed or the next one. */
export const ended = {
  crash: undefined as { crash: Crash | null; message: string } | undefined,
  suspects: [] as Suspect[],
}

let flown: (ended: 'well' | 'stopped' | 'crashed') => Promise<void> = async () => {}
let anrPlay: { exe: string; dataDir: string; profile: string } | undefined
let settlingAnr = false
/** What follows when a flight of the benchmark is over. */
export function onFlown(next: typeof flown): void {
  flown = next
}

export function busy(): boolean {
  return run.stage !== 'idle' || settlingAnr
}

export function clearEnd(): void {
  ended.crash = undefined
  ended.suspects = []
  run.problem = undefined
  run.withoutBeer = undefined
  draw()
}

function to(stage: Stage): void {
  run.stage = stage
  draw()
}

export async function seeParts(): Promise<void> {
  const { larpExe } = state.config.paths
  if (!larpExe) return
  try {
    const native = true
    const result = await api.parts(larpExe, native)
    if (state.config.paths.larpExe !== larpExe) return
    state.parts = result
  } catch (error) {
    trouble(error)
  }
  draw()
}

/** What these settings use on this card, there or not. */
export function wantedParts(): Part[] {
  const wanted = needed(state.hw, state.config, state.values, state.parts?.anr === 'apex')
  return (state.parts?.packages ?? []).filter(part => wanted.has(part.id))
}

export function missingParts(): Part[] {
  return state.parts ? toFetch(state.parts.packages, needed(state.hw, state.config, state.values, state.parts.anr === 'apex')) : []
}

/** From their own makers, one after another. Every file is checked before it is used. False when it was stopped. */
export async function fetchParts(parts: Part[]): Promise<boolean> {
  const { larpExe } = state.config.paths
  const native = true
  run.stage = 'fetching'
  run.halted = false
  try {
    const batch = run.batch = await api.beginParts()
    for (const [i, part] of parts.entries()) {
      if (run.halted) return false
      run.part = { id: part.id, title: partName(part), at: i + 1, of: parts.length, bytes: 0, total: null }
      draw()
      const packages = await api.fetchPart(larpExe, part.id, batch, native)
      if (state.parts) state.parts = { ...state.parts, packages }
    }
    return true
  } catch (error) {
    if (run.halted) return false
    throw error
  } finally {
    run.part = run.batch = undefined
  }
}

export async function stopFetching(): Promise<void> {
  if (run.batch === undefined || run.halted) return
  run.halted = true
  draw()
  await api.stopParts(run.batch).catch(trouble)
}

/** Installs on its own, without a start behind it. */
export async function installApex(): Promise<boolean> {
  if (busy()) return false
  try {
    return await fetchParts([{ id: 'anr', title: 'Apex ANR and OptiScaler', detail: '', folder: 'native-anr',
      status: 'Missing', missing: [], mismatched: [] }])
  } catch (error) {
    trouble(error)
    return false
  } finally {
    to('idle')
    await seeParts()
  }
}

export async function install(parts: Part[]): Promise<void> {
  if (busy() || !parts.length) return
  try {
    if (await fetchParts(parts)) say(parts.length === 1 ? `${partName(parts[0])} is installed.` : 'All installed.')
  } catch (error) {
    trouble(error)
  }
  to('idle')
  await seeParts()
}

export async function begin(kind: 'play' | 'shaders', start = () => api.start(state.config, kind)): Promise<void> {
  if (busy()) return
  clearEnd()
  run.paused = false
  try {
    await written()
    const missing = missingParts()
    if (missing.length && !await fetchParts(missing)) {
      run.thenPlay = false
      return to('idle')
    }
    if (kind === 'shaders') Object.assign(run, { done: 0, total: 0, since: { at: 0, done: 0 }, short: undefined })
    to(kind === 'play' ? 'starting' : 'preparing')
    if (kind === 'play') {
      anrPlay = undefined
      if (state.config.launch.anrTrial === true) {
        const { larpExe: exe, dataDir } = state.config.paths
        const values = dataDir ? await api.loadSettings(dataDir).catch(() => null) : null
        if (values?.frame_generator === 'dlss' && values.frame_generation === '2x') {
          anrPlay = { exe, dataDir, profile: state.config.activeProfile }
        }
      }
    }
    await start()
  } catch (error) {
    if (kind === 'play') anrPlay = undefined
    run.problem = why(error)
    run.thenPlay = false
    if (kind === 'shaders') run.paused = true
    to('idle')
  }
}

export const play = () => begin('play')

export function prepare(thenPlay = run.thenPlay): Promise<void> {
  run.thenPlay = thenPlay
  return begin('shaders')
}

export async function stop(): Promise<void> {
  if (run.stage !== 'playing' && run.stage !== 'preparing' && run.stage !== 'starting') return
  to('stopping')
  try {
    await api.stop()
  } catch (error) {
    trouble(error)
  }
}

export async function seePrepared(): Promise<void> {
  try {
    state.prepared = await api.prepared(state.config)
  } catch {
    state.prepared = 'no'
  }
  draw()
}

export function hearRun(status: RunStatus): void {
  if (status.kind === 'profile') return
  if (status.withoutBeer) run.withoutBeer = status.withoutBeer
  if (status.active) {
    if (run.stage === 'stopping') return
    if (status.kind === 'play') {
      if (status.message === 'Game running') to('playing')
      else if (run.stage === 'idle') to('starting')
      return
    }
    if (status.done !== null && status.total) {
      if (!run.since.at) run.since = { at: Date.now(), done: status.done }
      run.done = status.done
      run.total = status.total
    }
    to('preparing')
    return
  }
  if (status.kind === 'play') void afterPlay(status)
  else void afterPreparing(status)
}

async function afterPlay(status: RunStatus): Promise<void> {
  const trial = anrPlay
  anrPlay = undefined
  if (trial) settlingAnr = true
  if (status.failed && !status.cancelled) {
    ended.crash = { crash: status.crash, message: status.message }
    ended.suspects = await api.suspects(state.config, status.crash?.faultingModule ?? null).catch(() => [])
  }
  to('idle')
  // F10 writes the same settings, and the drive left its own numbers.
  try {
    const [loaded] = await Promise.all([reload(), lookBack(), seeParts()])
    if (trial && loaded && state.config.launch.anrTrial === true &&
      trial.exe === state.config.paths.larpExe && trial.dataDir === state.config.paths.dataDir &&
      trial.profile === state.config.activeProfile &&
      (/^(fsr|xess|mvfg|ditto)$/.test(state.values.frame_generator ?? '') ||
        /^(off|[3-6]x)$/.test(state.values.frame_generation ?? ''))) {
      await change({ launch: { anrTrial: false } })
    }
  } finally {
    if (trial) {
      settlingAnr = false
      draw()
    }
  }
  if (run.flight) await flown(ended.crash ? 'crashed' : status.cancelled ? 'stopped' : 'well')
}

async function afterPreparing(status: RunStatus): Promise<void> {
  const again = run.thenPlay && !status.failed && !status.cancelled
  run.paused = status.failed || status.cancelled
  if (status.failed) run.problem = why(status.message)
  if (!again) run.thenPlay = false
  to('idle')
  await seePrepared()
  if (again) {
    run.thenPlay = false
    void play()
  }
}

export function hearLines(lines: LogLine[]): void {
  record(lines)
  for (const { text } of lines) {
    const limit = text.match(/^COMPILE_LIMIT (none|commit|ram)\b/)
    if (!limit) continue
    run.short = limit[1] === 'none' ? undefined : (limit[1] as 'commit' | 'ram')
    draw()
  }
}

export function hearPart(progress: Progress & { id: string }): void {
  if (!run.part) return
  run.part.bytes = progress.bytes
  run.part.total = progress.total
  draw()
}

/** Seconds of preparing left, once there is enough to go by. */
export function secondsLeft(now = Date.now()): number | undefined {
  const { at, done } = run.since
  const took = (now - at) / 1000
  const did = run.done - done
  if (!at || took < 20 || did < 50) return undefined
  return ((run.total - run.done) * took) / did
}

export async function playWithoutMods(): Promise<void> {
  await change({ launch: { disableNativeMods: true } })
  await play()
}

export async function keepAndPlay(): Promise<void> {
  await keepConfig()
  await play()
}
