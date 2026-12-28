// Which parts from other makers these settings and this card need. The rules
// follow what the native side loads at a start (process/runtimes.rs).
import type { Config, Hardware, Part, Values } from './types'

export function maker(hw?: Hardware): 'nvidia' | 'amd' | 'intel' | 'unknown' {
  switch (hw?.vendorId) {
    case 0x10de: return 'nvidia'
    case 0x1002: return 'amd'
    case 0x8086: return 'intel'
  }
  const name = hw?.gpu ?? ''
  if (/nvidia|geforce|rtx|gtx/i.test(name)) return 'nvidia'
  if (/amd|radeon/i.test(name)) return 'amd'
  if (/intel|\barc\b/i.test(name)) return 'intel'
  return 'unknown'
}

/** Performance and standalone REBLUR use DLSS SR without Ray Reconstruction. */
export const beerSr = (mode: string): boolean => mode === 'performance' || mode === 'reblur'
export const beerOn = ({ beerMode }: Pick<Config['launch'], 'beerMode'>): boolean => ['lite', 'beer', 'plus', 'performance', 'adaptive', 'reblur', 'reblur_rr'].includes(beerMode)

const MULTIPLE = ['2x', '3x', '4x']

/** A saved request can be paused by a different preset. Keep the DLL optional then. */
export function warpBlock(hw: Hardware | undefined, config: Config, values: Values): string | undefined {
  if (hw && (maker(hw) !== 'nvidia' || /\bGTX\b/i.test(hw.gpu ?? ''))) return 'Requires a GeForce RTX GPU.'
  if (values.upscaler === 'off' && !beerOn(config.launch)) return 'Choose DLSS, FSR or XeSS upscaling first.'
  if (MULTIPLE.includes(values.frame_generation ?? '') && ['fsr', 'xess'].includes(values.frame_generator ?? '')) {
    return 'Turn off XeSS or FSR frame generation first. You can keep upscaling on.'
  }
}

/** What makes DLSS frame generation work on this card, if anything has to. */
function hook(arch: string | undefined, int8: boolean, times: string, generator: string, openNr: boolean): 'unlocker' | 'int8' | 'none' {
  const on = MULTIPLE.includes(times)
  const dlss = ['default', 'dlss'].includes(generator)
  if (arch === 'ada') return dlss && on && times !== '2x' ? 'unlocker' : 'none'
  if (arch !== 'ampere' && arch !== 'turing') return 'none'
  if (dlss && on) return int8 ? 'int8' : 'unlocker'
  // It stands by while XeSS is not in charge, so that F10 can turn it on.
  if (generator === 'xess' && on) return 'none'
  if (int8) return 'int8'
  return openNr ? 'none' : 'unlocker'
}

export function needed(hw: Hardware | undefined, config: Config, values: Values, apex = false): Set<string> {
  const { launch } = config
  const rtx = maker(hw) === 'nvidia'
  const own = rtx ? 'dlss' : 'fsr'
  const pick = (value: string | undefined) => !value || (!rtx && value === 'dlss') ? own : value
  const beer = rtx && beerOn(launch)
  const up = beer ? 'dlss' : pick(values.upscaler)
  const generator = pick(values.frame_generator)
  const times = values.frame_generation ?? 'off'
  const int8 = launch.dlssInt8 !== 'off'
  const out = new Set(['agility', 'sdl'])
  if (up !== 'off') out.add(up)
  if (up === 'dlss') {
    if (!beerSr(launch.beerMode) && (beer || values.ray_reconstruction === 'on')) out.add('dlss-rr')
    if (int8) out.add('dlss-int8')
  }
  if (rtx && values.frame_warp === 'on' && !warpBlock(hw, config, values)) out.add('dlss-latewarp')
  if (times !== 'off') out.add(generator === 'dlss' ? 'streamline' : generator)
  if (launch.xeMfg && generator === 'xess' && MULTIPLE.includes(times)) {
    out.add('mfg').add('xess')
    if (rtx) out.add('streamline')
  }
  if (rtx) {
    const neural = values.neural_rendering === 'on'
    // NVIDIA's own file only takes RTX 50. The others get the build its checksum is known of (dlss/nr/runtime.rs).
    if (neural && up !== 'off') out.add(hw?.arch === 'blackwell' ? 'dlss-nr' : 'dlss-nr-compat')
    const with_ = apex ? 'none' : hook(hw?.arch, int8, times, generator, neural)
    if (with_ === 'int8') out.add('streamline').add('dlss-int8')
    if (with_ === 'unlocker' && launch.useMfgUnlocker) {
      out.add('streamline')
      if (!launch.mfgUnlocker) out.add('mfg')
    }
  }
  return out
}

/** Whether the frame generation unlocker gets loaded, which the unofficial Neural Rendering does not run beside. */
export function unlocks(hw: Hardware | undefined, { launch }: Config, values: Values): boolean {
  return maker(hw) === 'nvidia' && launch.useMfgUnlocker
    && hook(hw?.arch, launch.dlssInt8 !== 'off', values.frame_generation ?? 'off', values.frame_generator ?? 'default', values.neural_rendering === 'on') === 'unlocker'
}

/** Those of them that are not there yet. A part that is there but unknown may be one a person put in on purpose. */
export function toFetch(parts: Part[], wanted: Set<string>): Part[] {
  return parts.filter(part => wanted.has(part.id) && part.status === 'Missing')
}

const NAMES: Record<string, [name: string, about: string]> = {
  agility: ['Direct3D 12', 'From Microsoft. The game draws with it.'],
  sdl: ['SDL', 'For the window and your controller.'],
  dlss: ['DLSS', 'From NVIDIA. Draws fewer pixels and fills in the rest.'],
  'dlss-rr': ['DLSS Ray Reconstruction', 'From NVIDIA. Cleans up reflections and shadows.'],
  'dlss-latewarp': ['Reflex 2 Frame Warp', 'Experimental on RTX. Updates the camera just before display. Regular Reflex works without this download.'],
  'dlss-int8': ['DLSS INT8', 'Faster DLSS for RTX 20 and 30 cards.'],
  'dlss-nr': ['DLSS 5 Neural Rendering', 'NVIDIA’s own file for RTX 50 cards, from the dlss-unlocked project. One download of 745 MB.'],
  'dlss-nr-compat': ['DLSS 5 Neural Rendering (openNR)', 'An unofficial build for RTX 20, 30 and 40 cards, from the dlss-unlocked project and not signed by NVIDIA. One download of 745 MB.'],
  fsr: ['FSR', 'From AMD. Upscaling and frame generation for nearly every card.'],
  xess: ['XeSS', 'From Intel. Upscaling and frame generation for nearly every card.'],
  streamline: ['NVIDIA Streamline (DLSS Frame Generation)', 'NVIDIA Streamline for DLSS frame generation. Also needed with MFG Unlocker.'],
  mfg: ['MFG Unlocker', 'Third-party add-on for DLSS frame generation on RTX 20/30 and 3× or 4× on RTX 40.'],
}

export const partName = (part: Pick<Part, 'id' | 'title'>): string => NAMES[part.id]?.[0] ?? part.title
export const partAbout = (part: Pick<Part, 'id' | 'detail'>): string => NAMES[part.id]?.[1] ?? part.detail
