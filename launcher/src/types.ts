// What the launcher's native side answers with. Field names follow its JSON.

export type Values = Record<string, string>

export interface Paths {
  gameDir: string
  larpExe: string
  dataDir: string
  cacheDir: string
  bindings: string
  shaderReplace: string
  modsDir: string
}

/** The options a start is made with. The screens use the ones named here and carry the rest along. */
export interface Launch {
  console: string
  resolution: string
  beerMode: string
  streamBudget: number | null
  autoMods: boolean
  autoRuntimes: boolean
  disableNativeMods: boolean
  dlssInt8: string
  useMfgUnlocker: boolean
  mfgUnlocker: string
  prepareMode: string
  nativeD3d12: boolean
  nativeNvProfile: boolean
  nativeMemory: boolean
  nativePacing: boolean
  nativeStreaming: boolean
  nativeFgGrace: boolean
  nativeGiBudget: boolean
  nativeShade: boolean
  nativeForecast: boolean
  nativeRain: boolean
  [key: string]: string | number | boolean | null
}

export interface Config {
  paths: Paths
  launch: Launch
  activeProfile: string
  profiles: Record<string, { launch: Launch; settings: Values }>
  rememberWindowState: boolean
  [key: string]: unknown
}

export interface Definition {
  key: string
  label: string
  description: string
  choices: string[]
  defaultDetail: string | null
  advanced: boolean
  launchOnly: boolean
}

export interface Bootstrap {
  firstRun: boolean
  appVersion: string
  config: Config
  configPath: string
  defaultLaunch: Launch
  singleKeyActions: string[]
  definitions: Definition[]
  notice: string | null
  startupStatus: RunStatus | null
}

export type Verdict = 'fits' | 'tight' | 'over' | 'unknown'
export type Standing = 'tuned' | 'estimate' | 'guess'

export interface Pick {
  id: 'smoother' | 'recommended' | 'sharper'
  settings: Values
  console: string
  resolution: string
  beerMode: string
  streamBudget: number | null
  cardBudget?: number
  playTemplate?: boolean
  standing: Standing
  needsGb: number
  verdict: Verdict
}

/** One part of the PC, and what it decided in the recommended pick. */
export interface Fact {
  part: 'card' | 'memory' | 'processor' | 'ram' | 'drive' | 'screen' | 'scheduling' | 'battery'
  is: string | null
  state: string
  decided: [key: string, value: string][]
  standing: Standing | null
}

export interface FitCheck {
  card: string | null
  vramGb: number | null
  budgetGb: number
  lineGb: number
  heldBack: 'processor' | 'memory' | 'both' | null
  ramGb: number | null
  cores: number
  standing: Standing
  rayTracing: boolean | null
  others: string[]
  freeGb: number | null
  facts: Fact[]
  picks: Pick[]
}

/** What is left on the drive with the prepared files, and in memory. */
export interface Room {
  diskFreeGb: number | null
  diskNeedsGb: number
  memoryFreeGb: number | null
  low: ('disk' | 'memory')[]
}

export interface HowFull {
  needsGb: number
  budgetGb: number
  lineGb: number
  vramGb: number
  verdict: Verdict
}

export interface Hardware {
  gpu: string | null
  arch: string
  vendorId: number | null
  vramBytes: number | null
  driverVersion?: string
  displayWidth?: number | null
  displayHeight?: number | null
}

export interface Session {
  started: number
  updated: number
  version: string
  play: { seconds: number; fps: number }
  city: { seconds: number; fps: number }
  usedMb: number
  peakMb: number
  lineMb: number
  overShare: number
}

export interface Moment {
  number: number
  at: number
  tag: string | null
  says: string | null
  slowestMs: number[]
}

export interface LookBack {
  session: Session | null
  moments: Moment[]
  advice: { why: 'speed' | 'memory'; was: Values; change: Values } | null
}

/** How one flight differs from the settings in force. */
export interface Trial {
  npc?: boolean; night?: boolean; rain?: boolean; warm?: boolean
  drive?: boolean
  /** What the list calls it; null for a flight by itself. */
  name: string | null
  /** The same for all flights of one row of trials. */
  row: number | null
  originalShaders: boolean
  computedShadows: boolean
  earlyTextures: boolean
  changes: Values
}

/** One flight of the benchmark, as the game wrote it. */
export interface Flight {
  when: number
  mode?: 'drive' | 'fly' | 'record'
  routeId?: string
  partial?: boolean
  laps?: number
  about: {
    version: string
    set: string
    launch: { beerMode: string; /** Only in runs kept from 6.5.0 and before. */ halfRays?: boolean; autoDraw: boolean; cardTimes: boolean; shadowTrace?: boolean; dynamicSun?: boolean; xeMfg?: boolean; console: string }
    fullDriveReplay?: boolean; fullOutsideReplay?: boolean; shortPair?: boolean; spectator?: boolean; npc?: boolean; night?: boolean; rain?: boolean; warm?: boolean
    trial: string | null
    row: number | null
    originalShaders: boolean
    computedShadows: boolean
    earlyTextures?: boolean
    values: Values
  } | null
  stretches?: ReadonlyArray<Readonly<{
    name: string
    fps: number
    low: number
    worstMs: number
    stutters: number
    frames: number
    late30?: number | null
    late24?: number | null
    conditionsMatch?: boolean
    requestedMinute?: number
    requestedWeather?: number
    observedMinute?: number
    observedWeather?: number
    slow5?: number | null
    over40?: number
    over65?: number
    slow30?: number | null
    generatedFps?: number | null
    distanceM?: number | null
    maxErrorM?: number | null
  }>>
  error?: string
}

export interface Flights {
  /** When it was recorded; null without one. */
  route: number | null
  results: Flight[]
  progress?: FlightProgress | null
}

export interface FlightProgress {
  mode: string
  section: string
  phase: string
  index: number
  count: number
  elapsed: number
  duration: number
  lap: number
  laps: number
}

export type RunKind = 'play' | 'shaders' | 'profile'

export interface Crash {
  id: string
  likelyCause: string
  confidence: 'likely' | 'unknown'
  nextSteps: string[]
  exitCode: number | null
  faultingModule: string | null
  /** The engine's own words, when it stopped itself and gave a reason. */
  said: string | null
}

export interface RunStatus {
  kind: RunKind
  active: boolean
  message: string
  done: number | null
  total: number | null
  failed: boolean
  cancelled: boolean
  crash: Crash | null
  /** Why the BEER reflections would not start, when the drive went on without them. */
  withoutBeer: string | null
}

export interface LogLine {
  source: string
  text: string
  category: string
  level: 'info' | 'warn' | 'error'
}

/** A part that comes from its own maker: DLSS, FSR, the Direct3D files. */
export interface Part {
  id: string
  title: string
  detail: string
  folder: string
  status: 'Verified' | 'Installed' | 'Missing'
  missing: string[]
  mismatched: string[]
}

export interface PartStatus {
  reblur?: boolean
  anr?: 'missing' | 'checkFiles' | 'native' | 'apex'
  anrTrial?: 'missing' | 'checkFiles' | 'apex'
  packages: Part[]
  mismatch: { launcherBuild: string; selectedBuild: string; selected: string; bundled: string | null } | null
}

export interface Progress {
  message: string
  bytes: number
  total: number | null
}

export interface UpdateInfo {
  currentVersion: string
  latestVersion: string
  updateAvailable: boolean
  releaseName: string
  releaseUrl: string
  notes: string
  assetSize: number | null
  source: string
}

export interface Slot {
  profile: string
  title: string
  name: string
}

export interface FoundSlot {
  slot: Slot
  label: string | null
  newest: number | null
  yours: { label: string | null; newest: number | null } | null
  beside: 'empty' | 'same' | 'theirsNewer' | 'yoursNewer'
}

export interface FoundSaves {
  path: string
  name: string
  newest: number | null
  slots: FoundSlot[]
  copy: boolean
}

export interface Found {
  saves: FoundSaves[]
  games: string[]
  settings: string[]
  folders: number
  stopped: boolean
}

export interface CurrentSaves {
  dataDir: string
  path: string
  slots: number
  newest: number | null
  label: string | null
}

export interface Backup {
  id: string
  path: string
  created: number
  slots: number
  reason: string
}

export interface Imported {
  slots: number
  files: number
  backupId: string | null
  message: string
}

export interface ModAbout {
  id: string
  name: string
  version: string
  author: string
  what: string
  needs: string[]
}

export interface InstalledMod extends ModAbout {
  added: number
  proven: boolean
  files: string[]
  enabled: boolean
  missing: number
  lacks: string[]
  neededBy: string[]
}

export interface ReadyMod extends ModAbout {
  state: 'new' | 'installed' | 'update' | 'byHand'
  page: string | null
  bytes: number
  brings: string[]
  lacks: string[]
}

export interface Shelf {
  mods: ReadyMod[]
  installed: string[]
  problems: string[]
}

export interface Offer {
  about: ModAbout
  sha256: string
  files: number
  bytes: number
  programs: string[]
  leftOut: string[]
  lacks: string[]
  replaces: string | null
}

export interface LooseItem {
  name: string
  enabled: boolean
  size: number
  conflict: boolean
}

export interface ModList {
  folders: { path: string; exists: boolean; default: boolean; fromEnv: boolean }[]
  mods: (LooseItem & { path: string; folder: string; kind: string; shadowed: boolean; viaViceHook: boolean })[]
  vise: { enabled: boolean; canToggle: boolean; plugins: LooseItem[]; scripts: LooseItem[] } | null
  noMods: boolean
  warnings: string[]
}

export interface Suspect {
  id: string | null
  name: string
  sure: boolean
}

export interface Check {
  id: string
  title: string
  status: 'ok' | 'warn' | 'bad' | 'info'
  detail: string
  fix: string | null
  admin: boolean
  reboot: boolean
  review: string | null
  restore: boolean
  pendingRestart: boolean
  guide: string | null
}

export type Preview =
  | { token: string; kind: 'append' | 'convert' | 'restore'; target: string; targetFreeGb: string | null; before: string[] | null; after: string[] | null; notes: string[] }
  | { token: string; kind: 'apply' | 'restore'; app: string; exe: string; profile: string; prior: 'localOff' | 'inherited' }

export interface Bindings {
  enabled: boolean
  sensitivity: number
  nativeAim: boolean
  aimSensitivity: number
  invertY: boolean
  menuMouse: boolean
  prompts: string
  keyboardDriving: boolean
  vehicleAutoCenter: string
  nativeActions: boolean
  autoPadLayout: boolean
  wheelWeaponSwitch: boolean
  sprintMode: string
  keys: Record<string, string[]>
}

export interface BindingsFile {
  source: { path: string; digest: string | null }
  bindings: Bindings | null
  error: string | null
}
