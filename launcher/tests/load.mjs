// The launcher's own modules, run against a native side that is made up here.
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { after } from 'node:test'
import { createServer } from 'vite'

const root = fileURLToPath(new URL('..', import.meta.url))
const page = new EventTarget()
Object.assign(page, { querySelector: () => null, getElementById: () => null, documentElement: { style: {} }, activeElement: null })
globalThis.window = globalThis
globalThis.document = page
const kept = new Map()
globalThis.localStorage = { getItem: key => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) }

/** What the native side was asked, and what it answers. */
export const asked = []
export const answers = {}
globalThis.__TAURI_INTERNALS__ = {
  metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main', windowLabel: 'main' } },
  transformCallback: () => 0,
  async invoke(name, args) {
    asked.push([name, structuredClone(args)])
    const answer = answers[name]
    return typeof answer === 'function' ? answer(args) : answer ?? null
  },
}

const server = await createServer({ root, configFile: false, logLevel: 'error', appType: 'custom', server: { middlewareMode: true, hmr: false, ws: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] } })
after(() => server.close())

export const load = path => server.ssrLoadModule('/src/' + path)
export const read = path => readFileSync(root + path, 'utf8')

export const LAUNCH = { console: 'series-s', resolution: 'default', beerMode: 'standard', streamBudget: null, dlssInt8: 'off', useMfgUnlocker: true, mfgUnlocker: '', disableNativeMods: false, dsInput: 'auto', perfOverlay: false }

/** A launcher that has started, with nothing set yet. */
export async function started(core, more = {}) {
  asked.length = 0
  for (const key of Object.keys(answers)) delete answers[key]
  // What is saved is there when it is read again.
  const disk = { ...more.values }
  const save = ({ changes }) => { for (const [key, value] of Object.entries(changes)) value === 'default' ? delete disk[key] : disk[key] = value }
  Object.assign(answers, { save_settings: save, how_full: null, load_settings: () => ({ ...disk }), prepared: 'yes' })
  kept.clear()
  Object.assign(core.state, {
    boot: { definitions: [], defaultLaunch: { ...LAUNCH }, singleKeyActions: [], appVersion: '6.0.0' }, values: {}, setup: false, notice: undefined, question: undefined, hw: undefined, fit: undefined,
    config: { paths: { gameDir: 'g', larpExe: 'e', dataDir: 'd', cacheDir: 'c', bindings: '', modsDir: '', shaderReplace: '' }, launch: { ...LAUNCH }, activeProfile: 'Default', profiles: {} }, ...more,
  })
}
