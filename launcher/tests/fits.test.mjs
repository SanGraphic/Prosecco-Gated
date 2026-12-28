import assert from 'node:assert/strict'
import test from 'node:test'
import { answers, asked, LAUNCH, load, started } from './load.mjs'

const core = await load('core.ts')
const fits = await load('fits.ts')
const pick = (id, settings) => ({ id, settings, console: 'series-s', resolution: '1920x1080', beerMode: 'beer', streamBudget: null })
const fit = { picks: [pick('smoother', { upscaler: 'dlss', draw_scale: '60%' }), pick('recommended', { upscaler: 'dlss', upscaler_mode: 'balanced', draw_scale: '70%', grass_lod: '0.25' }), pick('sharper', { upscaler: 'dlss', reflex: 'on' })] }
const own = (key, advanced = true) => ({ key, choices: [], label: key, description: '', defaultDetail: null, advanced, launchOnly: false })
const start = async (values, launch = {}) => {
  await started(core, { fit, values })
  core.state.boot.definitions = ['bvh_quality', 'grass_lod', 'desired_fps'].map(key => own(key)).concat(own('vignette', false), own('neural_rendering', false))
  Object.assign(core.state.boot.defaultLaunch, { cardBudget: null, streamGuard: true, prepareMode: 'full' })
  Object.assign(core.state.config.launch, { cardBudget: null, streamGuard: true, prepareMode: 'full' }, launch)
}

test('a pick is the same whatever was set before, and leaves taste alone', async () => {
  await start({ bvh_quality: 'ultra', desired_fps: '30', neural_rendering: 'on', reflex: 'boost', upscaler: 'fsr', vignette: 'off' },
    { console: 'series-x', cardBudget: 3000, streamGuard: false, prepareMode: 'fast' })
  await fits.usePick(fit.picks[1])
  assert.deepEqual(core.state.values, { upscaler: 'dlss', upscaler_mode: 'balanced', draw_scale: '70%', grass_lod: '0.25', vignette: 'off' })
  assert.deepEqual(core.state.config.launch, { ...LAUNCH, resolution: '1920x1080', beerMode: 'beer', cardBudget: null, streamGuard: true, prepareMode: 'fast' })
  // On disk too, or the game starts with the old ones.
  const saved = asked.find(([name]) => name === 'save_settings')[1].changes
  assert.equal(saved.bvh_quality, 'default')
  assert.equal(saved.neural_rendering, 'default')
  assert.equal(saved.upscaler_mode, 'balanced')
  assert.ok(fits.isPick(fit.picks[1], fit))
})

test('something heavy left on is not that pick, and Undo brings it back', async () => {
  await start({ ...fit.picks[1].settings, bvh_quality: 'ultra' }, { resolution: '1920x1080', beerMode: 'beer' })
  assert.ok(!fits.isPick(fit.picks[1], fit))
  await fits.usePick(fit.picks[1])
  assert.ok(fits.isPick(fit.picks[1], fit))
  core.state.notice.act[1]()
  await new Promise(done => setTimeout(done, 20))
  assert.equal(core.state.values.bvh_quality, 'ultra')
})

const about = keys => keys.join()

test('settings of their own are asked about, and can stay', async () => {
  await start({})
  await fits.usePick(fit.picks[1], about)
  // Its own work is not somebody's choice, also not for the next pick.
  assert.equal(core.state.question, undefined)
  await core.change({ values: { bvh_quality: 'high', draw_scale: '100%', vignette: 'on' }, launch: { cardBudget: 4000 } })
  assert.deepEqual(fits.ownChoices(fit.picks[2], fit).sort(), ['bvh_quality', 'cardBudget', 'draw_scale'])
  let done = fits.usePick(fit.picks[1], about)
  assert.match(core.state.question.title, /3 settings/)
  // Left without an answer, nothing happens.
  core.state.question.answer()
  assert.equal(await done, false)
  assert.equal(core.state.values.draw_scale, '100%')
  done = fits.usePick(fit.picks[1], about)
  core.state.question.answer(false)
  assert.equal(await done, true)
  assert.deepEqual([core.state.values.bvh_quality, core.state.values.draw_scale, core.state.config.launch.cardBudget], ['high', '100%', 4000])
  assert.ok(!fits.isPick(fit.picks[1], fit))
  done = fits.usePick(fit.picks[1], about)
  core.state.question.answer(true)
  assert.equal(await done, true)
  assert.ok(fits.isPick(fit.picks[1], fit))
  assert.equal(core.state.values.vignette, 'on')
})

test('what an earlier version picked is not called their own', async () => {
  await start({ ...fit.picks[1].settings, frame_generator: 'xess', neural_rendering: 'on' }, { resolution: '1920x1080', beerMode: 'beer' })
  assert.deepEqual(fits.ownChoices(fit.picks[2], fit), ['neural_rendering'])
})

test('a pick that did not arrive on disk is not called picked', async () => {
  await start({})
  answers.save_settings = {}
  assert.equal(await fits.usePick(fit.picks[1]), false)
  assert.equal(core.state.notice.bad, true)
})

test('a pick owns every setting about quality, and none about taste', async () => {
  await start({})
  core.state.boot.definitions = ['texture_detail', 'frame_generation', 'motion_blur', 'hdr', 'gamma', 'first_person_fov', 'rain_fix'].map(key => own(key, false)).concat(own('bvh_quality'))
  Object.assign(core.state.boot.defaultLaunch, { mipBias: null, aniso16: true, gameLanguage: 'auto' })
  const { values, launch } = fits.whole(fit.picks[1], fit)
  for (const key of ['texture_detail', 'frame_generation', 'bvh_quality']) assert.ok(key in values, key)
  for (const key of ['motion_blur', 'hdr', 'gamma', 'first_person_fov', 'rain_fix']) assert.ok(!(key in values), key)
  assert.ok('mipBias' in launch && 'cardBudget' in launch)
  // This one would mean preparing all over again.
  assert.ok(!('aniso16' in launch) && !('gameLanguage' in launch) && !('prepareMode' in launch))
})
