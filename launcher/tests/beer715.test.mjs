import assert from 'node:assert/strict'
import test from 'node:test'
import { load, started } from './load.mjs'

const core = await load('core.ts')
const list = await load('settings/list.ts')
const parts = await load('parts.ts')

test('v716 reflection choices agree with runtime requirements and preserve Standard', async () => {
  await started(core, { hw: { gpu: 'NVIDIA GeForce RTX 4050' } })
  const { hw, config } = core.state
  const modes = list.optionsOf('beerMode').map(o => o.value)
  for (const mode of ['standard','performance','adaptive','lite','beer','plus','reblur','reblur_rr']) {
    assert.ok(modes.includes(mode))
    config.launch.beerMode = mode
    assert.match(list.aboutOf('beerMode'), /Play.*F10/)
    if (mode === 'standard') {
      assert.equal(list.reflectionOverride('ray_reconstruction'), undefined)
      continue
    }
    const perf = mode === 'performance' || mode === 'reblur'
    const needed = parts.needed(hw, config, { ray_reconstruction: perf ? 'on' : 'off' })
    assert.equal(needed.has('dlss'), true)
    assert.equal(needed.has('dlss-rr'), !perf)
    assert.equal(list.reflectionOverride('ray_reconstruction'), perf ? 'off' : 'on')
    assert.equal(list.reflectionOverride('reflection_quality'), perf ? 'high' : mode === 'lite' ? 'medium' : 'ultra')
  }
})
