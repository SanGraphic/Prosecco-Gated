// One setting as a line: its name, what it does, what it is, and the way back.
import { open } from '@tauri-apps/plugin-dialog'
import { ask, change, draw, go, keepConfig, putBack, remember, say, state, trouble, written } from '../core'
import { api } from '../api'
import { busy, installApex } from '../run'
import { CONSOLES, consoleNow, usePreset } from '../presets'
import { beerSr, maker, warpBlock } from '../parts'
import type { Child, VNode } from '../ui'
import { h } from '../ui'
import { choose, icon, link, pills, toggle } from '../view'
import { count, leaf } from '../words'
import { aboutOf, combinationWarning, reflectionWarning, changed, chosen, current, definition, idle, kindOf, mfgChoice, needsAddon, xeChoice, nameOf, numberOf, ofLaunch, optionsOf, outputOf, reflectionOverride, sayValue, standard, weighsOf } from './list'
import { formatVramDelta, isVramTracked, previewVramDeltaMib, vramDeltaMib, vramDeltasEnabled } from '../fits'

let switching = false

async function chooseStreamline(plugin: boolean): Promise<void> {
  if (switching || busy() || state.setup || !mfgChoice()) return
  const launch = state.config.launch
  if (plugin && (launch.dlssInt8 !== 'off' || state.values.neural_rendering === 'on')) {
    say('Turn off DLSS INT8 and Neural Rendering before choosing MFG Unlocker.')
    return
  }
  const ada = state.hw?.arch === 'ada'
  // RTX 20 and 30 have no DLSS generation without it, so plain DLSS never switches it off there.
  const unlocker = plugin || (needsAddon() && launch.useMfgUnlocker)
  const was = { values: { frame_generator: state.values.frame_generator ?? 'default', frame_generation: state.values.frame_generation ?? 'default' }, launch: { useMfgUnlocker: launch.useMfgUnlocker, xeMfg: !!launch.xeMfg } }
  const rate = was.values.frame_generation
  const times = ada && plugin && !['3x','4x'].includes(rate) ? '3x' : ada && !plugin ? '2x' : ['2x','3x','4x'].includes(rate) ? rate : '2x'
  switching = true
  try {
    await written()
    if (plugin) {
      const parts = await api.parts(state.config.paths.larpExe, true)
      state.parts = parts
      if (parts.anr === 'apex' || parts.anr === 'checkFiles') {
        say('Remove legacy ANR in Runtimes before selecting MFG Unlocker.', ['Runtimes', () => go('parts')])
        return
      }
      const source = launch.mfgUnlocker ? 'Your custom DLL takes priority. Only use a file you trust.' : 'The plugin and NVIDIA Streamline are available separately under Runtimes.'
      if (!await ask('Request DLSS + MFG Unlocker at ' + times + '?', 'This third-party plugin loads on the next supported launch. ' + source, 'Continue')) return
    }
    if (busy()) return
    const saved = await change({values: {frame_generator: 'dlss', frame_generation: times}, launch: {useMfgUnlocker:unlocker,xeMfg:false}})
    if (!saved) {
      if (state.config.launch.useMfgUnlocker !== was.launch.useMfgUnlocker) await change({launch:was.launch})
      return
    }
    say((plugin ? 'DLSS + MFG Unlocker' : 'DLSS via Streamline') + ' requested at ' + times + '. Check Runtimes before playing.', ['Undo', () => void change(was)])
  } catch (e) { trouble(e) }
  finally {switching=false;draw()}
}

async function chooseXe(): Promise<void> {
  if (switching || busy() || state.setup || !xeChoice()) return
  const launch = state.config.launch
  const rtx = maker(state.hw) === 'nvidia'
  if (!rtx && state.values.upscaler !== 'xess') {say('Choose XeSS upscaling first. FSR 2 cannot supply this generator.'); return}
  if (launch.mfgUnlocker || launch.dlssInt8 !== 'off' || state.values.neural_rendering === 'on' || state.values.frame_warp === 'on') {
    say('Remove the custom MFG path and turn off Frame Warp, DLSS INT8 and Neural Rendering first.')
    return
  }
  switching = true
  try {
    await written()
    const parts = await api.parts(state.config.paths.larpExe, true)
    state.parts = parts
    if (parts.anr && parts.anr !== 'missing') { say('Standalone XeMFG needs a folder without OptiScaler.'); return }
    const old = { values: { frame_generator: state.values.frame_generator ?? 'default', frame_generation: state.values.frame_generation ?? 'default' }, launch: { xeMfg: !!launch.xeMfg } }
    const rate = ['2x','3x','4x'].includes(old.values.frame_generation) ? old.values.frame_generation : '2x'
    if (!await ask('Try XeSS + MFG Unlocker at ' + rate + '?',
      'This third-party plugin will use ' + (rtx ? 'Streamline inputs' : 'XeSS upscaling inputs') + '. The launcher checks the official Intel files and copies them beside the plugin. Native frame generation stays off. Check the plugin menu for actual output.', 'Continue') || busy()) return
    if (await change({ values: {frame_generator:'xess', frame_generation:rate},launch:{xeMfg:true} })) {
      say('XeMFG requested. Check Runtimes before playing.', ['Undo', () => void change(old)])
    } else if (launch.xeMfg !== old.launch.xeMfg) await change({launch:old.launch})
  } catch (e) { trouble(e) }
  finally {switching=false;draw()}
}

async function chooseApex(): Promise<void> {
  if (busy() || switching || state.setup || !state.parts?.anrTrial) return
  const { launch } = state.config
  if (launch.mfgUnlocker || launch.dlssInt8 !== 'off' || state.values.neural_rendering === 'on' ||
      state.values.frame_warp === 'on' || ['reblur','reblur_rr'].includes(launch.beerMode)) {
    say('ANR needs Frame Warp, Neural Rendering, REBLUR and INT8 off. Clear any custom MFG path before selecting it.')
    return
  }
  switching = true
  try {
    const exe = state.config.paths.larpExe
    await written()
    const parts = state.parts = await api.parts(exe, true)
    if ((parts.anr && parts.anr !== 'missing') || parts.anrTrial === 'checkFiles') {
      say('Check your Apex installation in Runtimes first.', ['Runtimes', () => go('parts')])
      return
    }
    if (!await ask('Try Apex ANR 2×?', 'This installs Apex B20 and OptiScaler in a separate Native folder if needed. It uses DLSS frame generation inputs, switches off MFG and may affect Ray Reconstruction or pacing. Switching back removes the isolated package and retains a backup.', 'Use ANR')) return
    if (busy() || exe !== state.config.paths.larpExe) return
    if (parts.anrTrial !== 'apex' && !await installApex()) return
    if (state.parts?.anrTrial !== 'apex' || exe !== state.config.paths.larpExe) { say('ANR could not be verified. Check Runtimes.'); return }
    if (await change({values: {frame_generator: 'dlss', frame_generation: '2x'}, launch: {anrTrial:true, useMfgUnlocker:false, xeMfg:false}}))
      say('Apex ANR 2× requested. Restart through Play and check the generated frame count.')
  } catch (error) { trouble(error) }
  finally { switching = false; draw() }
}

export async function set(key: string, value: string | number | boolean | null): Promise<void> {
  if (state.config.launch.anrTrial && (key === 'frame_generator' || key === 'frame_generation') && busy()) {
    say('Close the game before switching away from ANR.'); return
  }
  if (key === 'beerMode' && typeof value === 'string' && value !== 'standard') {
    const incompatible = idle(key)
    if (incompatible) { say(incompatible); return }
    const warning = reflectionWarning(value)
    if (warning && !await ask('Save ' + sayValue(key, value) + '?', warning + ' Restart through Play and check F10.', 'Save anyway')) return
  }
  if (key === 'frame_generator' && value === 'xemfg') return chooseXe()
  if (key === 'frame_generator' && value === 'mfg') return chooseStreamline(true)
  if (key === 'frame_generator' && value === 'dlss' && !state.setup && mfgChoice() && state.parts?.anr !== 'apex') return chooseStreamline(false)
  if (key === 'frame_generator' && value === 'anr') return chooseApex()
  if (key === 'frame_generator' && state.config.launch.xeMfg) {
    const was = state.values.frame_generator ?? 'default'
    if (await change({ values: { frame_generator: String(value) }, launch: { xeMfg: false } })) {
      say('XeMFG disabled for the next launch.', ['Undo', () => void change({ values: {frame_generator:was},launch:{xeMfg:true} })])
    }
    return
  }
  const enable = key === 'frame_warp' && value === 'on'
  if (enable || (key === 'reflex' && value === 'off' && state.values.frame_warp === 'on')) {
    const block = enable && warpBlock(state.hw, state.config, state.values)
    if (block) { say(block); return }
    const before = { reflex: state.values.reflex ?? 'default', frame_warp: state.values.frame_warp ?? 'default' }
    const values = enable
      ? { reflex: before.reflex === 'boost' ? 'boost' : 'on', frame_warp: 'on' }
      : { reflex: 'off', frame_warp: 'off' }
    if (await change({ values }) && !state.setup) {
      say(enable ? 'Reflex Low Latency and Frame Warp requested. Check Runtimes before playing.' : 'Reflex and Frame Warp switched off.',
        ['Undo', () => void change({ values: before })])
    }
    return
  }
  const warning = combinationWarning(key, value)
  const was = current(key)
  const put = (to: typeof value) => ofLaunch(key) ? change({ launch: { [key]: to } }) : change({ values: { [key]: String(to) } })
  if (!await put(value)) return
  if (warning && ['frame_generation','frame_generator','frame_warp','neural_rendering','dlssInt8','useMfgUnlocker'].includes(key)) {
    say(warning, ['Undo', () => void put(was)])
    return
  }
  if (!state.setup && key === 'beerMode' && typeof value === 'string' && value !== 'standard') {
    const effect = beerSr(value) ? 'off' : 'on'
    say(sayValue(key, value) + ' uses DLSS with Ray Reconstruction ' + effect + '. Your Standard settings are saved. Restart through Play.', ['Undo', () => void put(was)])
    return
  }
  // While setting up nothing has started yet, and the arrow beside it undoes it.
  if (!state.setup) say(`${nameOf(key)}: saved. It counts from the next start.`, ['Undo', () => void put(was)])
}

/** Back to how they came, all in one go. */
export async function reset(keys: string[]): Promise<void> {
  const was = remember()
  const [launch, values] = [keys.filter(ofLaunch), keys.filter(key => !ofLaunch(key))]
  if (await change({ values: Object.fromEntries(values.map(key => [key, 'default'])), launch: Object.fromEntries(launch.map(key => [key, standard(key)])) })) {
    say(`${count(keys.length, 'setting')} back to how ${keys.length === 1 ? 'it' : 'they'} came.`, ['Undo', () => void putBack(was)])
  }
}

/** Marks what was searched for. */
export function lit(text: string, wanted: string[]): Child {
  if (!wanted.length) return text
  const pattern = wanted.map(term => term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')
  return text.split(new RegExp(`(${pattern})`, 'gi')).map((part, i) => i % 2 ? h('mark', null, part) : part)
}

let sliding: { key: string; at: number } | undefined
let hovered: { key: string; value: string } | undefined

function hoverOption(key: string, value: string): void {
  if (hovered?.key === key && hovered.value === value) return
  hovered = { key, value }
  draw()
}

function clearHover(key: string): void {
  if (hovered?.key !== key) return
  hovered = undefined
  draw()
}

function vramDeltaPill(key: string): Child {
  if (!vramDeltasEnabled() || !isVramTracked(key)) return null
  const res = outputOf()
  const isHovered = hovered?.key === key
  const isSliding = sliding?.key === key
  let candidate: string
  if (isHovered) {
    candidate = hovered!.value
  } else if (isSliding) {
    const d = definition(key)
    candidate = d?.choices[sliding!.at] ?? String(chosen(key))
  } else {
    candidate = key === 'resolution' ? `${res[0]}x${res[1]}` : String(chosen(key))
  }

  let delta: number | null
  let suffix = ''
  if (isHovered || isSliding) {
    delta = previewVramDeltaMib(key, candidate, res)
  } else {
    delta = vramDeltaMib(key, 'default', candidate, res)
    if (delta !== null && delta !== 0) suffix = ' vs default'
  }
  if (delta === null) return null

  const label = `${formatVramDelta(delta)}${suffix}`
  const toneStyle = delta < 0
    ? 'color:#6EE7B7;background:rgba(34,197,94,0.14);border:1px solid rgba(110,231,183,0.35)'
    : delta > 0
      ? 'color:#FF9A85;background:rgba(255,154,133,0.14);border:1px solid rgba(255,154,133,0.35)'
      : 'color:var(--muted);background:var(--card);border:1px solid var(--line)'
  return h('span.vram-delta', {
    'data-vram-delta': String(delta),
    style: `display:inline-flex;align-items:center;padding:2px 9px;border-radius:999px;font-size:12px;font-weight:600;font-variant-numeric:tabular-nums;white-space:nowrap;${toneStyle}`,
    title: 'Estimated local VRAM delta before Apply',
  }, label)
}

function slide(key: string, disabled: boolean): VNode {
  const { choices, defaultDetail } = definition(key)!
  const now = String(current(key))
  const at = sliding?.key === key ? sliding.at : choices.indexOf(now === 'default' ? defaultDetail ?? '' : now)
  // Where the game's own value is not known the handle rests in the middle.
  const index = at < 0 ? Math.round((choices.length - 1) / 2) : at
  const text = sliding?.key === key || now !== 'default' ? sayValue(key, choices[index]) : defaultDetail && at >= 0 ? sayValue(key, defaultDetail) : 'Default'
  return h('span.slide', null,
    h('input', {
      type: 'range', min: 0, max: choices.length - 1, step: 1, value: String(index), disabled, 'aria-label': nameOf(key), 'aria-valuetext': text,
      style: `--at:${(index / (choices.length - 1)) * 100}%`,
      oninput: (e: Event) => { sliding = { key, at: Number((e.target as HTMLInputElement).value) }; draw() },
      onchange: (e: Event) => { sliding = undefined; void set(key, choices[Number((e.target as HTMLInputElement).value)]) },
      onmouseleave: () => { if (sliding?.key === key) { sliding = undefined; draw() } },
    }), h('output', null, text))
}

function number(key: string, disabled: boolean): VNode {
  const { unit, empty, step = 1 } = numberOf(key)
  return h('span.slide', null, h('input', {
    type: 'number', step: key === 'mipBias' ? step : 'any', min: key === 'mipBias' ? null : key === 'dstorageCacheGb' ? 0 : 1, placeholder: empty, disabled,
    value: current(key) === null ? '' : String(current(key)), 'aria-label': unit ? `${nameOf(key)}, in ${unit}` : nameOf(key),
    onchange: (e: Event) => {
      const field = e.target as HTMLInputElement
      const typed = field.value.trim()
      const value = Number(typed)
      const whole = key === 'mipBias' ? value : Math.round(value)
      if (typed === '' && field.validity.valid) void set(key, null)
      else if (typed !== '' && Number.isFinite(value) && (key === 'mipBias' ? Math.abs(value) <= 8 : whole >= (key === 'dstorageCacheGb' ? 0 : 1))) void set(key, whole)
      else { field.value = current(key) === null ? '' : String(current(key)); say('That number does not work here, so nothing was changed.') }
    },
  }), unit)
}

function control(key: string, disabled: boolean): Child {
  const name = nameOf(key)
  // PS5 Pro is not a console of the engine's own but Series X with more detail, so it takes a preset.
  if (key === 'console') return pills(name, consoleNow(), CONSOLES.map(p => ({ value: p.id, label: p.short })), id => usePreset(CONSOLES.find(p => p.id === id)!), disabled)
  switch (kindOf(key)) {
    case 'slide': return slide(key, disabled)
    case 'number': return number(key, disabled)
    case 'switch': {
      const now = current(key)
      const base = definition(key)?.defaultDetail
      const on = typeof now === 'boolean' ? now : (now === 'default' ? base : now) === 'on'
      const node = toggle(name, on, to => set(key, typeof now === 'boolean' ? to : (to ? 'on' : 'off') === base ? 'default' : to ? 'on' : 'off'), disabled)
      if (!disabled && isVramTracked(key)) {
        const nextVal = on ? 'off' : 'on'
        Object.assign(node.props, {
          onmouseenter: () => hoverOption(key, nextVal),
          onfocus: () => hoverOption(key, nextVal),
          onmouseleave: () => clearHover(key),
          onblur: () => clearHover(key),
        })
      }
      return node
    }
    case 'file': return link(current(key) ? leaf(String(current(key))) : 'Pick a file', async () => {
      const path = await open({ title: name, filters: [{ name: 'DLL', extensions: ['dll'] }] })
      if (typeof path === 'string') void set(key, path)
    }, { disabled })
    default: {
      const options = optionsOf(key)
      const short = options.length <= 4 && options.reduce((all, o) => all + o.label.length, 0) <= 25
      if (short) {
        const node = pills(name, chosen(key), options, to => set(key, to), disabled)
        if (isVramTracked(key)) {
          for (const kid of node.kids) {
            if (typeof kid === 'object' && kid && 'props' in kid) {
              const val = String(kid.key ?? '')
              Object.assign(kid.props, {
                onmouseenter: () => hoverOption(key, val),
                onfocus: () => hoverOption(key, val),
                onmouseleave: () => clearHover(key),
                onblur: () => clearHover(key),
              })
            }
          }
        }
        return node
      }
      const res = outputOf()
      const withDeltas = isVramTracked(key) && vramDeltasEnabled()
        ? options.map(o => {
          const d = previewVramDeltaMib(key, o.value, res)
          return d !== null && d !== 0 ? { ...o, label: `${o.label} (${formatVramDelta(d)})` } : o
        })
        : options
      return choose(name, chosen(key), withDeltas, to => set(key, to), disabled)
    }
  }
}

const MUCH = ['', 'a little', 'some', 'a lot']

/** What it weighs on: dots to look at, words to hear. */
function weight(key: string): Child {
  const weighs = weighsOf(key)
  return weighs.length > 0 && h('p.weighs', { role: 'img', 'aria-label': `Costs ${weighs.map(([what, n]) => `${what} ${MUCH[n]}`).join(', ')}`, title: 'What it costs, from one dot to three' },
    'Cost', weighs.map(([what, n]) => h('span', { key: what }, what, [1, 2, 3].map(i => h('i', { class: i <= n ? 'on' : '' })))))
}

export function setting(key: string, wanted: string[] = []): VNode {
  const why = idle(key)
  // What is on although it does nothing can still be turned off.
  const forced = reflectionOverride(key)
  const own = forced === undefined && changed(key)
  const about = why ?? aboutOf(key)
  return h('li.row.set', { key, class: why ? 'off' : '' },
    h('div', null, h('strong', null, lit(nameOf(key), wanted), own && h('i', null, 'changed')), about && h('p', null, lit(about, wanted)), weight(key)),
    h('div.side', null,
      vramDeltaPill(key),
      own && h('button.reset', { type: 'button', 'aria-label': `Put back: ${nameOf(key)}`, title: 'Back to how it came', onclick: () => key === 'console' ? usePreset(CONSOLES[0]) : set(key, standard(key)) }, icon('undo')),
      forced === undefined ? control(key, !!why && !own) : h('strong', null, sayValue(key, forced))))
}

/** For what is neither in the start options nor in the game's file. */
export async function setConfig(key: string, value: unknown): Promise<void> {
  state.config[key] = value
  draw()
  await keepConfig()
}
