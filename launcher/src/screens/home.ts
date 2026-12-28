import { maker } from '../parts'
import { api } from '../api'
import { ask, change, copy, draw, go, keepConfig, lookBack, seeRoom, setName, state, trouble } from '../core'
import { caption, preview, tier, warnEstimate, type Tier } from '../graphics-preset'
import { dlssStuck, sayValue, reflectionWarning, combinationWarning } from '../settings/list'
import { set } from '../settings/rows'
import { clearEnd, ended, missingParts, play, playWithoutMods, prepare, run, seeParts, stop, stopFetching } from '../run'
import type { Screen } from '../screen'
import type { Crash } from '../types'
import { h, type Child } from '../ui'
import { icon, lead, line, link, main, title, word } from '../view'
import { count, gb, list } from '../words'
import { flightStatus, row } from '../trials'
import { fetching, percent, preparing } from './first'
import { switchOff } from './mods'
import { goBack } from './updates'

/** What each kind of crash means, and what to try. The native side only knows which kind it was. */
const CRASHES: Record<string, [says: string, ...tries: string[]]> = {
  gpu: ['The graphics card stopped answering. This is a known problem, and it is not solved yet.', 'Play again. Often it stays away for a while.', 'If it keeps coming back, pick a smoother set of settings.', 'A newer or older graphics driver sometimes helps.'],
  'commit-limit': ['Windows ran out of memory to give.', 'Close the browser and other big programs.', 'Help has a check for this, with a fix.'],
  'llvm-memory': ['There was not enough memory to prepare what the game needed.', 'Close the browser and other big programs.', 'Help has a check for this, with a fix.'],
  agility: ['One of the Direct3D files is not right.', 'Install it again, under Runtimes.'],
  d3d12: ['Direct3D 12 could not start the way the game needs it.', 'Update your graphics driver.', 'Look through the checks in Help.'],
  dxr: ['The game could not use ray tracing on this card.', 'Update your graphics driver.', 'Look through the checks in Help.'],
  'game-build': ['Prosecco does not recognise this version of the game.', 'Check the game folder against your own copy.', 'See if there is an update.'],
  'http-init': ['A part of the game that talks to the internet could not start.', 'Check the game folder against your own copy.', 'See if there is an update.'],
  import: ['The game asked for something that was not there.', 'Check the game folder against your own copy.', 'See if there is an update.'],
  'malformed-image': ['The game’s program file could not be read.', 'Check the game folder against your own copy.'],
  'load-image': ['Windows could not load the game.', 'Check the game folder against your own copy.', 'See if a virus scanner took something away.'],
  panic: ['Prosecco itself tripped.', 'Play again.', 'If it happens twice, send us the report.'],
  archive: ['The game could not read one of its own files.', 'Check the game folder against your own copy.', 'Have Windows check that drive for errors.'],
  watchdog: ['The game waited too long for a picture.', 'Play again. What was prepared is kept.', 'Close other big programs first.'],
  'amd-compiler': ['It went wrong inside the AMD driver.', 'Update your graphics driver.', 'Pick a smoother set of settings.'],
  'nvidia-driver': ['It went wrong inside the NVIDIA driver, at a spot others have seen too.', 'Try another driver version.', 'Turn off frame generation for one drive.'],
  'frame-gen': ['It went wrong in the graphics driver, or in frame generation.', 'Turn off frame generation for one drive.', 'Update your graphics driver.'],
  stopped: ['Prosecco stopped before the game could start.', 'Look through the checks in Help.', 'See if there is an update.', 'If it happens again, send us the report. The reason is in it.'],
  instruction: ['The game asked your processor for something it cannot do.', 'Send us the report. It says which processor you have.'],
}
const UNKNOWN: [string, ...string[]] = ['The game closed by itself, and it did not leave much of a note.', 'Play again and see if it comes back.', 'If it happens in the same place, send us the report.']

function crashed(crash: Crash | null, message: string): Child {
  const [says, ...tries] = (crash && CRASHES[crash.id]) ?? UNKNOWN
  const { suspects } = ended
  const mods = state.config.launch.disableNativeMods ? [] : suspects
  const sure = mods.find(s => s.sure)
  const code = crash?.exitCode == null ? '' : `0x${(crash.exitCode >>> 0).toString(16).toUpperCase().padStart(8, '0')}`
  return [
    title(crash?.id === 'stopped' ? 'The game did not start.' : 'The game crashed.'),
    lead(sure ? `It went wrong inside a mod: ${sure.name}.` : says, !sure && crash?.confidence === 'unknown' && crash.id !== 'unknown' ? ' That is a guess.' : ''),
    crash?.said && h('p.note.copyable', null, 'In its own words: ', h('strong', null, crash.said)),
    h('ul.next', null, (sure ? ['Switch that mod off and play again.', 'See if its author has a newer one.'] : tries).map(t => h('li', null, t))),
    h('div.buttons', { style: 'margin-top:26px' }, main('Play again', play), line('Copy report', () => copy(api.crashReport(state.config), 'Copied. Nothing is sent anywhere unless you paste it.')), line('See the log', () => go('logs')), line('Close this', clearEnd)),
    mods.length > 0 && word(sure ? `${sure.name} can be switched off from here.` : `New since your last good drive: ${list(mods.map(s => s.name))}. That may be a coincidence.`,
      h('span.buttons', null, mods.filter(s => s.id).slice(0, 2).map(s => link(`Switch off ${s.name}`, () => switchOff(s.id!, s.name))), link('Start without mods', playWithoutMods))),
    state.kept && word(`${state.kept} is still on this PC, if it ran better there.`, link(`Go back to ${state.kept}`, goBack)),
    h('p.note.copyable', { style: 'margin-top:18px' }, 'Your saves are as the game last left them. ', code ? `Error ${code}.` : message),
  ]
}

function mentions(): Child {
  const { room, prepared, config } = state
  const { disableNativeMods } = config.launch
  const missing = missingParts().length
  const warning = [reflectionWarning(config.launch.beerMode), combinationWarning()].filter(Boolean).join(' ')
  return [
    warning && word(warning, link('Review settings', () => go('settings')), true),
    missing > 0 && word(`${count(missing, 'runtime')} your settings need ${missing === 1 ? 'is' : 'are'} not installed yet. Play installs ${missing === 1 ? 'it' : 'them'} first.`, link('Install now', () => go('parts'))),
    run.problem && word(run.problem, null, true),
    dlssStuck() && word('DLSS frame generation cannot run on this card without MFG Unlocker, a third-party plugin. FSR needs no plugin and makes 2x.',
      h('span.buttons', null, link('Use MFG Unlocker', () => set('frame_generator', 'mfg')), link('Use FSR', () => change({ values: { frame_generator: 'fsr', frame_generation: '2x' } })))),
    run.withoutBeer && word(`BEER could not start. Your reflection setting is unchanged. ${/DLSS RR/.test(run.withoutBeer) ? 'NVIDIA Ray Reconstruction was unavailable. Check your graphics driver before retrying.' : run.withoutBeer}`,
      link('Use standard from now on', () => { run.withoutBeer = undefined; void change({ launch: { beerMode: 'standard' } }) })),
    room?.low.includes('disk') && room.diskFreeGb !== null && word(`Only ${gb(room.diskFreeGb)} GB is free where the prepared files go. Prosecco likes about ${Math.ceil(room.diskNeedsGb)}.`, link('Use another drive', () => go('game')), true),
    room?.low.includes('memory') && room.memoryFreeGb !== null && word(`Only ${gb(room.memoryFreeGb)} GB of memory is free. Close a few things before you play.`, null, true),
    disableNativeMods && word('Mods are off.', link('Turn them back on', () => change({ launch: { disableNativeMods: false } }))),
  ]
}

async function askStop(): Promise<void> {
  if (await ask('Stop the game?', 'Everything since the game last saved is lost. Leaving from its own menu is kinder.', 'Stop it', 'Keep playing')) await stop()
}

function under(): Child {
  switch (run.stage) {
    case 'fetching': return [title('Installing a runtime.', 'huge'), lead('Your settings need it, and it is not here yet. The game starts right after.'), fetching(), h('div.buttons', { style: 'margin-top:26px' }, line('Stop', stopFetching))]
    case 'preparing': return [title('Preparing the game.', 'huge'), preparing(), h('div.buttons', { style: 'margin-top:26px' }, line('Stop', stop))]
    case 'starting': return [title(['One ', h('br'), 'moment.'], 'huge'), lead('The game is starting. The window can stay dark for a minute.'), h('div.buttons', { style: 'margin-top:28px' }, line('Stop', askStop))]
    case 'stopping': return [title('Closing.', 'huge'), lead('Giving the game a moment to put its things away.')]
    default: return [title(['Out for ', h('br'), 'a drive.'], 'huge'), lead('The glass stands still while the game has your graphics card.'), h('div.buttons', { style: 'margin-top:28px' }, line('Stop the game', askStop), line('Watch the log', () => go('logs')))]
  }
}

const TRIANGLE = h('svg', { width: 24, height: 26, viewBox: '0 0 24 26', 'aria-hidden': 'true' },
  h('path', { d: 'M2 2.2v21.600a1.200 1.200 0 0 0 1.800 1L22.400 14a1.200 1.200 0 0 0 0-2L3.800 1.200a1.200 1.200 0 0 0-1.800 1z', fill: 'currentColor' }))

export const home: Screen = {
  middle: true,
  plate() {
    if (run.stage === 'preparing') return percent()
    if (run.stage === 'playing') return 'Resting'
    const session = state.look?.session
    const { full } = state
    if (session && session.play.seconds >= 60 && session.usedMb && full?.vramGb) return `Last time ${Math.round(session.play.fps)} FPS, ${gb(session.usedMb / 1024)} of ${Math.round(full.vramGb)} GB`
    return state.fit?.card ? `On your ${state.fit.card}` : null
  },
  fill: () => run.stage === 'preparing' ? { level: 0.04 + 0.92 * (run.total ? run.done / run.total : 0) } : undefined,
  enter() {
    void lookBack()
    void seeRoom()
    void seeParts()
  },
  draw() {
    if (run.stage !== 'idle') return under()
    if (ended.crash) return crashed(ended.crash.crash, ended.crash.message)
    if (state.gameProblem) {
      return [title(['The game is ', h('br'), 'not there.'], 'huge'), lead(state.gameProblem), h('div.buttons', { style: 'margin-top:28px' }, main('Find it', () => go('find')), line('Pick the folder', () => go('game')))]
    }
    return [playPanel(() => play()), mentions()]
  },
}

// A local choice follows this installation across profile changes. Do not
// create a graphics profile or overwrite the user's tuning to select it.
let savingRenderer = false
async function chooseRenderer(native: boolean, key: 'nativeNvProfile' | 'nativeMemory' | 'nativePacing' | 'nativeStreaming' | 'nativeFgGrace' | 'nativeGiBudget' | 'nativeShade' | 'nativeForecast' | 'nativeRain' | 'treeTransitions' | 'reflectedShadows'): Promise<boolean> {
  if (savingRenderer || run.stage !== 'idle') return false
  const launch = state.config.launch
  if (!!launch[key] === native) return true
  const previous = !!launch[key]
  savingRenderer = true
  launch[key] = native
  draw()
  try {
    await keepConfig()
    return true
  } catch (error) {
    launch[key] = previous
    trouble(error)
    return false
  } finally {
    savingRenderer = false
    draw()
  }
}

const trials = [
  ["nativeMemory", "Lower memory use", "Keep fewer unused textures and returned streaming pages on constrained PCs. Driving back may reload textures."],
  ["nativePacing", "Frame pacing", "Reduce command-list lookups and count scheduling delays against the frame wait."],
  ["nativeStreaming", "Streaming priority", "Give idle and lowest-priority game threads, including background loaders, more CPU time. Check for stutter on busy streets."],
  ["nativeFgGrace", "Delay Streamline startup", "Wait for three seconds of usable frames before starting Streamline frame generation. Other frame generators are unaffected."],
  ["nativeGiBudget", "BEER light budget", "Limit bounced-light updates with Crisp, Raw or Max. Stock stays unchanged. Watch for delayed lighting."],
  ["nativeShade", "Natural shade", "Lift indirect light on partially shaded surfaces when both ray-traced lighting passes are available."],
  ["treeTransitions", "Tree transitions", "Experimental. Adjust how trees switch between distant and detailed models. Check for popping while driving."],
  ["reflectedShadows", "Reflected shadow filtering", "Experimental. Smooth shadow-like contrast in opaque reflections. Watch for lost detail on moving surfaces."],
  ["nativeForecast", "Seasonal weather variation", "Allow light mist near dawn or dusk and occasional showers in eligible seasons. Requires Dynamic weather fix."],
  ["nativeRain", "Timed rain repair", "Restore missing drops during timed rain transitions. Requires Rain fix."],
] as const

function renderer(): Child {
  const gpu = state.hw?.gpu
  const others = state.fit?.others ?? []
  const guidance = !gpu || maker(state.hw) === 'unknown'
    ? 'Your GPU is unknown. Check the active graphics device and driver in Windows; support cannot be confirmed here.'
    : /\bGTX\b/i.test(gpu)
      ? 'GTX cards do not support DLSS or Ray Reconstruction. Check DirectX 12 and ray tracing requirements for this game.'
      : maker(state.hw) === 'nvidia'
        ? 'DLSS and Ray Reconstruction require compatible NVIDIA hardware and drivers. Check their live state in F9/F10.'
        : 'DLSS and Ray Reconstruction need compatible NVIDIA hardware. Try the available upscaler for your GPU.'
  return h('section.renderer', null,
    h('p', { role: 'status' }, guidance),
    others.length > 0 && h('p', null, 'Multiple GPUs detected: ' + others.join(', ') + '. Confirm Windows is using the intended GPU.'),
    h('details', null, h('summary', null, 'Performance, lighting and weather trials (' + trials.filter(([key]) => state.config.launch[key]).length + ' active)'),
      h('p', null, 'You can turn individual changes off here. Restart the game to apply changes.'),
      ...trials.map(([key, label, note]) => h('div.v7-trial', null,
        h('button', { type: 'button', disabled: savingRenderer, 'aria-pressed': !!state.config.launch[key], onclick: () => chooseRenderer(!state.config.launch[key], key) },
          h('strong', null, label), h('span', null, state.config.launch[key] ? 'On' : 'Off')), h('p', null, note)))),
    maker(state.hw) === 'nvidia' && h('details', null, h('summary', null, 'NVIDIA driver profile (optional)'),
      h('p', null, 'Request a persistent 1 GiB shader heap override only when no profile exists. Windows may deny it. Turning this off leaves any saved profile in place.'),
      h('button', { type: 'button', disabled: savingRenderer, 'aria-pressed': !!state.config.launch.nativeNvProfile, onclick: () => chooseRenderer(!state.config.launch.nativeNvProfile, 'nativeNvProfile') }, state.config.launch.nativeNvProfile ? 'Disable automatic profile setup' : 'Enable automatic profile setup')),
    h('details', null, h('summary', null, 'Requirements and limits'),
      h('p', null, 'Native requires compatible DirectX 12 hardware and drivers, including Shader Model 6.6, binding tier 3, tiled resources tier 2, mesh shaders, enhanced barriers and DXR 1.1. Availability is checked at launch.')))
}

/** Never infer an applied preset from VRAM alone. */
export function playPanel(start: () => unknown): Child {
  const { fit, config, values, full } = state
  const match = fit && ([tier(fit), 8, 6] as Tier[]).find(n => preview(fit, n)?.rows.length === 0)
  const current = match !== undefined ? caption(match) + ' preset' : 'Custom graphics'
  const summary = [
    config.launch.resolution && sayValue('resolution', config.launch.resolution),
    values.upscaler && values.upscaler !== 'off' && [sayValue('upscaler', values.upscaler),
      values.upscaler_mode && sayValue('upscaler_mode', values.upscaler_mode)].filter(Boolean).join(' '),
    sayValue('beerMode', config.launch.beerMode),
    values.frame_generation && values.frame_generation !== 'off' &&
      [values.frame_generator && sayValue('frame_generator', values.frame_generator), sayValue('frame_generation', values.frame_generation)].filter(Boolean).join(' '),
  ].filter(Boolean).join(' · ')
  return h('section.play-panel', null,
    title('Play', 'play-heading'),
    h('p.play-status', null, h('strong', null, 'Play will check'), ' · Runtimes and shader preparation are checked at launch.'),
    h('div.start', null, h('button.main.play', { type: 'button', disabled: savingRenderer, onclick: start }, TRIANGLE, 'Play'),
      h('button.line.prepare-button', { type: 'button', disabled: savingRenderer, onclick: () => prepare(false) }, 'Prepare shaders')),
    h('p.prepare-hint', null, 'Prepare shaders before playing, or let Play handle preparation. Some pipelines may still compile during play.'),
    h('button.profile-card', { type: 'button', onclick: () => go('sets'), 'aria-label': 'Change profile, current profile ' + setName() },
      h('span', null, h('small', null, 'Active profile'), h('strong', null, setName())),
      h('span.change-profile', null, 'Change profile', icon('next', 14))),
    h('button.current-graphics', { type: 'button', onclick: () => go('fit'), 'aria-label': 'Graphics presets, ' + current },
      h('span', null, h('b', null, current), summary && h('small', null, summary)),
      h('span.edit-graphics', null, 'Change', icon('next', 15))),
    renderer(),
    full && full.vramGb > 0 && full.verdict !== 'unknown' &&
      h('p.capacity', { class: warnEstimate(full.vramGb, full.needsGb, full.lineGb) ? 'over' : '' },
        'Estimated VRAM · ' + gb(full.needsGb) + ' of ' + gb(full.vramGb) + ' GB',
        full.lineGb > 0 && full.needsGb > full.lineGb && ' · Above estimated target'),
    h('div.home-links', null,
      h('button.measure', { type: 'button', onclick: () => go('parts') }, 'Runtimes', icon('next', 14)),
      h('button.measure', { type: 'button', onclick: () => go('mods') }, icon('mods', 19), 'Mods')))
}
