import test from 'node:test'
import assert from 'node:assert/strict'
import { answers, asked, load, started, LAUNCH } from './load.mjs'

const core = await load('core.ts')
const ui = await load('screens/parts.ts')
const { daylight } = await load('screens/settings.ts')
const { comparableFlights } = await load('trials.ts')
const { set, setting } = await load('settings/rows.ts')
const list = await load('settings/list.ts')
const { needed } = await load('parts.ts')
const hw = { vendorId: 0x10de, arch: 'ada', gpu: 'GeForce RTX 4050 Laptop' }
const boot = { defaultLaunch: { ...LAUNCH, shadowTrace: false, xeMfg: false }, definitions: [
  { key: 'frame_generator', choices: ['dlss', 'fsr', 'xess'] },
  { key: 'dynamic_sun', choices: ['off','on'], defaultDetail:'off' },
  { key: 'shadow_long_shadows', choices: ['off', 'on'], advanced: true },
  { key: 'frame_warp', choices: ['off', 'on'], defaultDetail: 'off' },
  ...['tree_quality','shadow_soft_shadows','directional_shadow_quality','shadow_alpha_shadow_quality']
    .map(key => ({ key, choices: ['low', 'medium', 'high'], advanced: true })),
] }
const part = (id, status = 'Missing') => ({ id, status, title: id, mismatched: [], missing: [] })
const writes = () => asked.filter(([name]) => name === 'save_settings').map(([, data]) => data.changes)
const settle = () => new Promise(done => setImmediate(done))
const all = el => typeof el === 'object' && el ? [el, ...(el.kids ?? []).flatMap(all)] : []
const reply = async (value, yes = true) => {
  const pending = set('frame_generator', value)
  await settle()
  assert.ok(core.state.question)
  core.state.question.answer(yes)
  await pending
}
test('missing optional runtimes stay visible and only selected packages are required', async () => {
  await started(core, { hw, boot, parts: { packages: [part('dlss-latewarp'), part('mfg'), part('sdl','Verified')] } })
  const rendered = JSON.stringify(ui.parts.draw())
  for (const label of ['Install Reflex 2 Frame Warp','Install MFG Unlocker' ]) assert.ok(rendered.includes(label), label)
  assert.equal(ui.parts.plate(), '1 of 1 required runtimes verified')
  assert.equal(list.kindOf('frame_warp'), 'switch')
  assert.equal(list.sayValue('frame_warp_reach','1.9'), '1.9°')
  assert.equal(list.quality().includes('shadowTrace'), false)
})
test('legacy ANR is removal only and an old package needs explicit consent', async () => {
  for (const anr of ['missing','checkFiles','native','apex']) {
    await started(core, {hw,boot,parts:{packages:[],anr}})
    const items=ui.parts.draw().flatMap(all)
    assert.ok(!items.some(n=>n.kids?.includes('Install ANR')))
    const remove=items.find(n=>n.kids?.includes('Uninstall ANR'))
    assert.equal(!!remove,anr!=='missing')
    if (!remove) continue
    const pending=remove.props.onclick()
    await settle()
    core.state.question.answer(false)
    await pending
    assert.ok(!asked.some(([key])=>key==='uninstall_anr'))
  }
})
test('Apex explanation keeps an inherited frame generator editable while generation is on', async () => {
  await started(core, { hw, boot, values: { frame_generation: '2x' }, parts: { packages: [], anr: 'apex' } })
  assert.equal(list.idle('frame_generator'), undefined)
  assert.match(list.aboutOf('frame_generator'), /Remove legacy ANR/)
  core.state.values.frame_generation = 'off'
  assert.match(list.idle('frame_generator'), /Turn on Frame generation/)
})
test('combined Reflex request is one edit, keeps Boost, and undoes both keys', async () => {
  await started(core, { hw, boot, values: { reflex: 'boost' } })
  await set('frame_warp','on')
  assert.deepEqual(writes(), [{ reflex: 'boost', frame_warp: 'on' }])
  core.state.notice.act[1]()
  await core.written()
  assert.deepEqual(core.state.values, { reflex: 'boost' })
  await set('reflex','off')
  await set('frame_warp','on')
  assert.deepEqual(writes().at(-1), { reflex: 'on', frame_warp: 'on' })
  await set('reflex','off')
  assert.deepEqual(writes().at(-1), { reflex: 'off', frame_warp: 'off' })
})
test('unsupported warp cannot change Reflex or require a DLL', async () => {
  for (const generator of ['xess','fsr']) {
    await started(core, { hw, boot, values: { frame_generation: '2x', frame_generator: generator } })
    await set('frame_warp','on')
    assert.equal(writes().length, 0)
    const ask = { ...core.state.values, frame_warp: 'on' }
    assert.equal(needed(hw,core.state.config,ask).has('dlss-latewarp'), false)
    assert.equal(needed(hw,core.state.config,{ ...ask, frame_generation: 'off' }).has('dlss-latewarp'), true)
  }
})
test('old runtimes without isolated ANR cannot activate inherited settings', async () => {
  for (const anr of ['missing','native','apex','checkFiles']) {
    await started(core,{hw,boot,values:{frame_generator:'anr',frame_generation:'2x'},parts:{packages:[],anr}})
    assert.ok(!list.optionsOf('frame_generator').some(o=>o.value==='anr'))
    assert.notEqual(list.chosen('frame_generator'),'anr')
    await set('frame_generator','anr')
    assert.equal(writes().length,0)
    assert.ok(!asked.some(([name])=>name==='select_anr'))
  }
})
test('ANR backup consent targets the current installation and preserves the generator', async () => {
  await started(core,{hw,boot,parts:{packages:[],anr:'checkFiles'}})
  answers.uninstall_anr='backup'
  answers.runtime_status={packages:[],anr:'missing'}
  const remove=ui.parts.draw().flatMap(all).find(n=>n.kids?.includes('Uninstall ANR'))
  const pending=remove.props.onclick()
  await settle()
  core.state.question.answer(true)
  await pending
  assert.equal(asked.filter(([key,args])=>key==='uninstall_anr' && args.confirmed).length,1)
  assert.ok(!JSON.stringify(ui.parts.draw()).includes('Uninstall ANR'))
  assert.equal(writes().length,0)
})
test('crash reporting needs explicit consent and can be switched off without sharing', async () => {
  const { help } = await load('screens/help.ts')
  await started(core, { hw, boot })
  answers.crash_sharing = false
  answers.set_crash_sharing = ({ enabled }) => enabled
  help.enter()
  await settle()
  const button = () => help.draw().flatMap(all).find(n => n.props?.['aria-label'] === 'Automatically send crash reports')
  assert.equal(button().props['aria-checked'], 'false')
  button().props.onclick()
  await settle()
  core.state.question.answer(false)
  await settle()
  assert.equal(asked.filter(([k]) => k === 'set_crash_sharing').length, 0)
  button().props.onclick()
  await settle()
  core.state.question.answer(true)
  await settle()
  assert.equal(button().props['aria-checked'], 'true')
  button().props.onclick()
  await settle()
  assert.equal(button().props['aria-checked'], 'false')
  assert.deepEqual(asked.filter(([k]) => k === 'set_crash_sharing').map(([,v]) => v.enabled), [true,false])
})
test('sun shadow shortcuts change one setting without altering foliage or transparency', async () => {
  await started(core, { hw, boot })
  const buttons = () => all(daylight()).filter(n => n.tag === 'button')
  assert.ok(!JSON.stringify(daylight()).includes('Dynamic sun shadows'))
  assert.ok(list.LEFT_OUT.has('dynamic_sun'))
  assert.ok(!list.quality().includes('dynamic_sun'))
  assert.equal(buttons().length, 3)
  await buttons()[0].props.onclick()
  await buttons()[1].props.onclick()
  await buttons()[2].props.onclick()
  await buttons()[0].props.onclick()
  assert.deepEqual(writes(), [{shadow_long_shadows:'on'},{shadow_soft_shadows:'high'}, {directional_shadow_quality:'medium'}, {shadow_long_shadows:'default'}])
  const trace = { stretches: [{}], about: { launch: { shadowTrace: true } } }
  assert.equal(comparableFlights(trace,trace), false)
})
test('XeMFG is opt-in, uses one runtime path and can return to native XeSS', async () => {
  for (const vendorId of [0x10de,0x1002,0x8086]) {
    const device = {vendorId,arch:vendorId===0x10de?'ada':''}
    await started(core,{hw:device,boot,values:{frame_generator:'xess',frame_generation:'3x',upscaler:'xess'}})
    answers.runtime_status = {anr:'missing',packages:[]}
    assert.ok(list.optionsOf('frame_generator').some(o=>o.value==='xemfg'))
    await reply('xemfg')
    assert.equal(list.chosen('frame_generator'),'xemfg')
    const needs=needed(device,core.state.config,core.state.values)
    assert.ok(needs.has('xess') && needs.has('mfg'))
    assert.equal(needs.has('streamline'),vendorId===0x10de)
    await set('frame_generator','xess')
    assert.equal(list.chosen('frame_generator'),'xess')
    assert.equal(needed(device,core.state.config,core.state.values).has('mfg'),false)
  }
})
test('BEER shows enforced values without discarding the Standard choices or exposing dead controls', async () => {
  const saved = { upscaler: 'fsr', ray_reconstruction: 'off', reflection_quality: 'high' }
  await started(core, { hw, boot, values: { ...saved } })
  for (const mode of ['beer','plus','lite']) {
    core.state.config.launch.beerMode = mode
    for (const [key, expected] of Object.entries({upscaler:'dlss', ray_reconstruction:'on', reflection_quality:mode === 'lite' ? 'medium' : 'ultra'})) {
      assert.equal(list.chosen(key), expected)
      assert.match(list.idle(key), /Standard/)
      assert.equal(JSON.stringify(setting(key)).includes('button'), false)
    }
  }
  core.state.config.launch.beerMode = 'standard'
  for (const [key, choice] of Object.entries(saved)) assert.equal(list.chosen(key), choice)
  assert.deepEqual(core.state.values, saved)
  assert.deepEqual(writes(), [])
})
test('v716 REBLUR confirmation, mode switches and Standard preserve saved preferences', async () => {
  for (const rr of ['on', 'off']) {
    const saved = { upscaler: 'fsr', ray_reconstruction: rr, reflection_quality: 'low' }
    await started(core, { hw, boot, values: { ...saved }, parts: { packages: [], reblur: false } })
    for (const mode of ['reblur', 'reblur_rr']) {
      const pending = set('beerMode', mode)
      await settle()
      assert.ok(core.state.question)
      core.state.question.answer(false)
      await pending
      assert.equal(core.state.config.launch.beerMode, 'standard')
      const accepted = set('beerMode', mode)
      await settle()
      core.state.question.answer(true)
      await accepted
      assert.match(list.aboutOf('beerMode'), mode === 'reblur' ? /Expect BEER Performance until/ : /Expect BEER until/)
      assert.equal(list.chosen('ray_reconstruction'), mode === 'reblur' ? 'off' : 'on')
      await set('beerMode', 'standard')
    }
    core.state.parts.reblur = true
    for (const mode of ['beer', 'plus', 'adaptive', 'lite', 'performance', 'reblur_rr', 'reblur', 'standard']) {
      await set('beerMode', mode)
      assert.equal(core.state.config.launch.beerMode, mode)
      assert.doesNotMatch(list.aboutOf('beerMode'), /No local NRD/)
      assert.deepEqual(core.state.values, saved)
    }
    for (const [key, choice] of Object.entries(saved)) assert.equal(list.chosen(key), choice)
    assert.deepEqual(writes(), [])
  }
})
test('v716 checks saved profiles, RT support, missing RR and SR-only modes', async () => {
  await started(core,{hw,boot,parts:{packages:[{id:'dlss-rr',status:'Missing'}],reblur:true}})
  assert.match(list.reflectionWarning('plus'),/install Ray Reconstruction/)
  assert.equal(list.reflectionWarning('reblur'),'')
  assert.equal(list.reflectionWarning('performance'),'')
  core.state.fit = {rayTracing:false}
  assert.match(list.reflectionWarning('beer'),/Standard/)
  assert.equal(list.reflectionWarning('standard'),'')
  await set('beerMode','beer')
  assert.equal(core.state.config.launch.beerMode,'standard')
  core.state.fit = undefined
})
test('v716 imported profiles and reverse-order provider conflicts have a usable correction', async () => {
  await started(core,{hw,boot,values:{frame_generation:'4x',frame_generator:'dlss'},parts:{anr:'apex',packages:[]}})
  assert.match(list.combinationWarning(), /uninstall ANR/)
  assert.match(list.combinationWarning('frame_warp','on'), /uninstall ANR/)
  assert.match(list.combinationWarning('dlssInt8','auto-performance'), /uninstall ANR/)
  for (const anr of ['apex', 'native', 'checkFiles']) {
    core.state.parts.anr=anr
    assert.match(list.reflectionWarning('beer'), /OptiScaler.*uninstall ANR/)
    assert.doesNotMatch(list.reflectionWarning('performance'), /OptiScaler/)
  }
  core.state.parts.anr='native'
  core.state.config.launch.useMfgUnlocker=false
  assert.match(list.combinationWarning(), /RTX 40/)
  assert.equal(list.combinationWarning('frame_generation','2x'),'')
  core.state.values.frame_generator='xess'
  assert.match(list.combinationWarning('frame_warp','on'),/XeSS or FSR/)
  assert.equal(list.combinationWarning('frame_warp','off'),'')
})
test.after(() => core.hush())

test('V717 offers an isolated Apex package with explicit consent and removes it when choosing DLSS', async () => {
  const parts = { packages: [], anr: 'missing', anrTrial: 'missing' }
  await started(core, { hw, boot, parts })
  assert.ok(ui.parts.draw().flatMap(all).some(n=>n.kids?.includes('Install ANR')))
  assert.ok(list.optionsOf('frame_generator').some(o=>o.value==='anr'))
  answers.runtime_status=parts
  await reply('anr', false)
  assert.equal(writes().length, 0)
  assert.ok(!asked.some(([key])=>key==='install_runtimes'))
  answers.begin_runtime_batch = 77
  answers.install_runtimes = ({id, native, automatic}) => {
    assert.equal(id,'anr'); assert.equal(native,true); assert.equal(automatic,false)
    answers.runtime_status = {...parts, anrTrial:'apex'}
    return []
  }
  await reply('anr')
  assert.equal(core.state.config.launch.anrTrial, true)
  assert.equal(core.state.values.frame_generation, '2x')
  assert.equal(core.state.values.frame_generator, 'dlss')
  assert.equal(list.chosen('frame_generator'),'anr')
  assert.equal(core.state.config.launch.useMfgUnlocker,false)
  answers.uninstall_anr = ({trial}) => {
    assert.equal(trial, true)
    answers.runtime_status = parts
    return 'isolated backup'
  }
  await set('frame_generator','dlss')
  assert.equal(core.state.config.launch.anrTrial,false)
  assert.equal(core.state.parts.anrTrial,'missing')
  assert.equal(asked.filter(([k])=>k==='uninstall_anr').length,1)
  assert.equal(list.chosen('frame_generator'),'dlss')
})
test('V717 setup retains a single Built-in profile and starts no automatic trial',async()=>{
  await started(core,{hw,boot,setup:true})
  assert.equal(await core.change({launch:{nativeD3d12:true},values:{upscaler_mode:'balanced'}}),true)
  assert.equal(core.state.config.activeProfile,'Default')
  assert.equal(core.state.config.factoryApplied,true)
  assert.deepEqual(core.state.config.profiles,{})
  assert.ok(!asked.some(([k])=>k==='install_runtimes'||k==='uninstall_anr'))
})
