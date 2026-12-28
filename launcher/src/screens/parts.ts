// The runtimes: what the game runs on and Prosecco may not hand out itself.
import { open } from '@tauri-apps/plugin-dialog'
import { api } from '../api'
import { ask, go, say, state, trouble, change } from '../core'
import { partAbout, partName, warpBlock } from '../parts'
import { openSettings } from './settings'
import { busy, install, installApex, missingParts, run, seeParts, stopFetching, wantedParts } from '../run'
import type { Screen } from '../screen'
import type { Part } from '../types'
import { h, type Child } from '../ui'
import { bar, lead, link, main, row, small, title, word } from '../view'
import { numeral, size } from '../words'

async function bring(part: Part): Promise<void> {
  if (busy() || !await replaceOK(part)) return
  const files = await open({ title: `Files for ${partName(part)}`, multiple: true, filters: [{ name: 'Files or a zip', extensions: ['dll', 'zip', 'exe', 'nupkg'] }] })
  if (!files?.length || busy()) return
  try {
    await api.bringPart(state.config.paths.larpExe, part.id, Array.isArray(files) ? files : [files])
    say(`${partName(part)} is installed.`)
  } catch (error) {
    trouble(error)
  }
  await seeParts()
}

const broken = (part: Part) => part.mismatched.length > 0
const extra = (part: Part) => ['dlss-latewarp', 'mfg'].includes(part.id)
const replaceOK = async (part: Part) => !broken(part) || await ask(`Replace files for ${partName(part)}?`,
  'Some files differ from the supported version. If you installed them yourself, make a backup first.', 'Replace')

/** One word for how it is, and whether that is fine. */
export function standing(part: Part): [says: string, kind: '' | 'dim' | 'over'] {
  if (run.part?.id === part.id) return ['Installing', '']
  if (part.status === 'Missing') return ['Not installed', 'over']
  if (broken(part)) return ['Check files', 'over']
  return part.status === 'Verified' ? ['Verified', ''] : ['Another version', 'dim']
}

function line(part: Part, own: boolean): Child {
  const { part: at } = run
  const mine = at?.id === part.id
  const [says, kind] = standing(part)
  const name = partName(part)
  const off = { disabled: busy() }
  return row(name, [
    extra(part) && (own ? 'Selected. ' : 'Optional. '),
    partAbout(part),
    part.id === 'dlss-latewarp' && ' ' + (warpBlock(state.hw, state.config, state.values) ?? 'Turn on Reflex 2 in Graphics. Check the in-game overlay for an actual warp while aiming.'),
    part.id === 'mfg' && (state.config.launch.mfgUnlocker ? ' Your custom DLL takes priority and is outside this check.' : ' Choose DLSS + MFG Unlocker under Graphics, Frame generation type. XeSS + MFG Unlocker also needs Intel XeSS. Install Streamline on RTX. For a custom DLL, go to Advanced.'),
    part.status === 'Installed' && !broken(part) && ' Not the version Prosecco knows. Fine, if you put it there yourself.',
    broken(part) && h('span.over', null, ' At least one file could not be verified.'),
    mine && h('span.getting', null, bar(at.total ? at.bytes / at.total : null, `Installing ${name}`), at.total ? `${size(at.bytes)} of ${size(at.total)}` : 'Getting going'),
  ], [
    h('span.state', { class: !own && kind === 'over' && !broken(part) ? 'dim' : kind }, says),
    !mine && link('From a file', () => bring(part), { ...off, 'aria-label': `${name} from a file` }),
    !mine && part.status !== 'Missing' && link('Folder', () => api.openParts(state.config.paths.larpExe, part.id).catch(trouble), { 'aria-label': `Open the folder of ${name}` }),
    !mine && part.status !== 'Verified' && small(part.status === 'Missing' ? 'Install' : 'Repair', async () => { if (await replaceOK(part)) await install([part]) }, { ...off, 'aria-label': `${part.status === 'Missing' ? 'Install' : 'Repair'} ${name}` }),
  ], part.id)
}

async function uninstallAnr(): Promise<void> {
  const exe = state.config.paths.larpExe
  if (busy() || !await ask('Uninstall ANR for Native D3D12?',
    'Move the verified Apex B20 package and its OptiScaler proxy to a backup under native for all profiles. Your OptiScaler settings and Apex logs will be kept in the backup. Other plug-ins or altered binaries will stop removal. To restore, move the three items back while the game is closed.',
    'Uninstall')) return
  if (busy() || state.config.paths.larpExe !== exe) return
  try {
    const backup = await api.uninstallAnr(exe, true)
    say('ANR uninstalled. Backup saved in ' + backup)
  } catch (error) {
    trouble(error)
  }
  await seeParts()
}

async function manageApex(remove: boolean): Promise<void> {
  const exe = state.config.paths.larpExe
  if (busy() || !await ask(remove ? 'Uninstall Apex ANR?' : 'Install Apex ANR and OptiScaler?',
    remove ? 'Move the verified package to a backup. Keep your regular renderer and its DLSS files unchanged.'
      : 'Install the third-party Apex B20 package in a separate Native folder. Select Apex ANR 2× under Graphics to use it. The first start may need additional preparation.',
    remove ? 'Uninstall' : 'Install')) return
  if (busy() || state.config.paths.larpExe !== exe) return
  try {
    if (remove) {
      if (state.config.launch.anrTrial) {
        if (!await change({launch:{anrTrial:false}, values:{frame_generation:'off'}})) return
      } else await api.uninstallAnr(exe, true, true)
      await seeParts()
      if (state.parts?.anrTrial === 'missing') say('ANR and OptiScaler removed. Your regular renderer is ready.')
    } else if (await installApex() && state.parts?.anrTrial === 'apex') {
      say('ANR installed. Select Apex ANR 2× in Graphics.', ['Graphics', () => openSettings('graphics')])
    }
  } catch (error) { trouble(error) }
}

export const parts: Screen = {
  plate() {
    const own = wantedParts()
    return own.length ? `${own.filter(p => p.status === 'Verified').length} of ${own.length} required runtimes verified` : null
  },
  enter: () => void seeParts(),
  draw() {
    const { parts: at } = state
    const own = wantedParts()
    const missing = missingParts().filter(p => !broken(p))
    const review = own.filter(p => p.status !== 'Verified' && !missing.includes(p))
    const extras = (at?.packages ?? []).filter(extra)
    const required = own.filter(p => !extra(p)).sort((a, b) => Number(a.status === 'Verified') - Number(b.status === 'Verified'))
    const getting = run.stage === 'fetching'
    // Those that belong to settings Prosecco does not offer stay out of the way unless they are there.
    const rest = (at?.packages ?? []).filter(p => !extra(p) && !own.includes(p) && (p.status !== 'Missing' || !/neural|nr/i.test(p.id)))
    return [
      title('Runtimes'),
      lead('Install the files your graphics settings need. Verified means the files match the expected version. The game checks hardware support at launch.'),
      at?.mismatch && word('The engine and this window are from different versions. Pick the engine that came along with Prosecco.', link('Pick it', () => go('game')), true),
      !at ? h('p.note', { style: 'margin-top:24px' }, 'Having a look.') : h('div.buttons', { style: 'margin-top:22px' },
        getting ? small(run.halted ? 'Stopping' : 'Stop', stopFetching, { disabled: run.halted, key: 'stop' })
          : missing.length ? main(`Install required (${missing.length})`, () => install(missing), { disabled: busy(), key: 'all' })
            : !review.length && own.length > 0 && h('span.state', { key: 'fine' }, 'Required files verified.'),
        !getting && small('Check again', seeParts, { key: 'again', disabled: busy() }),
        !getting && small('Graphics settings', () => openSettings('graphics'), { key: 'graphics' }),
        !getting && small('Open the folder', () => api.openParts(state.config.paths.larpExe, null).catch(trouble), { key: 'folder' }),
        getting && run.part && h('span.note', { key: 'at' }, `${numeral(run.part.at)} of ${run.part.of}`)),
      review.length > 0 && word('Check before replacing files for ' + review.map(partName).join(', ') + '.', null, true),
      at?.anrTrial && (!at.anr || at.anr === 'missing') && h('section.part', { key: 'trial-anr' },
        h('h2', null, 'Optional frame generation'), h('ul.rows', null,
          row('Apex ANR 2× · Experimental', [
            'Includes OptiScaler in an isolated folder. Use Graphics to select ANR. Switching away backs it up and uninstalls it. Requires Streamline for this test.',
            at.anrTrial === 'checkFiles' && ' Files changed. Only a recognized package can be removed.',
          ], [small(at.anrTrial === 'missing' ? 'Install ANR' : 'Uninstall ANR', () => manageApex(at.anrTrial !== 'missing'), { disabled: busy() || !!at.mismatch })], 'trial-anr'))),
      at?.anr && at.anr !== 'missing' && h('section.part', { key: 'anr' }, h('h2', null, 'Optional frame generation'), h('ul.rows', null,
        row('Remove legacy Apex ANR', [
          'OptiScaler can interfere with Ray Reconstruction even with frame generation off. Close the game and back up the old package here. ',
          at.anr === 'checkFiles' && 'Only a recognized B20 installation can be removed. Custom files are protected.',
        ], [
          small('Uninstall ANR', uninstallAnr, { disabled: busy() || !!at.mismatch }),
        ], 'anr'))),
      extras.length > 0 && h('section.part', { key: 'extras' }, h('h2', null, 'NVIDIA extras'), h('ul.rows', null, extras.map(p => line(p, own.includes(p))))),
      required.length > 0 && h('section.part', { key: 'own' }, h('h2', null, 'Required for your settings'), h('ul.rows', null, required.map(p => line(p, true)))),
      rest.length > 0 && h('section.part', { key: 'rest' }, h('h2', null, 'Other runtimes'), h('ul.rows', null, rest.map(p => line(p, false)))),
    ]
  },
}
