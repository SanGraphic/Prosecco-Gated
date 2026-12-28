import { open } from '@tauri-apps/plugin-dialog'
import { api } from '../api'
import { change, draw, go, setPath, state, trouble } from '../core'
import { setTextSize, SIZES, textSize, type Size } from '../scale'
import type { Screen } from '../screen'
import { setConfig } from '../settings/rows'
import { h, type Child } from '../ui'
import { choose, lead, link, main, pills, row, small, title, toggle, word } from '../view'

type Folder = Parameters<typeof setPath>[0]

async function pick(key: Folder, name: string): Promise<void> {
  const file = key === 'larpExe' ? 'exe' : key === 'bindings' ? 'ini' : ''
  const path = await open({
    title: name, defaultPath: state.config.paths[key] || undefined,
    ...(file ? { filters: [{ name: file.toUpperCase(), extensions: [file] }] } : { directory: true }),
  })
  if (typeof path === 'string') await setPath(key, path)
}

const FOLDERS: [Folder, string, string][] = [
  ['gameDir', 'Game', 'The folder with game_scarlett_master.exe. Your own copy of the Xbox Series S version.'],
  ['dataDir', 'Saves and settings', ''],
  ['cacheDir', 'Shader cache', 'Compiled shaders. Keep it on a fast SSD with room to spare.'],
  ['larpExe', 'Prosecco core', 'Comes with Prosecco. Only change it if you know why.'],
  ['bindings', 'Key bindings file', 'Optional. Leave it as it is to use the keys set in Controls.'],
  ['modsDir', 'Extra mods folder', 'If you keep loose mods somewhere else.'],
]

/** Where everything is kept, and how this window behaves. A tab of the settings, and a page of its own. */
export const folders = (): Child => [
    state.gameProblem
      ? word(state.gameProblem, h('span.buttons', null, link('Look for the game', () => go('find'))), true)
      : lead('Prosecco never moves or changes your game. It only needs to know where it is.'),
    h('ul.rows', { style: 'margin-top:24px' }, FOLDERS.map(([key, name, about]) =>
      row(name, [h('span.path', null, state.config.paths[key] || (key === 'bindings' ? 'In the usual place' : key === 'modsDir' ? 'None' : 'Not picked yet')), about && h('br'), about],
        [(key === 'bindings' || key === 'modsDir') && state.config.paths[key] && link('Clear', () => setPath(key, ''), { 'aria-label': `Clear: ${name}` }),
          key === 'dataDir' && link('Open', () => api.openSaves(state.config.paths.dataDir).catch(trouble), { 'aria-label': `Open: ${name}` }),
          key === 'cacheDir' && link('Open', () => api.openPrepared(state.config.paths.cacheDir).catch(trouble), { 'aria-label': `Open: ${name}` }),
          (key === 'gameDir' && state.gameProblem ? main : small)('Change', () => pick(key, name), { 'aria-label': `Change: ${name}` })], key))),
    h('section.part', null, h('h2', null, 'This window'), h('ul.rows', null,
      row('Interface size', 'Auto follows the size of the window.', pills('Interface size', textSize(), SIZES.map(([value, label]) => ({ value, label })), to => { setTextSize(to as Size); draw() })),
      row('While playing', 'It comes back when the game closes.', choose('While playing', String(state.config.launch.autoMinimize),
        [{ value: 'true', label: 'Minimise' }, { value: 'false', label: 'Keep open' }], to => change({ launch: { autoMinimize: to === 'true' } }))),
      row('Remember window size', 'Opens in the same place and size as it was closed.', toggle('Remember window size', state.config.rememberWindowState !== false, on => setConfig('rememberWindowState', on))))),
]

export const game: Screen = {
  draw: () => [title('Folders and window'), folders()],
}
