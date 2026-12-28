// RTX 20 and 30 have no DLSS frame generation of their own: it takes MFG Unlocker or DLSS INT8.
import test from 'node:test'
import assert from 'node:assert/strict'
import { answers, load, started, LAUNCH } from './load.mjs'

const core = await load('core.ts')
const { set } = await load('settings/rows.ts')
const list = await load('settings/list.ts')
const boot = { defaultLaunch: { ...LAUNCH, xeMfg: false }, definitions: [
  { key: 'frame_generation', choices: ['off', '2x', '3x', '4x'], defaultDetail: 'off' },
  { key: 'frame_generator', choices: ['dlss', 'fsr', 'xess'] },
] }
const older = [{ vendorId: 0x10de, arch: 'turing', gpu: 'NVIDIA GeForce RTX 2060' }, { vendorId: 0x10de, arch: 'ampere', gpu: 'NVIDIA GeForce RTX 3070' }]
const rtx40 = { vendorId: 0x10de, arch: 'ada', gpu: 'NVIDIA GeForce RTX 4050 Laptop GPU' }
const begin = async (hw, values = {}, launch = {}) => {
  await started(core, { hw, boot, values, parts: { packages: [], mismatch: null } })
  Object.assign(core.state.config.launch, { xeMfg: false, ...launch })
}
const offered = () => list.optionsOf('frame_generator').map(o => o.value)

test('RTX 20 and 30 are not offered the DLSS that cannot run there', async () => {
  for (const hw of older) for (const times of ['off', '2x', '4x']) {
    await begin(hw, { frame_generation: times, frame_generator: 'fsr' })
    assert.ok(!offered().includes('dlss'), `${hw.gpu} ${times}`)
    for (const other of ['mfg', 'fsr', 'xess']) assert.ok(offered().includes(other), other)
  }
  await begin(rtx40, { frame_generation: '2x' })
  assert.ok(offered().includes('dlss') && offered().includes('mfg'))
})

test('a saved DLSS shows as the MFG Unlocker it runs with, also while frame generation is off', async () => {
  for (const hw of older) for (const values of [{ frame_generation: '2x' }, { frame_generation: 'off' }, { frame_generation: 'off', neural_rendering: 'on' }]) {
    await begin(hw, { ...values, frame_generator: 'dlss' })
    assert.equal(list.chosen('frame_generator'), 'mfg')
    assert.ok(!offered().includes('dlss'))
  }
})

test('DLSS saved without either add-on stays visible and says what to pick instead', async () => {
  await begin(older[0], { frame_generation: '4x', frame_generator: 'dlss' }, { useMfgUnlocker: false })
  assert.equal(list.chosen('frame_generator'), 'dlss')
  assert.ok(offered().includes('dlss'))
  for (const part of ['cannot run', 'DLSS + MFG Unlocker', 'FSR']) assert.ok(list.aboutOf('frame_generator').includes(part), part)
  await begin(rtx40, { frame_generation: '2x', frame_generator: 'dlss' }, { useMfgUnlocker: false })
  assert.doesNotMatch(list.aboutOf('frame_generator'), /cannot run/)
})

test('with DLSS INT8 the plain choice works, and picking it leaves MFG Unlocker as it was', async () => {
  for (const useMfgUnlocker of [true, false]) {
    await begin(older[0], { frame_generation: '2x', frame_generator: 'fsr' }, { dlssInt8: 'm-int8', useMfgUnlocker })
    assert.ok(offered().includes('dlss'))
    await set('frame_generator', 'dlss')
    assert.equal(core.state.values.frame_generator, 'dlss')
    assert.equal(core.state.config.launch.useMfgUnlocker, useMfgUnlocker)
    assert.doesNotMatch(list.aboutOf('frame_generator'), /cannot run/)
  }
})

test('on RTX 40 plain DLSS still switches the plugin off', async () => {
  await begin(rtx40, { frame_generation: '3x', frame_generator: 'dlss' })
  await set('frame_generator', 'dlss')
  assert.equal(core.state.config.launch.useMfgUnlocker, false)
  assert.equal(core.state.values.frame_generation, '2x')
})

test('Home offers a way out when the saved DLSS cannot run', async () => {
  const { home } = await load('screens/home.ts')
  const says = () => JSON.stringify(home.draw())
  for (const hw of older) {
    await begin(hw, { frame_generation: '2x', frame_generator: 'dlss' }, { useMfgUnlocker: false })
    assert.match(says(), /DLSS frame generation cannot run on this card without MFG Unlocker/)
  }
  for (const [hw, values, launch] of [
    [older[0], { frame_generation: '2x', frame_generator: 'dlss' }, {}],
    [older[0], { frame_generation: 'off', frame_generator: 'dlss' }, { useMfgUnlocker: false }],
    [older[0], { frame_generation: '2x', frame_generator: 'fsr' }, { useMfgUnlocker: false }],
    // Auto uses FSR by itself.
    [older[0], { frame_generation: '2x' }, { useMfgUnlocker: false }],
    [older[0], { frame_generation: '2x', frame_generator: 'dlss' }, { useMfgUnlocker: false, dlssInt8: 'm-int8' }],
    [rtx40, { frame_generation: '2x', frame_generator: 'dlss' }, { useMfgUnlocker: false }],
  ]) {
    await begin(hw, values, launch)
    assert.doesNotMatch(says(), /cannot run on this card/)
  }
})

test('both ways out work, and MFG Unlocker is still asked about first', async () => {
  const { home } = await load('screens/home.ts')
  const all = tree => Array.isArray(tree) ? tree.flatMap(all) : tree && typeof tree === 'object' ? [tree, ...all(tree.kids ?? [])] : []
  const press = label => all(home.draw()).find(t => t.tag === 'button' && t.kids.includes(label)).props.onclick()
  const stuck = () => begin(older[0], { frame_generation: '4x', frame_generator: 'dlss' }, { useMfgUnlocker: false })
  await stuck()
  await press('Use FSR')
  assert.deepEqual([core.state.values.frame_generator, core.state.values.frame_generation, core.state.config.launch.useMfgUnlocker], ['fsr', '2x', false])
  for (const yes of [false, true]) {
    await stuck()
    answers.runtime_status = { packages: [], mismatch: null }
    const pressed = press('Use MFG Unlocker')
    for (let i = 0; i < 200 && !core.state.question; i++) await new Promise(r => setTimeout(r, 5))
    assert.match(JSON.stringify(core.state.question), /MFG Unlocker at 4x/)
    core.state.question.answer(yes)
    await pressed
    assert.equal(core.state.config.launch.useMfgUnlocker, yes)
    assert.equal(list.dlssStuck(), !yes)
  }
})
