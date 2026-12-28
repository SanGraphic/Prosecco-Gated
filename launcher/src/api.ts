// Every call to the launcher's native side, by what it does for the person.
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type {
  Backup, Bindings, BindingsFile, Bootstrap, Check, Config, CurrentSaves, FitCheck, Flights, Found, Hardware, HowFull,
  Imported, InstalledMod, LogLine, LookBack, ModList, Offer, Part, PartStatus, Preview, Progress, Room, RunKind,
  RunStatus, Shelf, Slot, Suspect, Trial, UpdateInfo, Values,
} from './types'

type SetAction =
  | { kind: 'create' | 'import' | 'rename' | 'select'; name: string }
  | { kind: 'delete' }

const files = (config: Config) => ({
  bindingsPath: config.paths.bindings, gameDir: config.paths.gameDir, dataDir: config.paths.dataDir,
})

export const api = {
  bootstrap: () => invoke<Bootstrap>('bootstrap'),
  finishClose: () => invoke<boolean>('finish_close'),
  hardware: () => invoke<Hardware>('hardware_info'),
  fitCheck: (config: Config) => invoke<FitCheck>('fit_check', { config }),
  howFull: (config: Config, values: Values) => invoke<HowFull>('how_full', { config, values }),

  checkPath: (key: string, path: string) => invoke<void>('check_path', { key, path }),
  gameVersion: (path: string) => invoke<string | null>('inspect_game_dir', { path }),
  saveConfig: (config: Config) => invoke<void>('save_config', { config }),
  loadSettings: (dataDir: string) => invoke<Values>('load_settings', { dataDir }),
  /** `default` clears a setting. */
  saveSettings: (dataDir: string, changes: Values) => invoke<Values>('save_settings', { dataDir, changes }),
  editSet: (config: Config, action: SetAction) => invoke<[Config, Values]>('edit_profile', { config, action }),
  exportSet: (config: Config, path: string) => invoke<void>('export_profile', { config, path }),
  previewBindingsImport: (path: string) => invoke<import('./settings/keys').BindingImportPreview>('preview_bindings_import', { path }),
  importBindings: (config: Config, expected: BindingsFile['source'], preview: BindingsFile['source']) =>
    invoke<BindingsFile>('import_bindings', { ...files(config), expected, preview }),
  loadBindings: (config: Config) => invoke<BindingsFile>('load_bindings', files(config)),
  saveBindings: (config: Config, expected: BindingsFile['source'], bindings: Bindings) =>
    invoke<BindingsFile>('save_bindings', { ...files(config), expected, bindings }),
  resetBindings: (config: Config, expected: BindingsFile['source']) =>
    invoke<BindingsFile>('reset_bindings', { ...files(config), expected }),

  start: (config: Config, kind: RunKind) => invoke<void>('start_process', { config, kind, changes: {} }),
  startFlight: (config: Config, record: boolean, trial: Trial) => invoke<void>('start_flight', { config, record, trial }),
  flights: (config: Config) => invoke<Flights>('flights', { config }),
  stop: () => invoke<void>('stop_process'),
  prepared: (config: Config) => invoke<'yes' | 'older' | 'no'>('prepared', { config }),
  lookBack: (dataDir: string) => invoke<LookBack>('look_back', { dataDir }),
  driveReport: (config: Config) => invoke<string>('drive_report', { config }),
  /** What to send along with a crash. Goes to the clipboard, never anywhere else. */
  crashSharing: () => invoke<boolean>('crash_sharing'),
  setCrashSharing: (enabled: boolean) => invoke<boolean>('set_crash_sharing', { enabled }),
  crashReport: (config: Config) => invoke<string>('crash_report', { config }),
  room: (config: Config) => invoke<Room>('room', { config }),
  fullReport: (config: Config) => invoke<string>('build_diagnostics', { config, linesPerSource: 40 }),

  parts: (larpExe: string, native: boolean) => invoke<PartStatus>('runtime_status', { larpExe, native }),
  uninstallAnr: (larpExe: string, confirmed: boolean, trial = false) => invoke<string>('uninstall_anr', { larpExe, confirmed, ...(trial ? { trial: true } : {}) }),
  /** One row of downloads, that can be stopped as one. */
  beginParts: () => invoke<number>('begin_runtime_batch', { automatic: false }),
  stopParts: (batch: number) => invoke<void>('cancel_runtime_batch', { batch }),
  fetchPart: (larpExe: string, id: string, batch: number, native: boolean) =>
    invoke<Part[]>('install_runtimes', { larpExe, id, automatic: false, batch, native }),
  openParts: (larpExe: string, id: string | null) => invoke<void>('open_runtime_folder', { larpExe, id }),
  bringPart: (larpExe: string, id: string, files: string[]) => invoke<Part[]>('import_runtime', { larpExe, id, files }),

  checks: (config: Config, texture: string) =>
    invoke<Check[]>('pc_checks', { config, console: config.launch.console, texture }),
  fix: (config: Config, id: string) => invoke<string>('pc_fix', { config, id }),
  previewChange: (config: Config, id: string, restore: boolean) =>
    invoke<Preview>('pc_setup_preview', { config, id, restore }),
  applyChange: (config: Config, id: string, restore: boolean, token: string) =>
    invoke<{ outcome: string; code: number | null }>('pc_setup_apply', { config, id, restore, token }),

  currentSaves: (dataDir: string) => invoke<CurrentSaves>('current_saves', { dataDir }),
  lookForSaves: (dataDir: string) => invoke<Found>('look_for_saves', { dataDir }),
  searchForSaves: (dataDir: string) => invoke<Found>('search_for_saves', { dataDir }),
  stopSearch: () => invoke<void>('stop_search'),
  lookInFolder: (folder: string, dataDir: string) => invoke<Found>('look_in_folder', { folder, dataDir }),
  previewSaves: (source: string, dataDir: string) => invoke<unknown>('preview_save_import', { source, dataDir }),
  bringInSaves: (preview: unknown, slots: Slot[], label: string) =>
    invoke<Imported>('bring_in_saves', { preview, slots, label }),
  adoptSettings: (from: string, dataDir: string) => invoke<number>('adopt_settings', { from, dataDir }),
  backups: (dataDir: string) => invoke<Backup[]>('list_save_backups', { dataDir }),
  backUp: (dataDir: string) => invoke<Backup>('backup_saves', { dataDir }),
  restore: (dataDir: string, backupId: string) => invoke<string | null>('restore_saves', { dataDir, backupId }),
  openSaves: (dataDir: string) => invoke<void>('open_saves_folder', { dataDir, backupId: null }),

  readyMods: (config: Config) => invoke<Shelf>('ready_mods', { config }),
  installedMods: (config: Config) => invoke<InstalledMod[]>('installed_mods', { config }),
  looseMods: (config: Config) => invoke<ModList>('list_mods', { config }),
  addReadyMod: (config: Config, id: string) => invoke<string[]>('add_ready_mod', { config, id }),
  inspectMod: (config: Config, path: string) => invoke<Offer>('inspect_mod', { config, path }),
  installMod: (config: Config, path: string, sha256: string) =>
    invoke<InstalledMod>('install_mod', { config, path, sha256 }),
  removeMod: (config: Config, id: string) => invoke<string>('remove_mod', { config, id }),
  switchMod: (config: Config, id: string, enabled: boolean) => invoke<void>('switch_mod', { config, id, enabled }),
  switchLoose: (config: Config, path: string, enabled: boolean) => invoke<string>('toggle_mod', { config, path, enabled }),
  switchScript: (config: Config, kind: string, name: string, enabled: boolean) =>
    invoke<void>('toggle_vise_item', { config, kind, name, enabled }),
  switchViceHook: (config: Config, enabled: boolean) => invoke<void>('toggle_vise', { config, enabled }),
  suspects: (config: Config, module: string | null) => invoke<Suspect[]>('mod_suspects', { config, module }),
  openMods: (config: Config, kind: string) => invoke<void>('open_mods_folder', { config, kind }),

  checkUpdate: () => invoke<UpdateInfo>('check_update'),
  installUpdate: (larpExe: string, version: string) => invoke<UpdateInfo>('install_update', { larpExe, version }),
  updateInFolder: (folder: string) => invoke<string>('update_in_folder', { folder }),
  installFromFolder: (larpExe: string, folder: string) => invoke<string>('install_update_folder', { larpExe, folder }),
  keptVersion: () => invoke<string | null>('kept_version'),
  goBack: (larpExe: string) => invoke<string>('go_back', { larpExe }),

  openPrepared: (path: string) => invoke<void>('open_cache', { path }),
  openLogs: () => invoke<void>('open_logs'),
  openLink: (name: string) => invoke<void>('open_link', { name }),
  addShortcut: () => invoke<'created' | 'updated'>('create_desktop_shortcut'),
  removeShortcut: () => invoke<'removed' | 'absent'>('remove_desktop_shortcut'),
}

export interface Heard {
  run(status: RunStatus): void
  log(lines: LogLine[]): void
  part(progress: Progress & { id: string }): void
  update(progress: Progress & { stage: string }): void
  scan(at: { at: string; folders: number; saves: number }): void
}

/** Subscribes before anything is asked, so that nothing said meanwhile is lost. */
export async function hear(heard: Heard): Promise<void> {
  await Promise.all([
    listen<RunStatus>('process-status', e => heard.run(e.payload)),
    listen<LogLine[]>('process-log', e => heard.log(e.payload)),
    listen<Progress & { id: string }>('runtime-progress', e => heard.part(e.payload)),
    listen<Progress & { stage: string }>('update-progress', e => heard.update(e.payload)),
    listen<{ at: string; folders: number; saves: number }>('save-scan', e => heard.scan(e.payload)),
  ])
}
