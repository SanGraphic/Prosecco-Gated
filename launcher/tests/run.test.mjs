import assert from 'node:assert/strict'
import test from 'node:test'
import { asked, answers, load, started } from './load.mjs'

const core = await load('core.ts')
const runs = await load('run.ts')
const parts = await load('parts.ts')
const status = more => ({ kind: 'play', active: false, message: '', done: null, total: null, failed: false, cancelled: false, crash: null, ...more })
const settle = () => new Promise(done => setTimeout(done, 20))
const part = (id, state) => ({ id, title: id, detail: '', folder: '', status: state, missing: [], mismatched: [] })

test('what the settings need is fetched first, then the game starts', async () => {
  await started(core, { hw: { gpu: 'RTX 4050', arch: 'ada', vendorId: 0x10de, vramBytes: 1 }, parts: { packages: [part('agility', 'Verified'), part('dlss', 'Missing'), part('fsr', 'Missing')], mismatch: null } })
  answers.install_runtimes = ({ id }) => [part('agility', 'Verified'), part(id, 'Verified'), part('fsr', 'Missing')]
  await runs.play()
  assert.deepEqual(asked.filter(([name]) => /install|start/.test(name)).map(([name, args]) => args.id ?? args.kind), ['dlss', 'play'])
  assert.equal(runs.run.stage, 'starting')
  runs.hearRun(status({ active: true, message: 'Game running' }))
  assert.equal(runs.run.stage, 'playing')
  runs.hearRun(status({}))
  await settle()
  assert.equal(runs.run.stage, 'idle')
  assert.equal(runs.ended.crash, undefined)
})

test('a crash keeps its cause and the mods that may be behind it', async () => {
  await started(core)
  answers.mod_suspects = [{ id: 'x', name: 'X', sure: true }]
  runs.hearRun(status({ failed: true, message: 'm', crash: { id: 'gpu', faultingModule: 'x.dll' } }))
  await settle()
  assert.equal(runs.ended.crash.crash.id, 'gpu')
  assert.equal(runs.ended.suspects[0].name, 'X')
  runs.clearEnd()
})

test('a drive without BEER says so afterwards, until the next one', async () => {
  await started(core, { parts: { packages: [], mismatch: null } })
  runs.hearRun(status({ active: true, message: 'Game running', withoutBeer: 'BEER requires DLSS RR and the retail settings hook' }))
  runs.hearRun(status({}))
  await settle()
  assert.match(runs.run.withoutBeer, /DLSS RR/)
  assert.equal(runs.ended.crash, undefined)
  await runs.play()
  assert.equal(runs.run.withoutBeer, undefined)
  runs.hearRun(status({}))
  await settle()
})

test('BEER brings Ray Reconstruction along, whatever the settings say', () => {
  const config = beerMode => ({ launch: { dlssInt8: 'off', useMfgUnlocker: true, mfgUnlocker: '', beerMode } })
  const at = (vendorId, beerMode, values = {}) => [...parts.needed({ vendorId, arch: 'ada' }, config(beerMode), values)].sort()
  // A tester's settings on 2026-12-24: BEER on, Ray Reconstruction not.
  const values = { upscaler: 'dlss', frame_generation: '2x', frame_generator: 'dlss' }
  for (const mode of ['lite', 'beer', 'plus']) assert.deepEqual(at(0x10de, mode, values), ['agility', 'dlss', 'dlss-rr', 'sdl', 'streamline'])
  assert.ok(at(0x10de, 'lite', { upscaler: 'fsr', ray_reconstruction: 'off' }).includes('dlss-rr'))
  assert.ok(!at(0x10de, 'standard', values).includes('dlss-rr'))
  assert.ok(!at(0x1002, 'lite').includes('dlss-rr'))
})

test('stopping it yourself is not a crash', async () => {
  await started(core)
  runs.hearRun(status({ failed: true, cancelled: true }))
  await settle()
  assert.equal(runs.ended.crash, undefined)
})

test('preparing starts the game afterwards only when it was asked for and went well', async () => {
  await started(core, { parts: { packages: [], mismatch: null } })
  await runs.prepare(true)
  runs.hearRun(status({ kind: 'shaders', cancelled: true }))
  await settle()
  assert.equal(runs.run.paused, true)
  assert.equal(asked.filter(([name, args]) => name === 'start_process' && args.kind === 'play').length, 0)
  await runs.prepare(true)
  runs.hearRun(status({ kind: 'shaders' }))
  await settle()
  assert.equal(asked.filter(([name, args]) => name === 'start_process' && args.kind === 'play').length, 1)
  runs.hearRun(status({}))
  await settle()
})

test('the time left waits until there is something to go by', () => {
  Object.assign(runs.run, { done: 100, total: 1100, since: { at: 1000, done: 0 } })
  assert.equal(runs.secondsLeft(11_000), undefined)
  assert.equal(runs.secondsLeft(51_000), 500)
})

test('only what the card and the settings use has to be there', () => {
  const config = { launch: { dlssInt8: 'off', useMfgUnlocker: true, mfgUnlocker: '' } }
  const at = (hw, values) => [...parts.needed(hw, config, values)].sort()
  assert.deepEqual(at({ vendorId: 0x1002, arch: '' }, {}), ['agility', 'fsr', 'sdl'])
  assert.deepEqual(at({ vendorId: 0x10de, arch: 'ada' }, { frame_generation: '2x' }), ['agility', 'dlss', 'sdl', 'streamline'])
  assert.ok(at({ vendorId: 0x10de, arch: 'ada' }, { frame_generation: '3x' }).includes('mfg'))
  const neural = arch => at({ vendorId: 0x10de, arch }, { neural_rendering: 'on' }).filter(id => id.startsWith('dlss-nr'))
  assert.deepEqual(['blackwell', 'ada'].map(neural), [['dlss-nr'], ['dlss-nr-compat']])
})

test('a row of downloads can be stopped, and is not a fault', async () => {
  await started(core, { parts: { packages: [part('agility', 'Missing'), part('sdl', 'Missing')], mismatch: null } })
  let cut
  answers.begin_runtime_batch = 7
  answers.install_runtimes = () => new Promise((_, fail) => { cut = fail })
  answers.cancel_runtime_batch = () => { cut('Runtime installation canceled') }
  answers.runtime_status = { packages: [part('agility', 'Missing'), part('sdl', 'Missing')], mismatch: null }
  const all = runs.install(runs.missingParts())
  await settle()
  assert.equal(runs.run.part.id, 'agility')
  await runs.stopFetching()
  await all
  assert.equal(runs.run.stage, 'idle')
  assert.equal(core.state.notice, undefined)
  assert.deepEqual(asked.filter(([name]) => /runtime/.test(name)).map(([name, args]) => [name, args.batch ?? args.id]).slice(0, 3), [['begin_runtime_batch', undefined], ['install_runtimes', 7], ['cancel_runtime_batch', 7]])
})

test('the log keeps the newest lines and finds them again', async () => {
  await started(core)
  const { log, record, picked, asText, clearLog } = await load('log.ts')
  clearLog()
  record([{ source: 'game', text: 'Loaded', category: 'game', level: 'info' }, { source: 'launcher', text: 'Low memory', category: 'launcher', level: 'warn' }])
  assert.deepEqual(picked('problems', '').map(l => l.text), ['Low memory'])
  assert.deepEqual(picked('all', ' LOADED ').map(l => l.text), ['Loaded'])
  assert.match(asText(picked('game', '')), /^\[\d\d:\d\d:\d\d\] \[game\] Loaded\n$/)
  record(Array.from({ length: 9000 }, (_, i) => ({ source: 'game', text: String(i), category: 'game', level: 'info' })))
  assert.equal(log.lines.length, 8000)
  assert.equal(log.lines.at(-1).text, '8999')
})
