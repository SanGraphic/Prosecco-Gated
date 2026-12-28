// Set up a benchmark or inspect completed measurements and partial results.
import { api } from '../api'
import { draw, go, state, trouble } from '../core'
import { busy } from '../run'
import type { Screen } from '../screen'
import { nameOf, sayValue } from '../settings/list'
import { alone, comparableFlights, driveOnce, flightMode, flyAll, flyOnce, recordRoute, REWRITTEN, steps, verdicts } from '../trials'
import type { Flight, Flights } from '../types'
import { h, type Child } from '../ui'
import { lead, line, main, title, toggle, word } from '../view'
import { count, onDayAt } from '../words'

const page = {
  flights: undefined as Flights | undefined,
  original: false,
  npc: true, night: false, rain: false, warm: false,
}

export async function seeFlights(): Promise<void> {
  try {
    page.flights = await api.flights(state.config)
  } catch (error) {
    trouble(error)
  }
  draw()
}

/** Settings that move the frame rate, in the order they are read. */
const TOLD = ['upscaler_mode', 'draw_scale', 'texture_detail', 'frame_generation', 'ray_reconstruction']

/** What a flight was flown with. */
export function flownWith({ about }: Flight): string {
  if (!about) return ''
  const { version, set, launch, values, originalShaders, computedShadows, earlyTextures } = about
  return [
    `Prosecco ${version}`, set === 'Default' ? 'Built-in' : set, sayValue('beerMode', launch.beerMode),
    launch.beerMode !== 'standard' && originalShaders && 'original shaders',
    computedShadows && 'old shadow maps',
    earlyTextures && 'early textures even when memory is full',
    launch.autoDraw && 'automatic draw distance', launch.halfRays && 'half-size ray grid', launch.cardTimes && 'card timer',
    launch.shadowTrace && 'shadow diagnostics',
    ...TOLD.filter(key => values[key]).map(key => `${nameOf(key)} ${sayValue(key, values[key]!)}`),
  ].filter(Boolean).join(', ')
}

/** Real FPS against the flight before it: "+2.1". Nothing for a first one or another route. */
export function against(now: number, before: number | undefined): string {
  if (before === undefined) return ''
  const more = now - before
  return Math.abs(more) < 0.05 ? 'the same' : `${more > 0 ? '+' : '−'}${Math.abs(more).toFixed(1)}`
}

function flown(flight: Flight, before: Flight | undefined): Child {
  const { stretches, error, when } = flight
  const mode = flightMode(flight)
  const label = mode === 'drive' ? 'Drive benchmark' : mode === 'record' ? 'Route recording' : 'Camera benchmark'
  const incomplete = flight.partial || !!error || (!stretches && mode !== 'record')
  const heading = [label, flight.about?.warm && "5 min warm-up", flight.about?.fullDriveReplay ? 'Full recorded drive' : flight.about?.fullOutsideReplay ? '30 s NPC + outside replay' : flight.about?.shortPair ? '30 s NPC + 30 s replay' : flight.about?.spectator ? 'NPC camera' : flight.about?.npc && 'NPC', mode !== "record" && flight.about?.night && "Night", mode !== "record" && flight.about?.rain && "Rain", flight.about?.trial, incomplete && 'Incomplete', onDayAt(when)].filter(Boolean).join(' · ')
  if (!stretches) {
    return h('li.card', { key: when, style: 'padding:16px 22px' }, h('p', null, h('strong', null, heading)), error && h('p.note', null, error))
  }
  return h('li.card', { key: when, style: 'padding:16px 22px' },
    h('p', { style: 'display:flex;flex-wrap:wrap;gap:2px 18px;margin-bottom:10px' }, h('strong', null, heading), h('span.note', null, flownWith(flight))),
    flight.laps !== undefined && h('p.note', null, count(flight.laps, 'lap')),
    incomplete && h('p.note', null, error ?? 'Completed section measurements are shown for reference. No comparison is calculated.'),
    h('ul', null, stretches.map(s => {
      const more = against(s.fps, before?.stretches?.find(b => b.name === s.name)?.fps)
      const details = [
        s.conditionsMatch === false && "Time or weather unverified at start. Excluded from comparisons.",
        s.slow5 != null && `slowest 5 s ${s.slow5.toFixed(1)} raw FPS`,
        s.over40 != null && count(s.over40, "frame") + " over 40 ms",
        s.over65 != null && count(s.over65, "frame") + " over 65 ms",
        s.slow30 != null && `slowest 30 s ${s.slow30.toFixed(1)} raw FPS`,
        s.late30 != null && `${count(s.late30, 'frame')} over 33.3 ms`,
        s.late24 != null && `${count(s.late24, 'frame')} over 41.7 ms`,
        s.generatedFps != null && `${s.generatedFps.toFixed(1)} FPS with generated frames`,
        s.distanceM != null && `${s.distanceM.toFixed(0)} m driven`,
        s.maxErrorM != null && `${s.maxErrorM.toFixed(1)} m max route error`,
      ].filter(Boolean)
      return h('li', { key: s.name }, `${s.name}: `, h('strong', null, `${s.fps.toFixed(1)} raw FPS`), more && ` (${more} vs ${before?.about?.set ?? 'earlier run'})`,
        `, slowest moments ${s.low.toFixed(1)} FPS, ${s.stutters ? count(s.stutters, 'stutter') : 'no stutters'}`, details.length > 0 && ` · ${details.join(' · ')}`)
    })))
}

/** What each thing brought, from the last row of trials that has something to compare. */
function brought(results: Flight[]): Child {
  const newest = results.find(f => f.about?.row)?.about?.row
  const all = newest ? verdicts(results.filter(f => f.about?.row === newest)) : []
  if (!all.length) return null
  const names = [...new Set(all.map(v => v.name))]
  return h('section.part', { key: 'brought' }, h('h2', null, 'What each thing brings'),
    h('p.note', null, 'Real FPS against your settings, one thing changed at a time. A difference counts only when it is larger than what your settings differ from themselves, and than three in a hundred.'),
    h('ul', { style: 'display:grid;gap:10px' }, names.map(name => h('li.card', { key: name, style: 'padding:16px 22px' }, h('p', null, h('strong', null, name)),
      h('ul', null, all.filter(v => v.name === name).map(v => h('li', { key: v.stretch }, `${v.stretch}: `, v.clear ? h('strong', null, `${against(v.more, 0)} FPS`) : 'no clear difference', ` (${v.fps.toFixed(1)} FPS)`)))))))
}

export const benchmark: Screen = {
  plate: () => page.flights?.results.length ? count(page.flights.results.length, 'result') : 'No results yet',
  enter: () => void seeFlights(),
  draw() {
    const { flights } = page
    if (!flights) return [title('Benchmark')]
    const { route, results } = flights
    const classic = state.config.launch.nativeD3d12 && word('Recording and benchmarks use Classic. Your choice for Play stays on Native D3D12.')
    const record = () => recordRoute()
    if (route === null && !results.length) {
      return [
        title('Drive the route once.'), classic,
        lead('Record the sections that the benchmark will use.'),
        h('ul.next', null, [
          'Start route recording and go to the first section you want to benchmark. Use a road car to record a driving line.',
          'Press F3 and follow the section for one or two minutes. Press F3 again to stop. You hear a beep each time.',
          'Do the same outside the city, then close the game.',
        ].map(text => h('li', null, text))),
        h('div.buttons', { style: 'margin-top:26px' }, main('Record a route', record, { disabled: busy() }), line('Back to home', () => go('home'))),
      ]
    }
    return [
      title('Benchmark'), classic,
      h('button.profile-card', { type: 'button', onclick: () => go('sets'), disabled: busy() },
        h('span', null, h('small', null, 'Active profile'), h('strong', null, state.config.activeProfile)),
        h('span.change-profile', null, 'Change profile', ' ›')),
      state.config.launch.cardTimes && word('GPU timing adds overhead. Keep this run separate from performance comparisons.'),
      state.config.launch.shadowTrace && word('Shadow tracing is on. This diagnostic run will be excluded from performance comparisons.'),
      state.config.launch.benchComputedShadows && word('Drive and Record use the older shadow processing. Camera tests keep their own settings.'),
      state.config.launch.benchEarlyTextures && word('Drive and Record allow early texture loads over target. Camera tests keep their own settings.'),
      word('Full recorded drive', toggle('Full recorded drive', page.npc, on => { page.npc = on; draw() })),
      page.npc && word('Drive replay · play for five minutes first', toggle('Five-minute warm-up', page.warm, on => { page.warm = on; draw() })),
      word('Night · 11 pm', toggle('Night', page.night, on => { page.night = on; draw() })),
      word('Rain', toggle('Rain', page.rain, on => { page.rain = on; draw() })),
      h('p.note', null, 'New recordings save the starting time and weather when available. Older routes request clear skies at noon. Night and rain override Drive and single camera runs.'),
      lead(page.npc ? 'A separate car follows every section at your recorded speed, including pauses and camera movements. It can pass through traffic. Drive uses a temporary save copy. Leave the controls alone.' : 'Drive uses a temporary save copy and follows the recorded line in live traffic. Leave the controls alone.'),
      h('div.buttons', { style: 'margin:26px 0 18px' }, main('Drive benchmark', () => driveOnce({npc: page.npc, warm: page.npc && page.warm, night: page.night, rain: page.rain}), { disabled: busy() || route === null }), line('Camera benchmark (camera only)', () => flyOnce(alone({ originalShaders: page.original, night: page.night, rain: page.rain })), { disabled: busy() || route === null }), line('Test everything (camera only)', flyAll, { disabled: busy() || route === null }), line(route === null ? 'Record a route' : 'Record a new route', record, { disabled: busy() })),
      h('p.note', null, 'To record a driving line, stop in a car and press F3. Drive forwards, then press F3 again before leaving the car. You can repeat this for another section. Each recording keeps the previous route on disk.'),
      REWRITTEN && state.config.launch.beerMode !== 'standard' && word('Fly with the game’s original shaders, to see what the rewritten ones bring.', toggle('Original shaders', page.original, on => { page.original = on; draw() })),
      h('p.note', null, `Test everything (camera only) makes ${count(steps(state.config.launch, state.values, 0).length, 'flight')} by itself, with one thing changed in each. Leave the PC alone meanwhile. Stop the game from here to end it early.`),
      brought(results),
      results.length > 0 && h('section.part', { key: 'flights' }, h('h2', null, 'Results'),
        h('p.note', null, 'Raw FPS excludes generated frames. Comparisons use completed runs with matching mode, route and lap count. Slowest moments are the slowest hundredth of all frames. A stutter is a frame over a tenth of a second.'),
        h('ul', { style: 'display:grid;gap:10px' }, results.map((flight, i) => {
          const older = results.slice(i + 1).filter(f => comparableFlights(flight, f))
          const baseline = older.find(f => f.about?.set === '01 Reference 6 GB')
          return flown(flight, flightMode(flight) === 'drive' ? baseline : older[0])
        }))),
      h('p.note', { style: 'margin-top:22px' }, 'Camera benchmarks fly two laps and measure the second. Drive benchmarks make one pass per section using physical steering and live traffic. Cinematic Auto Drive is a separate feature.'),
    ]
  },
}
