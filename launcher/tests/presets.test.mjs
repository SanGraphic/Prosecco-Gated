import assert from 'node:assert/strict'
import test from 'node:test'
import { answers, load, started } from './load.mjs'

const core = await load('core.ts')
const presets = await load('presets.ts')
const definition = (key, ...choices) => ({ key, choices, label: key, description: '', defaultDetail: null, advanced: true, launchOnly: false })
const definitions = [definition('bvh_quality', 'low', 'ultra'), definition('mirror_quality', 'high'), definition('water_quality', 'high'), definition('pom_quality', 'low')]
const by = id => [...presets.CONSOLES, ...presets.LOOKS].find(p => p.id === id)
const start = async (values = {}, launch = {}) => {
  await started(core, { hw: { gpu: 'RTX 4050', arch: 'ada', vendorId: 0x10de, vramBytes: 1 }, values })
  core.state.boot.definitions = definitions
  Object.assign(core.state.config.launch, launch)
}

test('PS5 Pro is Series X with more detail, and only sets what the engine takes', async () => {
  await start()
  assert.equal(presets.consoleNow(), 'series-s')
  await presets.usePreset(by('ps5-pro'))
  assert.equal(core.state.config.launch.console, 'series-x')
  assert.deepEqual(core.state.values, { bvh_quality: 'ultra', mirror_quality: 'high', water_quality: 'high', ray_reconstruction: 'on', reflex: 'boost' })
  assert.equal(presets.consoleNow(), 'ps5-pro')
})

test('leaving PS5 Pro takes its detail along, and leaves what was changed by hand', async () => {
  await start({ bvh_quality: 'ultra', mirror_quality: 'high', water_quality: 'low', texture_detail: 'full', ray_reconstruction: 'on', reflex: 'boost' }, { console: 'series-x', beerMode: 'lite' })
  assert.equal(presets.consoleNow(), 'ps5-pro')
  await presets.usePreset(by('series-s'))
  // The BEER reflections still need Ray Reconstruction.
  assert.deepEqual(core.state.values, { water_quality: 'low', texture_detail: 'full', ray_reconstruction: 'on' })
  assert.equal(core.state.config.launch.console, 'series-s')
})

test('a preset is on when all of it is, and Undo puts back what was there', async () => {
  await start({ texture_detail: '2 levels down', frame_generation: '2x' })
  await presets.usePreset(by('performance'))
  assert.equal(presets.lookNow().id, 'performance')
  assert.equal(core.state.values.frame_generation, '2x')
  core.state.notice.act[1]()
  await new Promise(done => setTimeout(done, 20))
  assert.deepEqual(core.state.values, { texture_detail: '2 levels down', frame_generation: '2x' })
  assert.equal(presets.lookNow(), undefined)
})

test('a preset leaves the engine to the card, and anything left on beside it is not that preset', async () => {
  await start({ bvh_quality: 'ultra' }, { cardBudget: 3000 })
  const one = (id, settings) => ({ id, settings, console: 'series-s', resolution: '1920x1080', beerMode: 'lite', streamBudget: 2560 })
  core.state.fit = { picks: [one('smoother', {}), one('recommended', { upscaler_mode: 'balanced', pom_quality: 'low', frame_generation: '2x' }), one('sharper', {})] }
  Object.assign(core.state.boot.defaultLaunch, { cardBudget: null })
  await presets.usePreset(by('quality'))
  assert.equal(core.state.values.bvh_quality, undefined)
  assert.equal(core.state.values.pom_quality, 'low')
  assert.equal(core.state.values.upscaler_mode, 'quality')
  // Frame generation and reflections stay as they are.
  assert.equal(core.state.values.frame_generation, undefined)
  assert.deepEqual([core.state.config.launch.cardBudget, core.state.config.launch.streamBudget, core.state.config.launch.beerMode], [null, 2560, 'standard'])
  assert.equal(presets.lookNow().id, 'quality')
  await core.change({ values: { bvh_quality: 'ultra' } })
  assert.equal(presets.lookNow(), undefined)
})

test('a preset uses the upscaler of the card', async () => {
  for (const [vendorId, upscaler] of [[0x10de, 'dlss'], [0x1002, 'fsr'], [0x8086, 'xess']]) {
    await started(core, { hw: { gpu: 'A card', arch: 'unknown', vendorId, vramBytes: 1 } })
    assert.equal(by('balanced').set().values.upscaler, upscaler)
  }
})

test('each preset is weighed with everything else that is set', async () => {
  await start({ hdr: 'on' })
  const seen = []
  answers.how_full = ({ config, values }) => { seen.push([config.launch.console, values]); return { needsGb: 5, verdict: 'over', vramGb: 6 } }
  await presets.weigh()
  assert.equal(seen.length, 7)
  assert.ok(seen.every(([, values]) => values.hdr === 'on' && !Object.values(values).includes('default')))
  assert.equal(presets.asks['max-fps'].needsGb, 5)
})
