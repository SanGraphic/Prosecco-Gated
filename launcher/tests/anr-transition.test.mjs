import assert from 'node:assert/strict'
import test from 'node:test'
import { answers, asked, load, started } from './load.mjs'

const core = await load('core.ts')
const runs = await load('run.ts')
const { sets } = await load('screens/sets.ts')
const applied = { frame_generator: 'dlss', frame_generation: '2x' }
const status = { kind: 'play', active: false, failed: false, cancelled: false, message: '' }
const removals = () => asked.filter(([name]) => name === 'uninstall_anr')
const setup = async (values, trial = true) => {
  await started(core, { values })
  Object.assign(core.state.config.launch, { anrTrial: trial, useMfgUnlocker: false })
  core.state.config.activeProfile = 'Current'
  core.state.parts = { packages: [], anrTrial: 'apex', anr: 'missing' }
  answers.runtime_status = () => core.state.parts
  answers.uninstall_anr = () => { core.state.parts.anrTrial = 'missing' }
}

test('after Play, only a saved change away from the applied ANR frame generation retires it', async () => {
  for (const [before, after, trial, retires] of [
    [applied, { ...applied, frame_generator: 'xess' }, true, true],
    [applied, { ...applied, frame_generation: 'off' }, true, true],
    [applied, { ...applied, upscaler: 'xess' }, true, false],
    [applied, { frame_generation: '2x' }, true, false],
    [{ frame_generation: '2x' }, { frame_generation: 'off' }, true, false],
    [applied, { ...applied, frame_generation: 'off' }, false, false],
  ]) {
    await setup(before, trial)
    await runs.play()
    answers.load_settings = () => after
    runs.hearRun(status)
    await new Promise(done => setImmediate(done))
    assert.equal(core.state.config.launch.anrTrial, trial && !retires)
    assert.deepEqual(removals(), retires ? [['uninstall_anr', { larpExe: 'e', confirmed: true, trial: true }]] : [])
    assert.deepEqual(core.state.values, after)
  }
})

function find(node, label) {
  if (Array.isArray(node)) return node.map(kid => find(kid, label)).find(Boolean)
  if (!node || typeof node !== 'object') return undefined
  if (node.props['aria-label'] === label) return node
  return find(node.kids, label)
}

test('loading a regular profile retires the former trial only after the profile is applied', async () => {
  await setup(applied)
  core.state.config.profiles.Regular = { launch: { anrTrial: false }, settings: applied }
  answers.edit_profile = () => { throw new Error('profile-busy') }
  await find(sets.draw(), 'Load Regular').props.onclick()
  assert.equal(core.state.config.launch.anrTrial, true)
  assert.equal(removals().length, 0)
  answers.edit_profile = ({ config }) => [{
    ...config, activeProfile: 'Regular', launch: { ...config.launch, anrTrial: false },
  }, applied]
  await find(sets.draw(), 'Load Regular').props.onclick()
  assert.equal(core.state.config.activeProfile, 'Regular')
  assert.deepEqual(core.state.values, applied)
  assert.equal(removals().length, 1)
})
