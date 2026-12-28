// Every thing that moves the frame rate, tried by itself: a row of flights with one thing changed in each.
import { api } from './api'
import { draw, go, say, state, trouble } from './core'
import { begin, busy, onFlown, run } from './run'
import type { Config, Flight, FlightProgress, Trial, Values } from './types'

/** One flight of a row, before it is flown. */
export interface Step extends Trial {
  launch: Partial<Config['launch']>
}

export const alone = (more: Partial<Trial> = {}): Trial =>
  ({ name: null, row: null, originalShaders: false, computedShadows: false, earlyTextures: false, changes: {}, ...more })

/** On with `REWRITTEN_SHADERS` in environment.rs, and only with it. */
export const REWRITTEN = false

export const flightStatus = {
  mode: undefined as Flight['mode'],
  progress: undefined as FlightProgress | undefined,
}

let progressTimer: ReturnType<typeof setTimeout> | undefined
let progressGeneration = 0

function clearProgress(): void {
  clearTimeout(progressTimer)
  progressGeneration++
  flightStatus.progress = undefined
}

function pollProgress(generation: number): void {
  progressTimer = setTimeout(async () => {
    if (generation !== progressGeneration || !run.flight || !busy()) return
    if (run.stage === 'playing') {
      const snapshot = await api.flights(state.config).catch(() => undefined)
      if (generation !== progressGeneration || !run.flight || !busy()) return
      if (snapshot) {
        flightStatus.progress = snapshot.progress ?? undefined
        draw()
      }
    }
    pollProgress(generation)
  }, 2500)
}

export const flightMode = (flight: Flight) => flight.mode ?? 'fly'

export function comparableFlights(a: Flight, b: Flight): boolean {
  if (!a.stretches || !b.stretches || a.partial || b.partial || a.error || b.error) return false
  if (!!a.about?.warm !== !!b.about?.warm) return false
  if (a.stretches.some(s => s.conditionsMatch === false) || b.stretches.some(s => s.conditionsMatch === false)) return false
  if (a.stretches.some(s => s.conditionsMatch === true) || b.stretches.some(s => s.conditionsMatch === true)) {
    if (a.stretches.length !== b.stretches.length || !a.stretches.every((s, i) => {
      const t = b.stretches?.[i]
      return s.conditionsMatch === true && t?.conditionsMatch === true && s.name === t.name &&
        s.requestedMinute === t.requestedMinute && s.requestedWeather === t.requestedWeather
    })) return false
  }
  if (a.about?.launch?.cardTimes || b.about?.launch?.cardTimes) return false
  if (!!a.about?.launch?.dynamicSun !== !!b.about?.launch?.dynamicSun || !!a.about?.launch?.xeMfg !== !!b.about?.launch?.xeMfg) return false
  if (a.about?.launch?.shadowTrace || b.about?.launch?.shadowTrace) return false
  if (flightMode(a) !== flightMode(b) || flightMode(a) === 'record' || a.laps !== b.laps) return false
  if (!!a.about?.shortPair !== !!b.about?.shortPair) return false
  if (!!a.about?.fullDriveReplay !== !!b.about?.fullDriveReplay) return false
  if (!!a.about?.fullOutsideReplay !== !!b.about?.fullOutsideReplay) return false
  if (!!a.about?.spectator !== !!b.about?.spectator) return false
  if (['npc', 'night', 'rain'].some(key => !!a.about?.[key as 'npc'|'night'|'rain'] !== !!b.about?.[key as 'npc'|'night'|'rain'])) return false
  if (a.routeId || b.routeId) return !!a.routeId && a.routeId === b.routeId
  // Legacy camera sweeps used one saved route for a whole row.
  return !a.mode && !b.mode && a.about?.row != null && a.about.row === b.about?.row
}

const YOURS = 'Your settings'
const AGAIN = 'Your settings again'
const DLSS = ['native', 'ultra quality', 'quality', 'balanced', 'performance']

/** The settings in force first and last, and in between one thing the other way round at a time. */
export function steps(launch: Config['launch'], values: Values, row: number): Step[] {
  const step = (name: string, more: Partial<Step>): Step => ({ ...alone({ name, row }), launch: {}, ...more })
  const beer = launch.beerMode !== 'standard'
  const mode = DLSS.indexOf(values.upscaler_mode ?? 'quality')
  const next = DLSS[mode === DLSS.length - 1 ? mode - 1 : mode + 1]
  const fg = values.frame_generation
  const between: (Step | false)[] = [
    beer && REWRITTEN && step('Original shaders', { originalShaders: true }),
    beer && (launch.beerMode === 'lite' ? step('BEER instead of BEER Lite', { launch: { beerMode: 'beer' } }) : step('BEER Lite', { launch: { beerMode: 'lite' } })),
    step(launch.autoDraw ? 'No automatic draw distance' : 'Automatic draw distance', { launch: { autoDraw: !launch.autoDraw } }),
    step('Old shadow maps', { computedShadows: true }),
    step('Early textures even when memory is full', { earlyTextures: true }),
    !!fg && !['off', 'default'].includes(fg) && step('No frame generation', { changes: { frame_generation: 'off' } }),
    mode >= 0 && !['off', 'fsr', 'xess'].includes(values.upscaler ?? '') && step(`DLSS ${next![0]!.toUpperCase()}${next!.slice(1)}`, { changes: { upscaler_mode: next! } }),
  ]
  return [step(YOURS, {}), ...between.filter(s => s !== false), step(AGAIN, {})]
}

export const row = {
  steps: [] as Step[],
  /** The place of the flight under way in the row. */
  at: 0,
}

export const flying = () => row.steps.length > 0

function fly(step: Step): Promise<void> {
  const { launch, ...trial } = step
  const config = { ...state.config, launch: { ...state.config.launch, ...launch } as Config['launch'] }
  return start(() => api.startFlight(config, false, trial))
}

async function start(call: () => Promise<void>, mode: NonNullable<Flight['mode']> = 'fly'): Promise<void> {
  if (busy()) return
  clearProgress()
  flightStatus.mode = mode
  go('home')
  run.flight = true
  await begin('play', call)
  if (!busy()) over()
  else pollProgress(progressGeneration)
}

/** One flight, with the settings in force. */
export const flyOnce = (trial = alone()) => start(() => api.startFlight(state.config, false, trial))
export const driveOnce = (conditions: Pick<Trial, "npc" | "rain" | "night" | "warm"> = {}) => start(() => api.startFlight(state.config, false, alone({ ...conditions, drive: true })), 'drive')
/** A drive that records the route. */
export const recordRoute = () => start(() => api.startFlight(state.config, true, alone()), 'record')

export async function flyAll(): Promise<void> {
  if (busy()) return
  Object.assign(row, { steps: steps(state.config.launch, state.values, Math.round(Date.now() / 1000)), at: 0 })
  await fly(row.steps[0]!)
}

function over(): void {
  clearProgress()
  flightStatus.mode = undefined
  run.flight = false
  Object.assign(row, { steps: [], at: 0 })
}

/** The game has closed: the next of the row, or the page with the numbers. */
export async function afterFlight(ended: 'well' | 'stopped' | 'crashed'): Promise<void> {
  if (!run.flight) return
  clearProgress()
  if (ended === 'well' && flying()) {
    // Closed by hand leaves no result, and is a stop.
    const { results } = await api.flights(state.config)
    const mine = row.steps[row.at]!
    if (results[0]?.about?.row === mine.row && results[0].about.trial === mine.name) {
      // A partial run cannot serve as a camera sweep result.
      if (!results[0].stretches || results[0].partial || results[0].error) {
        say('The camera run was incomplete, so the remaining trials were cancelled.')
        over()
        go('benchmark')
        return
      }
      row.at += 1
      const next = row.at > 0 && row.steps[row.at]
      if (next) return fly(next)
      if (row.at > 0) say('Every flight is done.')
    }
  }
  over()
  if (ended !== 'crashed') go('benchmark')
  draw()
}

onFlown(ended => afterFlight(ended).catch(error => { over(); trouble(error) }))

export interface Verdict {
  name: string
  stretch: string
  fps: number
  /** Against the settings in force. */
  more: number
  /** More than the settings in force differ from themselves. */
  clear: boolean
}

/** What each thing brought, of a row whose first and last flights are the same settings. */
export function verdicts(flights: Flight[]): Verdict[] {
  const flown = [...flights].sort((a, b) => a.when - b.when).filter(f => f.stretches)
  const base = flown.filter(f => [YOURS, AGAIN].includes(f.about?.trial ?? ''))
  return flown.filter(f => !base.includes(f)).flatMap(f => f.stretches!.flatMap(s => {
    const own = base.filter(b => comparableFlights(f, b)).flatMap(b => b.stretches!.find(o => o.name === s.name)?.fps ?? [])
    if (!own.length) return []
    const usual = own.reduce((a, b) => a + b, 0) / own.length
    const wander = Math.max(usual * 0.03, Math.abs(own[0]! - own[own.length - 1]!))
    const more = s.fps - usual
    return [{ name: f.about?.trial ?? '', stretch: s.name, fps: s.fps, more, clear: Math.abs(more) > wander }]
  }))
}
