import assert from 'node:assert/strict'
import test from 'node:test'
import { asked, answers, load, started } from './load.mjs'

const core = await load('core.ts')
const fits = await load('fits.ts')
const list = await load('settings/list.ts')

const pick = (id, settings, more = {}) => ({ id, settings, console: 'series-s', resolution: '1920x1080', beerMode: 'lite', streamBudget: 256, standing: 'tuned', needsGb: 5, verdict: 'tight', ...more })
const fit = { picks: [pick('smoother', { texture_detail: '2 levels down', draw_scale: '60%' }), pick('recommended', { texture_detail: '1 level down' }), pick('sharper', { upscaler_mode: 'quality' }, { beerMode: 'beer', streamBudget: null })] }

test('a pick clears what only the other picks set, and says all it is made of', async () => {
  await started(core, { fit, values: { draw_scale: '60%', upscaler_mode: 'quality', gamma: '2.4' } })
  assert.equal(fits.isPick(fit.picks[1], fit), false)
  assert.equal(await fits.usePick(fit.picks[1]), true)
  const sent = asked.find(([name]) => name === 'save_settings')[1].changes
  assert.deepEqual(sent, { texture_detail: '1 level down', draw_scale: 'default', upscaler_mode: 'default' })
  assert.deepEqual(core.state.values, { texture_detail: '1 level down', gamma: '2.4' })
  assert.equal(core.state.config.launch.beerMode, 'lite')
  assert.equal(core.state.config.launch.streamBudget, 256)
  assert.equal(fits.isPick(fit.picks[1], fit), true)
  assert.equal(fits.isPick(fit.picks[2], fit), false)
})

test('undo brings back values, start options and the set', async () => {
  await started(core, { fit, values: { draw_scale: '60%' } })
  await fits.usePick(fit.picks[2])
  assert.equal(core.state.config.activeProfile, 'Everyday')
  const [says, undo] = core.state.notice.act
  assert.equal(says, 'Undo')
  undo()
  await new Promise(done => setTimeout(done, 20))
  await core.written()
  assert.deepEqual(core.state.values, { draw_scale: '60%' })
  assert.equal(core.state.config.launch.beerMode, 'standard')
  assert.equal(core.state.config.activeProfile, 'Default')
})

test('the first change starts a set of their own, next to the ones that are there', async () => {
  await started(core)
  core.state.config.profiles = { everyday: {} }
  await core.change({ values: { hdr: 'on' } })
  assert.equal(core.state.config.activeProfile, 'Everyday 2')
})

test('a change that cannot be written is not shown as if it was', async () => {
  await started(core)
  answers.save_settings = () => { throw 'The disk is full' }
  answers.load_settings = { hdr: 'off' }
  assert.equal(await core.change({ values: { hdr: 'on' } }), false)
  assert.equal(core.state.notice.text, 'The disk is full.')
  assert.equal(core.state.notice.bad, true)
  assert.deepEqual(core.state.values, { hdr: 'off' })
})

test('no trial, test or dead setting is on any page', () => {
  const shown = [...list.TABS.flatMap(t => t.groups), ...list.CONTROLLER].flatMap(g => g.keys)
  assert.equal(new Set(shown).size, shown.length, 'each setting is there once')
  for (const key of shown) {
    assert.ok(!list.LEFT_OUT.has(key), key)
    // The explicit 6.5 shadow diagnostic is the only exposed trace.
    assert.ok(key === 'shadowTrace' || !/^trial|trace|perf6/i.test(key), key)
  }
})

test('neural rendering is off until asked for, and says why it would not run', async () => {
  const boot = { definitions: [{ key: 'neural_rendering', choices: ['off', 'on'], defaultDetail: 'off', advanced: false }, { key: 'neural_rendering_scale', choices: ['100%', '75%', '50%', '25%'], defaultDetail: '100%', advanced: false }], defaultLaunch: {}, singleKeyActions: [] }
  await started(core, { boot, hw: { vendorId: 0x10de, arch: 'ada' } })
  core.state.values = {}
  Object.assign(core.state.config.launch, { useMfgUnlocker: true, dlssInt8: 'off' })
  assert.equal(list.kindOf('neural_rendering'), 'switch')
  assert.equal(list.changed('neural_rendering'), false)
  assert.equal(list.idle('neural_rendering'), undefined)
  assert.match(list.idle('neural_rendering_scale'), /Neural Rendering first/)
  assert.deepEqual(list.optionsOf('neural_rendering_scale').map(o => o.label), ['100%', '75%', '50%', '25%'])
  core.state.values = { neural_rendering: 'on', frame_generation: '2x' }
  assert.equal(list.idle('neural_rendering'), undefined)
  core.state.values.frame_generation = '3x'
  assert.match(list.idle('neural_rendering'), /Paused/)
  core.state.values.upscaler = 'off'
  assert.match(list.idle('neural_rendering'), /Upscaling/)
  core.state.hw = { vendorId: 0x1002, arch: '' }
  assert.match(list.idle('neural_rendering'), /RTX/)
})

test('the frame limit is the game’s own until someone sets it', async () => {
  await started(core, { boot: { definitions: [{ key: 'frame_rate', choices: ['30', '60'], defaultDetail: '60', advanced: false }], defaultLaunch: {}, singleKeyActions: [] } })
  assert.equal(list.sayValue('frame_rate', 'default'), 'Auto')
})

test('settings have the names and values people know from other launchers, and say what they do', async () => {
  await started(core, { boot: { definitions: [{ key: 'texture_detail', choices: ['full', '1 level down', '2 levels down'], defaultDetail: 'full', advanced: false }, { key: 'upscaler_mode', choices: ['native', 'quality', 'balanced', 'performance'], defaultDetail: null, advanced: false }], defaultLaunch: { resolution: 'default' }, singleKeyActions: [] } })
  assert.deepEqual(['texture_detail', 'draw_scale', 'crowd_density', 'upscaler_mode'].map(list.nameOf), ['Texture quality', 'Draw distance', 'Crowd density', 'Upscaling mode'])
  assert.deepEqual(list.optionsOf('texture_detail').map(o => o.label), ['Full', 'Half', 'Quarter'])
  core.state.config.launch.resolution = '1920x1080'
  assert.equal(list.optionsOf('upscaler_mode').find(o => o.value === 'quality').label, 'Quality, 1280 × 720')
  for (const key of [...list.TABS.flatMap(t => t.groups), ...list.CONTROLLER].flatMap(g => g.keys)) assert.ok(list.aboutOf(key), `${key} says what it does`)
})
