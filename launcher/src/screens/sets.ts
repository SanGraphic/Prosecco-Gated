import { open, save } from '@tauri-apps/plugin-dialog'
import { api } from '../api'
import { ask, before, back, draw, measure, retireApex, say, setName, state, trouble, write } from '../core'
import { busy, seePrepared } from '../run'
import type { Screen } from '../screen'
import { h } from '../ui'
import { line, link, main, row, small, title, word } from '../view'
import { leaf } from '../words'

type Action = Parameters<typeof api.editSet>[1]

const at = { naming: undefined as 'create' | 'rename' | undefined, name: '', working: false }

/** The native side answers in code words. */
const SAID: Record<string, string> = {
  'profile-name': 'A name has 1 to 40 letters.',
  'profile-duplicate': 'There is a set with that name already.',
  'profile-root': 'That file is not a set of settings.',
  'invalid-profile': 'That file is not a set of settings.',
  'profile-data': 'Pick a folder for saves and settings first, under Game folder.',
  'profile-busy': 'Something else is still running. Try again when it is done.',
  'profile-rollback': 'The old settings could not be put back. Look through your settings before you play.',
}

export function setTrouble(error: unknown): string {
  const text = String(error)
  if (text.startsWith('profile-field:')) {
    try {
      const [kind, field, value] = JSON.parse(text.slice(14)) as string[]
      return kind === 'missing' ? `That set lacks “${field}”.` : kind === 'unknown' ? `That set has something Prosecco does not know: “${field}”.`
        : kind === 'duplicate' ? `That set has “${field}” twice.` : `That set has “${field}” as ${value}, which does not work.`
    } catch {
      return SAID['invalid-profile']
    }
  }
  return SAID[text] ?? 'That did not work, so nothing was changed.'
}

async function edit(action: Action, done: string): Promise<void> {
  if (at.working) return
  if (busy()) return trouble('Wait until the game is closed.')
  at.working = true
  try {
    // After everything that is still being written, which belongs to the set it was made in.
    const hadAnr = state.config.launch.anrTrial === true
    const [config, values] = await write(() => api.editSet(state.config, action))
    state.config = config
    state.values = values
    at.naming = undefined
    if (action.kind === 'select' && before() === 'benchmark') back()
    say(done)
    if (hadAnr && config.launch.anrTrial === false &&
      (action.kind === 'select' || action.kind === 'import' || action.kind === 'delete')) await write(retireApex)
    void measure()
    void seePrepared()
  } catch (error) {
    trouble(setTrouble(error))
  } finally {
    at.working = false
    draw()
  }
}

function start(naming: 'create' | 'rename'): void {
  at.naming = naming
  at.name = naming === 'rename' ? state.config.activeProfile : ''
  draw()
  setTimeout(() => document.querySelector<HTMLInputElement>('#name')?.select())
}

function named(e: Event): void {
  e.preventDefault()
  const name = at.name.trim()
  // The same check the native side makes: something in it has to be visible.
  if (!/[^\s\p{Cc}\p{Cf}\p{Default_Ignorable_Code_Point}\u2800]/u.test(name)) return trouble(SAID['profile-name'])
  void edit({ kind: at.naming!, name }, at.naming === 'rename' ? `It is called ${name} now.` : `${name} starts as a copy of what you had. Changes go in there from now on.`)
}

/** A file name Windows takes. */
export function fileFor(name: string): string {
  const plain = name.replace(/[<>:"/\\|?*\x00-\x1f]/g, '-').replace(/[. ]+$/, '') || 'prosecco'
  return `${/^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)|^launcher-config$/i.test(plain) ? 'prosecco-' : ''}${plain}.json`
}

async function bring(): Promise<void> {
  const path = await open({ title: 'A set of settings', filters: [{ name: 'Set of settings', extensions: ['json'] }] })
  if (typeof path === 'string') await edit({ kind: 'import', name: path }, `${leaf(path).replace(/\.json$/i, '')} is in, and in use.`)
}

async function share(): Promise<void> {
  const path = await save({ title: 'Save this set', defaultPath: fileFor(setName()), filters: [{ name: 'Set of settings', extensions: ['json'] }] })
  if (!path) return
  await write(() => api.exportSet(state.config, path)).then(() => say('Saved. No folders or names of yours are in it.'), () => trouble('It could not be saved there.'))
}

async function drop(): Promise<void> {
  const { activeProfile } = state.config
  if (await ask(`Throw away ${activeProfile}?`, 'You go back to the built-in set. Your saves are not touched.', 'Throw it away')) {
    await edit({ kind: 'delete' }, `${activeProfile} is gone.`)
  }
}

export const sets: Screen = {
  enter() { at.naming = undefined },
  draw() {
    const { activeProfile, profiles } = state.config
    const names = [...new Set([activeProfile, ...Object.keys(profiles).filter(name => name !== 'Default')])].sort((a, b) => a.localeCompare(b))
    return [
      title('Save profiles'),
      h('div.profile-actions', null, h('span', null, 'Active · ', h('strong', null, setName())), line('Import profile', bring, { disabled: busy() || at.working })),
      h('p.note', { style: 'margin-top:12px' }, 'Load a profile before you start. Any changes you make are saved to that profile.'),
      busy() && word('The game is using one of these. You can switch when it is closed.'),
      h('ul.rows.profile-rows', { style: 'margin-top:16px' }, names.map(name => {
        const on = name === activeProfile
        const options = on ? state.config.launch : profiles[name]?.launch
        const hint = name === 'Default' ? 'Factory graphics for this PC' :  options?.cardTimes ? 'Diagnostic only. Timing each pass can reduce performance.'
          : options?.autoDraw ? 'Reduces distance only when raw FPS stays below 26.' : null
        return row(setName(name), hint,
          on ? [h('span.state', null, 'Active'), name !== 'Default' && link('Rename', () => start('rename')), name !== 'Default' && link('Delete profile', drop)]
            : line('Load', () => edit({ kind: 'select', name }, `${setName(name)} loaded.`), { disabled: busy() || at.working, 'aria-label': `Load ${setName(name)}` }), name)
      })),
      at.naming ? h('form.buttons', { key: 'naming', style: 'margin-top:24px', onsubmit: named },
        h('input.text', { id: 'name', type: 'text', maxlength: 40, 'aria-label': 'Name of the set', placeholder: 'A name', autocomplete: 'off', style: 'height:60px;border-radius:30px;width:280px;padding:0 24px',
          value: at.name, oninput: (e: Event) => { at.name = (e.target as HTMLInputElement).value } }),
        main(at.naming === 'rename' ? 'Rename' : 'Start it', () => undefined, { type: 'submit' }), line('Never mind', () => { at.naming = undefined; draw() }))
        : h('div.buttons', { key: 'acts', style: 'margin-top:24px' }, small('New profile', () => start('create'), { disabled: busy() }),
          small('Export active profile', share),
          activeProfile !== 'Default' && small('Load factory settings', () => edit({ kind: 'select', name: 'Default' }, 'Factory settings loaded.'), { disabled: busy() })),
    ]
  },
}
