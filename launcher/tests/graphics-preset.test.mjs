import test from 'node:test'
import assert from 'node:assert/strict'
import { load, started, answers, asked } from './load.mjs'

const core = await load('core.ts')
const graphics = await load('graphics-preset.ts')
const panel = await load('screens/graphics-preset.ts')
const { run } = await load('run.ts')
const native = (vramGb, mode, distance, options = {}) => {
  const settings = {
    upscaler: 'dlss', upscaler_mode: mode, draw_scale: distance,
    crowd_density: '75%', traffic_density: '75%', frame_rate: '60',
    texture_detail: vramGb < 8 ? '2 levels down' : 'full',
    ray_reconstruction: 'on', frame_generation: '2x', frame_generator: 'xess', ...options,
  }
  const pick = (id, beerMode) => ({ id, settings, resolution: vramGb > 8 ? '2560x1440' : '1920x1080',
    console: 'series-s', streamBudget: vramGb < 8 ? 2560 : null, beerMode })
  return { card: 'Fixture', vramGb, lineGb: 5, facts: [], others: [],
    picks: [pick('smoother','lite'), pick('recommended','beer'), pick('sharper','plus')] }
}
const current = () => graphics.preview(core.state.fit, graphics.tier(core.state.fit))
const tick = () => new Promise(done => setTimeout(done, 15))
const start = async (fit, values = {}) => {
  run.stage = 'idle'
  await started(core, { fit, values, place: 'fit' })
  core.state.boot.definitions = ['bvh_quality','frame_generator','reflex','texture_streaming_quality'].map(key => ({key, label: key, choices: []}))
  Object.assign(core.state.config.launch, { cardBudget: 4200, streamGuard: true })
}

test('match physical memory and never offer a higher requirement as applicable', () => {
  for (const [size, expected] of [[null,0],[2,0],[4,4],[6,6],[8,8],[10,8],[11,8],[12,12],[16,12],[24,12]]) {
    const fit = native(size, 'balanced', '50%')
    assert.equal(graphics.tier(fit), expected)
    for (const n of [6,8,12]) assert.equal(!!graphics.plan(fit,n), n <= expected)
  }
})

test('community 4050 fit makes an explicit DLSS Balanced and BEER choice at 1080p', () => {
  const fit = { ...native(6,'balanced','50%'), card:'NVIDIA GeForce RTX 4050 Laptop GPU', rayTracing:true, ramGb:16 }
  fit.picks[1].verdict = 'fits'
  const p = graphics.plan(fit,6)
  assert.equal(p.launch.resolution,'1920x1080')
  assert.equal(p.launch.streamBudget,2560)
  assert.equal(p.launch.beerMode,'beer')
  assert.equal(p.values.upscaler_mode,'balanced')
  assert.equal(p.values.ray_reconstruction,'on')
  assert.equal(p.values.frame_generation,'2x')
  assert.equal(p.values.frame_generator,'xess')
  assert.equal(p.values.draw_scale,undefined)
  assert.equal(p.values.crowd_density,undefined)
  assert.equal(p.values.texture_detail,undefined)
  assert.equal(graphics.plan({...fit,picks:[fit.picks[0],{...fit.picks[1],verdict:'tight'}]},6).launch.beerMode,'standard')
  assert.equal(graphics.plan({...fit,rayTracing:false},6).values.ray_reconstruction,'off')
})

test('lighter presets preserve scene and console settings', () => {
  const fit = native(12,'quality','50%',{crowd_density:'50%',texture_detail:'2 levels down',grass_lod:'1'})
  const light = graphics.plan(fit,6)
  assert.equal(light.launch.resolution,'1920x1080')
  assert.equal(light.launch.streamBudget,2560)
  assert.equal(light.launch.console,undefined)
  assert.equal(light.values.draw_scale,undefined)
  assert.equal(light.values.crowd_density,undefined)
  assert.equal(light.values.grass_lod,undefined)
  assert.equal(graphics.plan(fit,8).values.texture_detail,undefined)
  assert.equal(fit.picks[1].settings.grass_lod,'1')
  assert.equal(fit.picks[1].resolution,'2560x1440')
})

test('8 GB uses medium streaming with room, while 16 GB RAM favours a smaller pool', () => {
  const fit = {...native(8,'quality','70%',{upscaler:'fsr'}), lineGb:6.5, ramGb:32}
  assert.equal(graphics.plan(fit,8).values.texture_streaming_quality,'medium')
  const small = graphics.plan({...fit,ramGb:16},8)
  assert.equal(small.launch.streamBudget,2560)
  assert.equal(small.values.texture_streaming_quality,'low')
  assert.equal(small.values.frame_generation,'2x')
  assert.equal(small.values.upscaler,'fsr')
})

test('first-run 4050 fills untouched scene settings and keeps manual settings', async () => {
  const fit = {...native(6,'balanced','100%',{texture_detail:'full',crowd_density:'100%'}),
    card:'RTX 4050 Laptop', rayTracing:true, ramGb:16}
  fit.picks[1].verdict = 'fits'
  await start(fit,{draw_scale:'70%'})
  core.state.setup = true
  const p = current()
  assert.equal(p.changes.values.frame_generation,'2x')
  assert.equal(p.changes.values.frame_generator,'xess')
  assert.equal(p.changes.values.texture_detail,'full')
  assert.equal(p.changes.values.crowd_density,'100%')
  assert.equal(p.changes.values.traffic_density,'75%')
  assert.equal(p.changes.values.draw_scale,undefined)
  assert.equal(p.changes.launch.cardBudget,undefined)
  assert.equal(asked.some(([op]) => op.startsWith('save_')),false)
})

test('GTX keeps Standard rendering and does not propose RTX features', () => {
  const p = graphics.plan({...native(6,'balanced','50%'), card:'GeForce GTX 1660 Ti'},6)
  assert.equal(p.launch.beerMode,'standard')
  assert.equal(p.values.ray_reconstruction,'off')
  assert.equal(p.values.frame_generation,'off')
  assert.equal(p.values.upscaler,'fsr')
})
test('AMD and Intel keep their own upscalers and cannot accidentally select BEER', () => {
  for (const upscaler of ['fsr','xess']) {
    const fit = native(12,'balanced','60%',{upscaler,ray_reconstruction:'off'})
    for (const n of [6,8,12]) {
      const p = graphics.plan(fit,n)
      assert.equal(p.values.upscaler,upscaler)
      assert.equal(p.launch.beerMode,'standard')
    }
  }
})

test('first setup and switching cards preview only, including the actual retained VRAM cap', async () => {
  await start(native(12,'quality','80%'),{hdr:'on',bvh_quality:'high'})
  const first = await load('screens/first.ts')
  core.state.setup = true
  const before = core.remember()
  first.fit.enter()
  first.fit.draw()
  const buttons = panel.graphicsPanel().kids[1].kids
  buttons[0].props.onclick()
  panel.graphicsPanel()
  await tick()
  assert.deepEqual(core.remember(),before)
  assert.equal(asked.some(([x]) => x.startsWith('save_')),false)
  const query = asked.filter(([n]) => n === 'how_full').at(-1)[1]
  assert.equal(query.config.launch.cardBudget,4200)
  assert.equal(query.config.launch.streamBudget,2560)
  assert.equal(query.values.hdr,'on')
  assert.equal(query.values.bvh_quality,'high')
})

test('full preset, readback, idempotence and undo without touching personal settings', async () => {
  await start(native(6,'balanced','50%'),{gamma:'9',hdr:'on',bvh_quality:'high',frame_generation:'off'})
  const before = core.remember()
  assert.equal(await graphics.applyProfile(current()),true)
  assert.equal(core.state.config.launch.streamBudget,2560)
  assert.equal(core.state.config.launch.cardBudget,4200)
  assert.equal(core.state.values.bvh_quality,'high')
  assert.equal(core.state.values.frame_generation,'off')
  assert.equal(core.state.values.gamma,'9')
  assert.equal(core.state.values.hdr,'on')
  assert.equal(current().rows.length,0)
  core.state.notice.act[1]()
  await tick()
  assert.deepEqual(core.remember(),before)
})

test('overlapping clicks, stale previews and changes during play are rejected',async () => {
  await start(native(8,'balanced','70%'))
  const first = current()
  run.stage = 'playing'
  assert.equal(await graphics.applyProfile(first),false)
  run.stage = 'idle'
  core.state.values.upscaler_mode = 'quality'
  assert.equal(await graphics.applyProfile(first),false)
  assert.equal(asked.length,0)
  const ready = current()
  assert.deepEqual(await Promise.all([graphics.applyProfile(ready),graphics.applyProfile(ready)]),[true,false])
  assert.equal(asked.filter(([k]) => k === 'save_settings').length,1)
})

test('a failed settings readback rolls back instead of claiming success',async () => {
  await start(native(8,'balanced','70%'))
  const before = core.remember()
  answers.load_settings = () => ({})
  assert.equal(await graphics.applyProfile(current()),false)
  assert.deepEqual(core.remember(),before)
  assert.equal(core.state.notice.bad,true)
})

test('the rendered menu applies the chosen lighter set only after confirmation and supports Undo', async () => {
  await start(native(12,'quality','80%'),{gamma:'8',hdr:'on'})
  core.state.place='settings'
  const before = core.remember()
  const nodes = tree => typeof tree==='string' ? [] : [tree,...tree.kids.flatMap(nodes)]
  const button = label => nodes(panel.graphicsPanel()).find(n=>n.tag==='button' && n.kids.includes(label))
  answers.how_full = () => ({lineGb:9, needsGb:10, verdict:'over',vramGb:12})
  panel.beginGraphics()
  const menu = panel.graphicsPanel()
  assert.equal(menu.kids[1].kids[2].props['aria-pressed'],true)
  menu.kids[1].kids[0].props.onclick()
  panel.graphicsPanel()
  await tick()
  assert.ok(JSON.stringify(panel.graphicsPanel()).includes('Over target'))
  assert.deepEqual(core.remember(),before)
  const apply = button('Apply 6 GB Series S 1:1')
  assert.equal(apply.props.disabled,false)
  await apply.props.onclick()
  assert.equal(core.state.config.launch.streamBudget,2560)
  assert.equal(core.state.config.launch.beerMode,'standard')
  assert.equal(button('Already applied').props.disabled,true)
  core.state.notice.act[1]()
  await tick()
  assert.deepEqual(core.remember(),before)
})

test('an 8 GB card can choose 6 GB but never a 12 GB profile, and Undo guards newer work', async () => {
  await start(native(8,'balanced','70%'))
  panel.beginGraphics()
  assert.deepEqual(panel.graphicsPanel().kids[1].kids.map(b=>b.props.disabled),[false,false,true])
  assert.equal(await graphics.applyProfile(current()),true)
  core.state.values.gamma='4'
  core.state.notice.act[1]()
  await tick()
  assert.equal(core.state.values.gamma,'4')
  assert.equal(core.state.values.draw_scale,undefined)
})

const all = tree => Array.isArray(tree) ? tree.flatMap(all) :
  !tree || typeof tree === 'string' ? [] : [tree, ...tree.kids.flatMap(all)]
const buttons = tree => all(tree).filter(t => t.tag === 'button')

test('Home separates Play from Benchmark and shows the active preset only on an exact match', async () => {
  const { playPanel } = await load('screens/home.ts')
  await start(native(8,'balanced','70%'))
  let plays = 0
  const view = () => playPanel(()=>plays++)
  const choose = label => buttons(view()).find(b => b.kids.includes(label)).props.onclick()
  core.go('home')
  assert.ok(JSON.stringify(view()).includes('Custom graphics'))
  assert.equal(await graphics.applyProfile(current()),true)
  assert.ok(JSON.stringify(view()).includes('8 GB preset'))
  core.state.values.upscaler_mode='performance'
  assert.ok(JSON.stringify(view()).includes('Custom graphics'))
  buttons(view()).find(b=>b.props['aria-label']?.startsWith('Change profile')).props.onclick()
  assert.equal(core.state.place,'sets')
  assert.equal(plays,0)
  core.back()
  assert.equal(buttons(view()).some(b => b.kids.includes('Benchmark')), false)
  choose('Play')
  assert.equal(plays,1)
  buttons(view()).find(b=>b.props['aria-label']?.startsWith('Graphics presets')).props.onclick()
  assert.equal(core.state.place,'fit')
})

test('The top links include Mods beside Saves and navigate without starting the game', async () => {
  const { essentials } = await load('screens/menu.ts')
  await start(native(6,'balanced','50%'))
  core.go('home')
  const bar = () => buttons(essentials())
  assert.deepEqual(bar().map(x=>x.kids[0]), ['Play','Save profiles','Settings','Saves','Mods','Help'])
  for (const route of ['sets','settings','saves','mods','help','home']) {
    bar().find(x=>x.key===route).props.onclick()
    assert.equal(core.state.place,route)
    assert.deepEqual(bar().filter(x=>x.props['aria-current']==='page').map(x=>x.key),[route])
  }
  assert.deepEqual(asked,[])
  core.state.setup=true
  assert.equal(essentials(),null)
  core.state.setup=false
  core.go('benchmark')
  assert.equal(essentials(),null)
  core.back()
  assert.equal(core.state.place,'home')
})

test('The former footer tools remain reachable through Help and Settings', async () => {
  const { essentials } = await load('screens/menu.ts')
  const { help } = await load('screens/help.ts')
  const { settings, openSettings } = await load('screens/settings.ts')
  await start(native(6,'balanced','50%'))
  core.go('home')
  core.state.update={updateAvailable:true,latestVersion:'Fixture'}
  const helpTab=buttons(essentials()).find(x=>x.key==='help')
  assert.equal(helpTab.props['aria-label'],'Help, update available')
  helpTab.props.onclick()
  for (const [route,name] of [['updates','Open updates'],['drives','Open session history'],['parts','Open the runtimes']]) {
    buttons(help.draw()).find(x=>x.props['aria-label']===name).props.onclick()
    assert.equal(core.state.place,route)
    core.back()
  }
  await buttons(help.draw()).find(x=>x.kids.includes('Fluxer community')).props.onclick()
  assert.deepEqual(asked,[['open_link',{name:'fluxer'}]])
  core.state.update=undefined
  openSettings('launcher')
  for (const [route,name] of [['sets','Save profiles'],['mods','Mods']]) {
    buttons(settings.draw()).find(x=>x.kids.includes(name)).props.onclick()
    assert.equal(core.state.place,route)
    core.back()
  }
  core.go('home')
})

test('An already applied preset continues to Play or first-run setup without rewriting anything', async () => {
  await start(native(6,'balanced','50%'))
  assert.equal(await graphics.applyProfile(current()),true)
  const before=asked.length
  for (const setup of [false,true]) {
    core.go('fit')
    core.state.setup=setup
    panel.beginGraphics()
    const button=buttons(panel.graphicsPanel(()=>core.go(setup?'ready':'home'))).find(b=>b.kids.includes(setup?'Continue':'Done'))
    assert.equal(button.props.disabled,false)
    await button.props.onclick()
    assert.equal(core.state.place,setup?'ready':'home')
  }
  assert.equal(asked.slice(before).some(([op])=>op.startsWith('save_')),false)
})

test('a 6 GB launcher estimate is advisory until 5.5 GiB and leaves other tiers alone', () => {
  for (const card of [5.8, 6]) {
    assert.equal(graphics.warnEstimate(card, 5.2, 4.8), false)
    assert.equal(graphics.warnEstimate(card, 5.5, 4.8), false)
    assert.equal(graphics.warnEstimate(card, 5.6, 4.8), true)
  }
  assert.equal(graphics.warnEstimate(8, 6.7, 6.5), true)
  assert.equal(graphics.warnEstimate(4, 3.9, 3.6), true)
  assert.equal(graphics.warnEstimate(6, 5.7, 0), false)
})
test('recorded play template applies all 18 Series S 1:1 settings and engine tweaks with distinct tier memory', async () => {
  const source = (await load('graphics-template.json')).default
  assert.equal(Object.keys(source.settings).length, 18)
  for (const key of ['lod_scale', 'grass_lod', 'small_cull_threshold', 'tex_lod_scale_global', 'bvh_quality']) {
    assert.equal(key in source.settings, false, `template must not override ${key} (downgrades Series S 1:1)`)
  }
  for (const tier of [6, 8]) {
    const fit = native(tier, 'balanced', '50%')
    Object.assign(fit.picks[1], {
      playTemplate: true, settings: { ...source.settings, ...(tier === 8 ? { upscaler_mode: 'quality', texture_streaming_quality: 'low' } : {}) },
      beerMode: 'reblur', streamBudget: tier === 6 ? null : 2560,
    })
    await start(fit, { frame_generation: '2x', hdr: 'on' })
    const saved = { Example: { launch: { ...core.state.config.launch }, settings: { hdr: 'off' } } }
    core.state.config.profiles = saved
    core.state.setup = true
    const first = await load('screens/first.ts')
    first.fit.enter()
    first.fit.draw()
    const initial = current()
    assert.equal(initial.changes.values.frame_generation, 'off')
    assert.equal(initial.target.launch.beerMode, 'reblur')
    assert.equal(asked.some(([op]) => op.startsWith('save_')), false)
    assert.equal(await graphics.applyProfile(initial), true)
    const actual = core.state.config.launch
    for (const [key, value] of Object.entries(source.launch)) assert.equal(actual[key], value, key)
    assert.equal(actual.cardBudget, null)
    assert.equal(actual.streamBudget, tier === 6 ? null : 2560)
    assert.equal(actual.beerMode, 'reblur')
    assert.equal(actual.dlssPreset, 'K')
    assert.equal(actual.autoDraw, false)
    assert.equal(actual.resolution, '1920x1080')
    for (const [key, value] of Object.entries(source.settings)) assert.equal(core.state.values[key], value, key)
    assert.equal(core.state.values.hdr, 'on')
    assert.deepEqual(core.state.config.profiles, saved)
    core.state.setup = false
    assert.equal(current().rows.length, 0)
    core.state.values.draw_scale = '80%'
    assert.equal(await graphics.applyProfile(current()), true)
    assert.equal(core.state.values.draw_scale, '100%')
    if (tier === 8) {
      assert.equal(await graphics.applyProfile(graphics.preview(fit, 6)), true)
      assert.equal(core.state.values.upscaler_mode, 'quality')
      assert.equal(core.state.values.texture_streaming_quality, undefined)
      assert.equal(core.state.config.launch.streamBudget, null)
      assert.equal(await graphics.applyProfile(graphics.preview(fit, 8)), true)
      assert.equal(core.state.values.upscaler_mode, 'quality')
      assert.equal(core.state.config.launch.streamBudget, 2560)
      assert.equal(core.state.config.launch.cardBudget, null)
    }
  }
})
test('Save profiles starts with Default and retains existing names', async () => {
  await start(native(8, 'quality', '50%'))
  const { sets } = await load('screens/sets.ts')
  const draw = () => sets.draw()
  assert.ok(JSON.stringify(draw()[0]).includes('Save profiles'))
  assert.deepEqual(draw()[4].kids.map(row => row.key), ['Default'])
  core.state.config.profiles.Story = { launch: { ...core.state.config.launch }, settings: {} }
  core.state.config.activeProfile = 'Story'
  assert.deepEqual(draw()[4].kids.map(row => row.key), ['Story'])
  assert.ok(JSON.stringify(draw()).includes('Load factory settings'))
})
