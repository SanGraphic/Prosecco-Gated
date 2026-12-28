import assert from 'node:assert/strict'
import test from 'node:test'
import { answers, asked, load, started } from './load.mjs'

const core = await load('core.ts')
const runs = await load('run.ts')
const trials = await load('trials.ts')
const { against, flownWith } = await load('screens/benchmark.ts')
const status = more => ({ kind: 'play', active: false, message: '', done: null, total: null, failed: false, cancelled: false, crash: null, ...more })
const settle = () => new Promise(done => setTimeout(done, 20))
const about = { version: '6.2.1', set: 'Default', launch: { beerMode: 'lite', autoDraw: true, cardTimes: false, console: 'series-s' }, trial: null, row: null, originalShaders: true, computedShadows: false, values: {} }

test('a flight starts from the settings in force and ends on its own page', async () => {
  await started(core, { parts: { packages: [], mismatch: null } })
  answers.flights = { route: 1, results: [] }
  await trials.flyOnce(trials.alone({ originalShaders: true }))
  const [, args] = asked.find(([name]) => name === 'start_flight')
  assert.deepEqual([args.record, args.trial.originalShaders], [false, true])
  assert.ok(!asked.some(([name]) => name === 'start_process'))
  runs.hearRun(status({ active: true, message: 'Game running' }))
  runs.hearRun(status({}))
  await settle()
  assert.equal(core.state.place, 'benchmark')
  assert.equal(runs.run.flight, false)
})

test('a flight that could not start says why and is over', async () => {
  await started(core, { parts: { packages: [], mismatch: null } })
  answers.start_flight = () => { throw 'There is no route yet. Record one first.' }
  await trials.flyOnce()
  assert.match(runs.run.problem, /no route/)
  assert.deepEqual([runs.run.stage, runs.run.flight], ['idle', false])
})

test('flights are told apart by what they were flown with', () => {
  assert.equal(flownWith({ when: 1, about }), 'Prosecco 6.2.1, Built-in, BEER Lite, original shaders, automatic draw distance')
  assert.equal(flownWith({ when: 1, about: null }), '')
  // Runs kept from 6.5.0 may have been flown with the ray grid that is gone since.
  assert.equal(flownWith({ when: 1, about: { ...about, launch: { ...about.launch, halfRays: true } } }), 'Prosecco 6.2.1, Built-in, BEER Lite, original shaders, automatic draw distance, half-size ray grid')
  assert.equal(against(30, undefined), '')
  assert.equal(against(30, 27.9), '+2.1')
  assert.equal(against(27.9, 30), '−2.1')
  assert.equal(against(30, 30.01), 'the same')
})

test('a row changes one thing at a time and begins and ends with the settings in force', () => {
  const launch = { beerMode: 'lite', autoDraw: true }
  const row = trials.steps(launch, { frame_generation: '2x', upscaler_mode: 'performance' }, 5)
  assert.deepEqual(row.map(s => s.name), ['Your settings', 'BEER instead of BEER Lite', 'No automatic draw distance', 'Old shadow maps', 'Early textures even when memory is full', 'No frame generation', 'DLSS Balanced', 'Your settings again'])
  const differs = s => Object.keys(s.launch).length + Object.keys(s.changes).length + s.originalShaders + s.computedShadows + s.earlyTextures
  assert.deepEqual(row.map(differs), [0, 1, 1, 1, 1, 1, 1, 0])
  assert.ok(row.every(s => s.row === 5))
  const plain = trials.steps({ beerMode: 'standard', autoDraw: false }, { upscaler: 'fsr' }, 5)
  assert.deepEqual(plain.map(s => s.name), ['Your settings', 'Automatic draw distance', 'Old shadow maps', 'Early textures even when memory is full', 'Your settings again'])
})

test('a row flies on by itself until the last, and a stop ends it', async () => {
  const played = async (result = { stretches: [] }) => {
    const [, { trial }] = asked.filter(([name]) => name === 'start_flight').at(-1)
    answers.flights = { route: 1, results: [{ when: 1, about: { trial: trial.name, row: trial.row }, ...result }] }
    runs.hearRun(status({ active: true, message: 'Game running' }))
    runs.hearRun(status({}))
    await settle()
  }
  const flown = () => asked.filter(([name]) => name === 'start_flight').map(([, { trial }]) => trial.name)
  const ready = () => started(core, { parts: { packages: [], mismatch: null }, place: 'home' })
  await ready()
  await trials.flyAll()
  for (let i = 0; i < 5; i++) await played()
  assert.deepEqual(flown(), ['Your settings', 'Automatic draw distance', 'Old shadow maps', 'Early textures even when memory is full', 'DLSS Balanced', 'Your settings again'])
  assert.equal(core.state.config.launch.autoDraw, undefined)
  await played()
  assert.deepEqual([flown().length, trials.flying(), core.state.place], [6, false, 'benchmark'])
  await ready()
  await trials.flyAll()
  await played()
  runs.hearRun(status({ cancelled: true }))
  await settle()
  assert.deepEqual([flown().length, trials.flying()], [2, false])
  await ready()
  await trials.flyAll()
  await played()
  assert.deepEqual([flown().length, trials.flying()], [2, true])
  runs.hearRun(status({ cancelled: true }))
  await settle()
  await ready()
  await trials.flyAll()
  await played({ error: 'the save did not load' })
  assert.deepEqual([flown().length, trials.flying(), core.state.place], [1, false, 'benchmark'])
})

test('a difference counts only beyond what the settings differ from themselves', () => {
  const flight = (when, trial, fps) => ({ when, about: { ...about, trial, row: 1 }, stretches: [{ name: 'Downtown', fps }] })
  const got = trials.verdicts([flight(4, 'Your settings again', 26), flight(3, 'b', 26.9), flight(2, 'a', 22), flight(1, 'Your settings', 25), { when: 5, about: null, error: 'x' }])
  assert.deepEqual(got.map(v => [v.name, v.clear, v.more.toFixed(1)]), [['a', true, '-3.5'], ['b', true, '1.4']])
  assert.equal(trials.verdicts([flight(1, 'Your settings', 25), flight(2, 'a', 25.5)])[0].clear, false)
  assert.deepEqual(trials.verdicts([flight(2, 'a', 25)]), [])
})

test('drive and route recording send distinct native requests and a stopped run returns to results', async () => {
  await started(core, { parts: { packages: [], mismatch: null } })
  answers.flights = { route: 1, results: [] }
  await trials.driveOnce()
  assert.equal(trials.flightStatus.mode, 'drive')
  runs.hearRun(status({ active: true, message: 'Game running' }))
  runs.hearRun(status({ cancelled: true }))
  await settle()
  assert.equal(core.state.place, 'benchmark')
  assert.equal(trials.flightStatus.mode, undefined)
  await trials.recordRoute()
  runs.hearRun(status({ cancelled: true }))
  await settle()
  const starts = asked.filter(([name]) => name === 'start_flight')
  assert.deepEqual(starts.map(([, request]) => [request.record, request.trial.drive]), [
    [false, true], [true, undefined],
  ])
})

test('comparison requires complete compatible runs and proves route identity', () => {
  const camera = { when: 1, about, mode: 'fly', routeId: 'route-1', laps: 2, stretches: [{ name: 'City', fps: 29 }] }
  assert.equal(trials.comparableFlights(camera, { ...camera, when: 2 }), true)
  for (const changes of [
    { routeId: 'route-2' }, { routeId: undefined }, { laps: 1 },
    { mode: 'drive' }, { mode: 'record' }, { partial: true }, { error: 'stopped' },
  ]) {
    assert.equal(trials.comparableFlights(camera, { ...camera, ...changes }), false)
  }
  const checked = { ...camera, stretches: [{name: 'City', fps: 27, conditionsMatch: true, requestedMinute: 720, requestedWeather: 1}] }
  assert.equal(trials.comparableFlights(checked, camera), false)
  assert.equal(trials.comparableFlights(checked, checked), true)
  for (const changed of [{conditionsMatch: false}, {requestedWeather: 2}, {requestedMinute: 900}]) {
    const other = {...checked, stretches:[{...checked.stretches[0],...changed}]}
    assert.equal(trials.comparableFlights(checked,other),false)
    assert.equal(trials.comparableFlights(other,checked),false)
  }
  for(const flag of ['warm','night','rain','npc','shortPair','fullOutsideReplay','fullDriveReplay']){
    const variant = {...camera,about:{...about,[flag]:true}}
    assert.equal(trials.comparableFlights(camera,variant),false)
    assert.equal(trials.comparableFlights(variant,{...variant,when:2}),true)
  }
  const replay = { ...camera, mode: 'drive', laps: 1, about: { ...about, npc: true, spectator: true, fullOutsideReplay: true } }
  const capped = { ...replay, about: { ...about, npc: true, spectator: true, shortPair: true } }
  const full = { ...replay, about: { ...about, npc: true, spectator: true, fullDriveReplay: true } }
  assert.equal(trials.comparableFlights(full, replay), false)
  assert.equal(trials.comparableFlights(full, capped), false)
  assert.equal(trials.comparableFlights(full, { ...full, when: 2 }), true)
  assert.equal(trials.comparableFlights(replay, capped), false)
  assert.equal(trials.comparableFlights(replay, { ...replay, when: 2 }), true)
  const baseline = { ...camera, about: { ...about, trial: 'Your settings' } }
  const changed = { ...camera, about: { ...about, trial: 'Changed' } }
  assert.equal(trials.verdicts([baseline, changed]).length, 1)
  assert.deepEqual(trials.verdicts([{ ...baseline, partial: true }, changed]), [])
  assert.deepEqual(trials.verdicts([baseline, { ...changed, routeId: 'route-2' }]), [])
})
