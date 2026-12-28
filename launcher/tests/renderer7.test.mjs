import test from 'node:test'
import assert from 'node:assert/strict'
import { answers, asked, load, started } from './load.mjs'

const core = await load('core.ts')
const { home } = await load('screens/home.ts')
const { updates } = await load('screens/updates.ts')
const { ready } = await load('screens/first.ts')
const nodes = el => Array.isArray(el) ? el.flatMap(nodes) :
  !el || typeof el !== 'object' ? [] : [el, ...el.kids.flatMap(nodes)]
const button = (tree, label) => nodes(tree).find(el => el.tag === 'button' &&
  nodes(el).some(child => child.kids.includes(label)))
const choose = label => button(home.draw(), label).props.onclick()

test('the Mods summary recognises unpacked ViceHook plugins without claiming they loaded', async () => {
  const { mods } = await load('screens/mods.ts')
  await started(core)
  answers.ready_mods = { installed: [], mods: [], problems: [] }
  answers.installed_mods = []
  answers.list_mods = { mods: [], folders: [], warnings: [], noMods: false,
    vise: { enabled: true, canToggle: true, plugins: [{ name: 'Kerosene.asi', enabled: true }], scripts: [] } }
  try {
    mods.enter()
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(mods.plate(), 'Mod files detected')
    assert.match(JSON.stringify(mods.draw()), /Kerosene\.asi/)
    core.state.config.launch.disableNativeMods = true
    assert.equal(mods.plate(), 'Mods are off')
  } finally {
    core.state.config.launch.disableNativeMods = false
    for (const key of ['ready_mods','installed_mods','list_mods']) delete answers[key]
  }
})

test('Native-only Play does not offer old renderer, preparation or benchmark', async () => {
  await started(core, { prepared: 'no' })
  const tree = JSON.stringify(home.draw())
  for (const old of ['Classic', 'Try Native', 'Benchmark', 'Prepare it now']) assert.equal(tree.includes(old), false, old)
  assert.ok(button(home.draw(), 'Play'))
  assert.match(JSON.stringify(ready.draw()), /Finishing setup will not start the game/)
  assert.equal(asked.some(([name]) => name === 'start_process'), false)
})

test('launcher checks for a release only on request', async () => {
  await started(core)
  updates.enter()
  assert.ok(button(updates.draw(), 'Check GTAHub'))
  assert.equal(asked.some(([name]) => name === 'check_update'), false)
})

test('only NVIDIA Native Play offers driver profile setup, with separate consent', async () => {
  await started(core, { prepared: 'yes' })
  core.state.hw = { ...core.state.hw, vendorId: 0x10de }
  const label = 'Enable automatic profile setup'
  assert.ok(button(home.draw(), label))
  assert.equal(!!core.state.config.launch.nativeNvProfile, false)
  assert.equal(await choose(label), true)
  assert.equal(core.state.config.launch.nativeNvProfile, true)
  assert.equal(await choose('Disable automatic profile setup'), true)
  assert.equal(core.state.config.launch.nativeNvProfile, false)
  core.state.hw.vendorId = 0x1002
  assert.equal(button(home.draw(), label), undefined)
})

test('Native trials stay independent and keep the previous choices on rollback', async () => {
  await started(core, { prepared: 'yes' })
  for (const [label, key] of [['Lower memory use','nativeMemory'], ['Frame pacing','nativePacing'], ['Streaming priority','nativeStreaming'], ['Delay Streamline startup','nativeFgGrace'], ['BEER light budget','nativeGiBudget'], ['Natural shade','nativeShade'], ['Seasonal weather variation','nativeForecast'], ['Timed rain repair','nativeRain']]) {
    assert.equal(!!core.state.config.launch[key], false)
    assert.equal(await choose(label), true)
    assert.equal(core.state.config.launch[key], true)
  }
  assert.equal(core.state.config.launch.nativeMemory, true)
  assert.equal(await choose('Lower memory use'), true)
  assert.equal(core.state.config.launch.nativeMemory, false)
  assert.equal(core.state.config.launch.nativePacing, true)
})

test('Play sends an ordinary Native Play call even when old preparation is missing', async () => {
  await started(core, { prepared: 'no' })
  await choose('Play')
  const starts = asked.filter(([name]) => name === 'start_process')
  assert.equal(starts.length, 1)
  assert.equal(starts[0][1].kind, 'play')
})
