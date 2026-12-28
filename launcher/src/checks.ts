// The checks of this PC, in the launcher's own words. The native side finds
// out and fixes; what it says about it is for logs, and names menus of old.
import type { Check } from './types'

/** Answered elsewhere: the settings have their own fit check, and one is a mere note. */
export const DROPPED = new Set(['preset', 'nvprofile'])

const NAMES: Record<string, string> = {
  cpu: 'Processor', gamefiles: 'Game files', shaders: 'Prosecco’s own shader files', pagefile: 'Spare memory on disk', dxr: 'Ray tracing',
  gpu: 'Graphics card', driver: 'Graphics driver', gpupref: 'The right graphics card', hags: 'Windows graphics scheduling',
  memory: 'Memory and disk space', remappers: 'Controller programs', overlays: 'Programs that draw over games',
}

export const nameOf = (check: Pick<Check, 'id' | 'title'>): string => NAMES[check.id] ?? check.title

export const FIXES: Record<string, string> = { driver: 'Get the newest one', gpupref: 'Use the fast one', hags: 'Turn it on', shaders: 'Take them out' }

/** "DS4Windows is", "DS4Windows, reWASD are" */
function running(detail: string): string {
  const names = detail.split(' running')[0]
  return `${names} ${names.includes(',') ? 'are' : 'is'}`
}

const number = (text: string, after: RegExp): string | undefined => text.match(after)?.[1]

/** What is the matter, and what it does to the game. */
export function said({ id, status, detail, pendingRestart, restore, guide }: Pick<Check, 'id' | 'status' | 'detail'> & Partial<Check>): string {
  const wrong = status === 'bad' || status === 'warn'
  switch (id) {
    case 'gamefiles': {
      const missing = number(detail, /^Missing: (.+?)\. Re-copy/)
      if (missing) return `These are missing: ${missing}. Copy the game over again.`
      if (/^Choose the game folder/.test(detail)) return 'Pick the game folder first. It is under Settings.'
      if (wrong) return `The game’s program file could not be read. Copy the game over again.`
      break
    }
    case 'shaders':
      if (/foreign|unrecognized/i.test(detail)) {
        const n = number(detail, /Found (\d+)/)
        return `${n === '1' ? 'A file' : `${n ?? 'Some'} files`} in the shader-replace folder did not come with Prosecco. Those of other projects can turn the world black.`
      }
      if (wrong) return 'Some are missing or damaged. Unpack Prosecco again, over this one, or install the update again.'
      break
    case 'pagefile': {
      if (pendingRestart) return restore ? 'Changed. Restart Windows for it to count.' : 'Put back. Restart Windows for it to count.'
      const why = 'Windows uses it when memory runs out. Without enough of it the game closes by itself.'
      if (/^Turned off/.test(detail)) return `It is switched off. ${why}`
      const most = number(detail, /up to (\d+) GB/)
      if (wrong && most) return `It may only grow to ${most} GB. ${why}`
      const free = detail.match(/only ([\d.]+) GB free on (\w)/)
      if (wrong && free) return `Drive ${free[2]} has only ${free[1]} GB left for it. ${why}`
      if (guide) return 'It is set up in a way Prosecco leaves alone. Have a look yourself, if the game closes by itself.'
      if (restore) return 'Changed by Prosecco, and in use.'
      break
    }
    case 'dxr': {
      if (/launch settings/.test(detail)) return 'Turned off for this start, so the light is simpler.'
      if (/profile/i.test(detail) && wrong) return 'The NVIDIA driver has it switched off for this game. The city is lit with it, so it has to be on.'
      if (wrong) return 'This card, or its driver, does not offer what the game needs. The city is lit with it.'
      if (guide) return `Could not be checked. ${detail.match(/0x[0-9A-F]{8}/i)?.[0] ?? ''}`.trim()
      if (restore) return 'Turned on by Prosecco, and in use.'
      break
    }
    case 'gpu':
      if (wrong || /Experimental/.test(detail)) return `${detail.split(' · ')[0]}. Prosecco has seen little of cards like this one.`
      break
    case 'driver': {
      const version = number(detail, /Version ([\d.]+\d)/)
      if (wrong) return `You have ${version ?? 'an older one'}. Newer ones have fixes this game needs.`
      break
    }
    case 'gpupref': if (wrong) return 'This PC has two, and Windows may give the game the slow one.'; break
    case 'hags':
      if (/inactive/.test(detail)) return 'It is switched on, but not working yet. Restart Windows.'
      if (wrong) return 'It is off. DLSS Frame Generation does not work without it.'
      break
    case 'memory': {
      if (!wrong) break
      const ram = number(detail, /^(\d+) GB RAM: /)
      const free = number(detail, /Only (\d+) GB free/)
      return [ram && `This PC has ${ram} GB of memory, and the game likes 16. Close other programs while you play.`,
        free && `Only ${free} GB is free on the drive with the prepared files. Keep 20 free.`].filter(Boolean).join(' ')
    }
    case 'remappers': if (wrong) return `${running(detail)} running. That can swap buttons, or press each one twice. Close it while you play.`; break
    case 'overlays': if (wrong) return `${running(detail)} running. That can upset frame generation, or cost speed. Close it if you have trouble.`; break
  }
  return detail
}

const DISK = [
  'Press the Windows key and R, type SystemPropertiesPerformance and press Enter.', 'Open Advanced, then Change under Virtual memory.',
  'Pick a drive with plenty of room, then System managed size, then Set and OK.', 'Restart Windows.',
]

/** What a person can do by hand, where Prosecco should not. */
export const GUIDES: Record<string, string[]> = {
  'pagefile-manual': DISK,
  'pagefile-no-drive': ['Make about 30 GB free on one of your drives. After that Prosecco can do the rest, or you can:', ...DISK],
  'dxr-recheck': ['Install the newest graphics driver and restart Windows.', 'Press Check again.', 'Still nothing? Send us the report.'],
  'dxr-driver': ['Install the newest graphics driver.', 'In Windows Settings, go to System, Display, Graphics and set prosecco.exe to High performance.', 'Start Prosecco again.'],
  'dxr-nvidia-manual': ['Open NVIDIA Profile Inspector and find the profile with prosecco.exe in it.', 'Find DXR (0x00DE429A) and write down what it says now.', 'Set it to 1 for that profile alone and press Apply changes.', 'Close Prosecco and start it again.'],
}

const OUTCOMES: Record<string, string> = {
  cancelled: 'Nothing was changed.',
  stale: 'Something changed in the meantime, so nothing was done. Try once more.',
  notApproved: 'Something changed in the meantime, so nothing was done. Try once more.',
  busy: 'Prosecco is busy with something else. Try again in a moment.',
  conflict: 'Something else changed this setting, so Prosecco left it alone.',
  outstanding: 'An earlier change is still in place. Put that back first.',
  nothingToRestore: 'There is nothing to put back.',
  backupFailed: 'It could not be written down how it was, so nothing was changed.',
  denied: 'Windows did not allow it. Nothing was changed.',
  writeFailed: 'Windows refused. Nothing was changed.',
  readFailed: 'Prosecco could not read how it is now, so nothing was changed.',
  timeout: 'Windows took too long to answer. Check again before you try once more.',
}

export function outcomeText(id: string, restore: boolean, outcome: string, code: number | null): { text: string; bad: boolean } {
  if (outcome === 'configured' || outcome === 'restored') {
    return { text: `${restore ? 'Put back' : 'Done'}. ${id === 'pagefile' ? 'Restart Windows for it to count.' : 'It counts from the next start of the game.'}`, bad: false }
  }
  if (outcome === 'verifyFailed' || outcome === 'verifyUnknown') return { text: 'It was written, but Prosecco could not see it back. Check again before you play.', bad: true }
  return { text: OUTCOMES[outcome] ?? `It could not be started, so nothing was changed. Error ${code ?? 'unknown'}.`, bad: outcome !== 'cancelled' && outcome !== 'nothingToRestore' }
}
