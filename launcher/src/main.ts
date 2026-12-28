import './styles.css'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { api, hear } from './api'
import { build, onClose, startGlass } from './app'
import { checkGame, draw, lookBack, measure, onChanged, reload, say, seeFit, seeRoom, state, trouble } from './core'
import { hearLines, hearPart, hearRun, seeParts } from './run'
import { followWindow } from './scale'
import { hearScan } from './screens/scan'
import { hearUpdate } from './screens/updates'
import { count, list, why } from './words'

/** Before anything is known, or when the launcher cannot read its own files. */
function broken(error: unknown): void {
  const main = document.querySelector('main')!
  const title = document.createElement('h1')
  title.textContent = 'Prosecco could not open.'
  const text = document.createElement('p')
  text.className = 'lead'
  text.textContent = `${why(error)} Close it and start it again. If that does not help, unpack a fresh copy beside this one. Your saves stay where they are.`
  main.append(title, text)
}

async function installWaiting(): Promise<void> {
  if (!state.config.launch.autoMods) return
  const shelf = await api.readyMods(state.config)
  if (shelf.installed.length) say(`${count(shelf.installed.length, 'mod')} installed: ${list(shelf.installed)}. In the game from the next start.`)
}

async function start(): Promise<void> {
  build()
  await document.fonts.load('600 60px Outfit').catch(() => undefined)
  startGlass()
  void followWindow().catch(() => undefined)
  await hear({ run: hearRun, log: hearLines, part: hearPart, update: hearUpdate, scan: hearScan })
  const boot = await api.bootstrap()
  state.boot = boot
  state.config = boot.config
  void getCurrentWindow().onCloseRequested(onClose)
  state.setup = boot.firstRun || !boot.config.paths.gameDir
  if (state.setup) state.place = 'find'
  if (boot.notice) trouble(boot.notice)
  if (boot.startupStatus) hearRun(boot.startupStatus)
  draw()
  void reload().then(measure)
  void api.hardware().then(hw => { state.hw = hw; draw() }).catch(() => undefined)
  void seeFit()
  void lookBack()
  void seeParts()
  void seeRoom()
  if (boot.config.paths.gameDir) void checkGame()
  void installWaiting().catch(trouble)
  // Check the release host only at the player’s request.
}

start().catch(broken)
