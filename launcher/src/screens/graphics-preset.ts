import { back, draw, go, onLeave, seeFit, state } from '../core'
import { applyProfile, caption, estimate, preview, tier, warnEstimate, type Tier } from '../graphics-preset'
import { busy } from '../run'
import { sayValue } from '../settings/list'
import type { FitCheck, HowFull } from '../types'
import { h, type Child } from '../ui'
import { link, main, note } from '../view'
import { gb } from '../words'

let choice: Tier | undefined
let saving = false
let quote: { key: string; result?: HowFull | null } | undefined

export function beginGraphics() {
  choice = undefined
  quote = undefined
  onLeave(() => { choice = undefined; quote = undefined })
  if (!state.fit) void seeFit()
}

export function cardLabel(fit: FitCheck) {
  return [fit.card || 'Graphics card', fit.vramGb && fit.vramGb + ' GB'].filter(Boolean).join(' · ')
}

export function graphicsPanel(onApplied: () => void = () => {}): Child {
  const fit = state.fit
  if (!fit) return note('Checking the graphics card. ', link('Check again', () => void seeFit()))
  const match = tier(fit)
  const selected = choice !== undefined && choice >= 6 && choice <= match ? choice : match
  const p = preview(fit, selected)
  if (!p) return note('No graphics profiles were found. Use the manual settings.')
  const { target: { launch, values: v }, rows, changes } = p
  const options: Tier[] = match < 6 ? [match] : [6, 8, 12]
  const key = JSON.stringify([selected, fit.card, fit.lineGb, state.config.launch, state.values, changes])
  if (quote?.key !== key) {
    const mine: NonNullable<typeof quote> = { key }
    quote = mine
    void estimate(changes).catch(() => null).then(result => {
      if (quote === mine) { mine.result = result; draw() }
    })
  }
  const full = quote.result
  const line = Math.min(...[fit.lineGb, full?.lineGb].filter((n): n is number => !!n && n > 0))
  const known = full && full.needsGb > 0 && Number.isFinite(line)
  const over = known && warnEstimate(full.vramGb, full.needsGb, line)
  const item = (label: string, val: string) => h('div', { key: label }, h('dt', null, label), h('dd', null, val))
  const value = (k: string) => sayValue(k, changes.values?.[k] ?? v[k] ?? (p.target.memoryOnly ? state.values[k] : undefined) ?? 'default')
  const selectedValue = (k: string) => changes.values?.[k] ??
    (state.values[k] && state.values[k] !== 'default' ? state.values[k] : v[k])
  const fg = selectedValue('frame_generation')
  const gen = selectedValue('frame_generator')
  const apply = async () => {
    if (saving || busy()) return
    if (!rows.length && state.place === 'fit') { onApplied(); return }
    saving = true
    draw()
    try {
      if (await applyProfile(p) && (state.place === 'settings' || state.place === 'fit')) onApplied()
    } finally {
      saving = false
      draw()
    }
  }
  const requiresShaders = changes.launch.console !== undefined
  return h('section.gfx', { key: 'graphics-presets', 'aria-label': 'Full graphics presets' },
    h('div.gfx-title', null, h('h2', null, 'Graphics preset'), h('span', null, cardLabel(fit))),
    h('div.gfx-options', { role: 'group', 'aria-label': 'Graphics card memory' }, options.map(n =>
      h('button', { key: String(n), type: 'button', 'aria-pressed': n === selected,
        disabled: n > match || saving, onclick: () => { choice = n; draw() } },
        h('b', null, caption(n)), h('small', null, n === 0 ? 'Conservative' : n === match ? (state.setup ? 'Recommended' : 'For your GPU') : n > match ? 'Needs more VRAM' : 'Lighter')))),
    h('div.gfx-body', { 'aria-live': 'polite' },
      h('dl', null,
        item('Resolution', sayValue('resolution', launch.resolution!)),
        item('Upscaling', value('upscaler') + ' ' + value('upscaler_mode')),
        item('Reflections', sayValue('beerMode', launch.beerMode!)),
        item('Frame generation', fg === 'off' ? 'Off' : [gen && sayValue('frame_generator',gen), sayValue('frame_generation',fg ?? 'default')].filter(Boolean).join(' ')),
        item('Textures', value('texture_detail')),
        item('Texture streaming', value('texture_streaming_quality')),
        item('Draw distance', value('draw_scale')),
        item('Crowds / traffic', value('crowd_density') + ' / ' + value('traffic_density')),
        item('Texture pool', launch.streamBudget ? launch.streamBudget + ' MiB' : 'Auto')),
      known ? h('p.gfx-memory', { class: over ? 'warn' : '' },
        'Estimated ' + gb(full.needsGb) + ' GB · target ' + gb(line) + ' GB',
        over && h('strong', null, 'Over target. Busy areas may stutter.'))
        : note(full === undefined ? 'Checking memory use…' : 'Memory use could not be estimated.'),
      p.target.memoryOnly && note('Keeps your manual scene settings and VRAM limit.'),
      fg === '2x' && note('2× adds displayed frames when the selected runtime is available. Your real FPS is shown separately.'),
      !p.target.memoryOnly && fit.heldBack && note('Crowd and traffic settings account for your CPU and available RAM.'),
      fit.rayTracing === false && note('This card may lack the ray tracing support the game needs.'),
      requiresShaders && note('This changes the console base to Series S. You may need to prepare shaders again.'),
      rows.length > 0 && h('details.gfx-list', { key: 'changes-' + selected },
        h('summary', null, 'See all ' + rows.length + ' changes'),
        h('ul', null, rows.map(([label, from, to]) => h('li', null, h('span', null, label),
          h('span', null, from, ' to ', h('strong', null, to))))))),
    h('div.buttons', null, main(saving ? 'Applying…' : rows.length ? 'Apply ' + caption(selected) :
      state.place === 'fit' ? (state.setup ? 'Continue' : 'Done') : 'Already applied', apply,
      { disabled: (!rows.length && state.place !== 'fit') || saving || busy() || (!!rows.length && full === undefined) }),
      !!rows.length && (state.setup ? link('Keep current settings', () => go('ready'), { disabled: saving }) :
        state.place === 'fit' && link('Cancel', back, { disabled: saving }))),
    busy() && note('Close the game before applying a graphics preset.'))
}
