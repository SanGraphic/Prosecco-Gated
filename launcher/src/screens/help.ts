// When something is off: checks of this PC, logs and the report.
import { api } from '../api'
import { ask, copy, draw, go, say, state, trouble } from '../core'
import { DROPPED, FIXES, GUIDES, nameOf, outcomeText, said } from '../checks'
import { busy } from '../run'
import type { Screen } from '../screen'
import type { Check, Preview } from '../types'
import { h, type Child } from '../ui'
import { lead, line, link, main, row, small, title, word } from '../view'
import { list, numeral, why } from '../words'

const page = {
  checks: undefined as Check[] | undefined,
  looking: false,
  working: '',
  problem: '',
}

async function look(): Promise<void> {
  if (page.looking) return
  page.looking = true
  draw()
  try {
    page.checks = await api.checks(state.config, state.values.texture_detail ?? 'default')
    page.problem = ''
  } catch (error) {
    page.problem = why(error)
  }
  page.looking = false
  draw()
}

async function fix(check: Check): Promise<void> {
  if (check.id === 'shaders' && !await ask('Take those files out?', 'They are deleted from the shader-replace folder. The ones that came with Prosecco stay.', 'Take them out')) return
  if (check.admin && !await ask(`Change ${nameOf(check).toLowerCase()}?`, `Windows asks for permission once.${check.reboot ? ' It counts after you restart Windows.' : ''}`, 'Change it')) return
  page.working = check.id
  draw()
  try {
    await api.fix(state.config, check.id)
    say(check.id === 'driver' ? 'The page is open in your browser.' : check.reboot ? 'Done. Restart Windows for it to count.' : 'Done.')
  } catch (error) {
    trouble(error)
  }
  page.working = ''
  await look()
}

/** What a press can fix without anything to look over first. */
const easy = (check: Check) => !!check.fix && !check.review && (check.status === 'bad' || check.status === 'warn') && check.id !== 'driver' && check.id !== 'shaders'

async function fixAll(checks: Check[]): Promise<void> {
  const [admin, reboot] = [checks.some(c => c.admin), checks.some(c => c.reboot)]
  if (!await ask(`Fix ${checks.length === 2 ? 'both' : `all ${checks.length}`}?`, `${list(checks.map((c, i) => i ? nameOf(c).charAt(0).toLowerCase() + nameOf(c).slice(1) : nameOf(c)))}.${admin ? ' Windows asks for permission.' : ''}${reboot ? ' Some of it counts after you restart Windows.' : ''}`, 'Fix them')) return
  try {
    for (const check of checks) {
      page.working = check.id
      draw()
      await api.fix(state.config, check.id)
    }
    say(reboot ? 'Done. Restart Windows for all of it to count.' : 'Done.')
  } catch (error) {
    trouble(error)
  }
  page.working = ''
  await look()
}

function diff(lines: string[] | null, other: string[] | null, kind: 'gone' | 'came'): Child {
  if (!lines?.length) return h('p.note', null, 'Nothing set')
  return h('ul', null, lines.map(text => h('li', { key: text, class: (other ?? []).some(o => o.toLowerCase() === text.toLowerCase()) ? '' : kind }, text)))
}

/** What exactly will change, before Windows asks. */
function change(preview: Preview, restore: boolean): [title: string, text: string, yes: string, more: Child] {
  if ('app' in preview) {
    const was = preview.prior === 'localOff' ? 'Off, for this program' : 'Off, for every program'
    return restore
      ? ['Put ray tracing back?', 'The NVIDIA setting goes back to how it was. The game then runs without its traced light again.', 'Put it back', null]
      : ['Turn ray tracing back on?', `The NVIDIA driver has it switched off. Prosecco turns it on for ${preview.app} alone. Other games keep what they have.\nWindows asks for permission once.`, 'Turn it on',
        h('div.steps-of', null, h('div', null, h('h3', null, 'Now'), h('p', null, was)), h('div', null, h('h3', null, 'After'), h('p.came', null, 'On, for this program')))]
  }
  const more = [
    h('div.steps-of', null, h('div', null, h('h3', null, 'Now'), diff(preview.before, preview.after, 'gone')), h('div', null, h('h3', null, 'After'), diff(preview.after, preview.before, 'came'))),
    h('p.note', { style: 'margin-top:12px;font-size:13px' }, 'Drive, starting size and largest size in MB. Two zeros mean that Windows decides.',
      preview.notes.includes('windowsDrive') && ' Windows only keeps its own crash notes with one on the drive it is on.'),
  ]
  const after = 'Windows asks for permission once. It counts after you restart Windows.'
  if (restore) return ['Put the old one back?', `Exactly as it was before Prosecco changed it. ${after}`, 'Put it back', more]
  return [`Let Windows look after it on ${preview.target}?`, `${preview.kind === 'convert' ? 'Windows picks the size, instead of a fixed one.' : `A new one on ${preview.target}${preview.targetFreeGb ? `, with ${preview.targetFreeGb} GB free` : ''}. It grows when the game needs it.`} ${after} You can undo it here.`, 'Do it', more]
}

async function review(check: Check, restore: boolean): Promise<void> {
  try {
    const preview = await api.previewChange(state.config, check.id, restore)
    const [heading, text, yes, more] = change(preview, restore)
    if (!await ask(heading, text, yes, 'Never mind', more)) return
    page.working = check.id
    draw()
    const { outcome, code } = await api.applyChange(state.config, check.id, restore, preview.token)
    const says = outcomeText(check.id, restore, outcome, code)
    if (says.bad) trouble(says.text)
    else say(says.text)
  } catch (error) {
    trouble(error)
  }
  page.working = ''
  await look()
}

function wrong(check: Check): Child {
  const off = !!page.working || page.looking || busy()
  const bad = check.status === 'bad'
  const press = (label: string, act: () => unknown) => (bad ? main : small)(page.working === check.id ? 'One moment' : label, act, { key: label, disabled: off, ...(bad ? { style: 'height:44px;padding:0 22px;font-size:14px' } : {}) })
  return row(nameOf(check), [
    said(check),
    check.guide && GUIDES[check.guide] && h('ol.guide', null, GUIDES[check.guide].map(step => h('li', { key: step }, step))),
  ], [
    check.fix && press(FIXES[check.id] ?? check.fix, () => fix(check)),
    check.review && press('Fix it', () => review(check, false)),
    check.restore && small('Put it back', () => review(check, true), { disabled: off }),
    check.pendingRestart && h('span.state.dim', null, 'After a restart'),
  ], check.id)
}

export const health: Screen = {
  plate: () => state.fit?.card ? `Your ${state.fit.card}` : null,
  enter: () => void look(),
  draw() {
    const checks = page.checks?.filter(c => !DROPPED.has(c.id))
    const off = checks?.filter(c => c.status === 'bad' || c.status === 'warn' || c.review || c.restore || c.pendingRestart) ?? []
    const quick = off.filter(easy)
    const unsure = checks?.filter(c => c.status === 'info' && !off.includes(c)) ?? []
    const fine = checks?.filter(c => c.status === 'ok' && !off.includes(c)) ?? []
    const wrongs = [...off].sort((a, b) => Number(b.status === 'bad') - Number(a.status === 'bad'))
    return [
      h('div.titles', null, title(!checks ? 'Having a look.' : wrongs.length ? `${numeral(wrongs.length)} ${wrongs.length === 1 ? 'thing' : 'things'} to look at.` : 'All in order.'),
        h('div.buttons', null, quick.length > 1 && small(quick.length === 2 ? 'Fix both' : `Fix all ${quick.length}`, () => fixAll(quick), { disabled: page.looking || !!page.working || busy() }),
          small(page.looking ? 'Looking' : 'Check again', look, { disabled: page.looking || !!page.working }))),
      lead(!checks ? 'This takes a few seconds.' : wrongs.length ? 'Nothing changes without a press.' : 'If the game still misbehaves, it is not your PC. Send us the report.'),
      page.problem && word(page.problem, null, true),
      busy() && word('The game is running. Changes wait until it is closed.'),
      wrongs.length > 0 && h('ul.rows', { style: 'margin-top:22px' }, wrongs.map(wrong)),
      unsure.length > 0 && h('section.part', { key: 'unsure' }, h('h2', null, 'Good to know'), h('ul.rows', null, unsure.map(wrong))),
      fine.length > 0 && h('section.part', { key: 'fine' }, h('h2', null, 'In order'), h('p.lead', { style: 'margin:0;font-size:14px' }, `${list(fine.map(nameOf).map((n, i) => i ? n.charAt(0).toLowerCase() + n.slice(1) : n))}.`)),
    ]
  },
}

// ---- help

async function shortcut(): Promise<void> {
  try {
    say(await api.addShortcut() === 'created' ? 'It is on your desktop.' : 'It was there already. It opens this version now.')
  } catch (error) {
    trouble(error)
  }
}

async function unshortcut(): Promise<void> {
  try {
    say(await api.removeShortcut() === 'removed' ? 'The shortcut is gone.' : 'There was no shortcut on your desktop.')
  } catch (error) {
    trouble(error)
  }
}

const QUESTIONS: [string, string][] = [
  ['It stutters in new places', 'That is the game preparing something for the first time. Native preparation can reduce first-visit stutter.'],
  ['It gets slow in the city', 'Lower the upscaling mode first, then how far you see, then textures.'],
  ['Is it leaking graphics memory?', 'No. Prosecco uses most of your card on purpose. A high number that stays level is normal, and F9 tells you if the card is almost full.'],
  ['I changed something and saw nothing', 'What you change here counts from the next start. What you change with F10 counts right away where it can.'],
  ['It closed by itself', 'Some crashes in the graphics card are known and not solved yet. The report helps us find them.'],
]

let sharing: boolean | undefined
let savingSharing = false
let shareRead = 0
async function loadSharing() {
  const ticket = ++shareRead
  sharing = undefined
  try {
    const enabled = await api.crashSharing()
    if (ticket === shareRead) { sharing = enabled; draw() }
  } catch (e) { trouble(e) }
}
async function chooseSharing() {
  if (savingSharing || sharing === undefined) return
  const enabled = !sharing
  if (enabled && !await ask('Automatically send crash reports?',
    'For future games started from this launcher, send a short report to the Prosecco team through Sentry in the EU. Includes the build, failure code and stage, time in play, GPU family, memory tier, driver version, selected graphics modes and a Ray Reconstruction warning flag. Sentry receives your IP when connecting and can infer your approximate location. No names, file paths, raw logs, saves or screenshots are included. You can turn this off here at any time.',
    'Turn on', 'Keep off')) return
  ++shareRead
  savingSharing = true
  draw()
  try {
    sharing = await api.setCrashSharing(enabled)
    say(sharing ? 'Crash summaries enabled for future games.' : 'Automatic crash reports off.')
  } catch (e) { trouble(e); void loadSharing() }
  finally { savingSharing = false; draw() }
}

export const help: Screen = {
  enter: () => void loadSharing(),
  plate: () => 'V7',
  draw: () => [
    title('Help'),
    h('ul.rows', { style: 'margin-top:24px' },
      row('Updates', state.update?.updateAvailable ? 'Version ' + state.update.latestVersion + ' is available.' : 'Check for a new version or go back to the previous one.',
        small('Open', () => go('updates'), { 'aria-label': 'Open updates' }), 'updates'),
      row('Session history', 'Review FPS, memory use and stutters from previous sessions.',
        small('Open', () => go('drives'), { 'aria-label': 'Open session history' }), 'drives'),
      row('Check this PC', 'Windows, driver, memory and disk, with fixes where Prosecco has them.', main('Check', () => go('health'), { style: 'height:44px;padding:0 24px;font-size:14px', 'aria-label': 'Check this PC' }), 'health'),
      row('Automatically send crash reports', 'Optional for this Windows account. Only new game crashes send a short summary to the Prosecco team through Sentry. Full logs stay on your PC.',
        small(savingSharing ? 'Saving…' : sharing === undefined ? 'Checking…' : sharing ? 'On' : 'Off', () => void chooseSharing(), {
          disabled: savingSharing || sharing === undefined, role: 'switch', 'aria-label': 'Automatically send crash reports', 'aria-checked': sharing === true ? 'true' : 'false'
        }), 'sharing'),
      row('Copy a report', 'These buttons only copy to the clipboard. Check the text before you share it.', [small('Copy report', () => copy(api.crashReport(state.config), 'Copied. Paste it wherever you ask for help.')), link('Copy the long one', () => copy(api.fullReport(state.config), 'Copied, and it is long.'))], 'report'),
      row('Preparing the game', 'Use Prepare shaders beside Play to build all known pipelines without starting the game. Play checks them again and waits for missing work. A new scene may still introduce a new pipeline.', null, 'ready'),
      row('Runtimes', 'Install or check DLSS, FSR, XeSS, Reflex 2 Frame Warp and MFG Unlocker. Install or remove isolated Apex ANR here.', small('Open', () => go('parts'), { 'aria-label': 'Open the runtimes' }), 'parts'),
      row('Log', 'What the game and the launcher write down, as it happens.', [link('Open the folder', () => api.openLogs().catch(trouble)), small('Open', () => go('logs'), { 'aria-label': 'Open the log' })], 'logs'),
      row('On the desktop', 'A shortcut to this version.', [link('Take it away', unshortcut), small('Put it there', shortcut)], 'shortcut')),
    h('section.part', null, h('h2', null, 'Asked before'), h('div', { style: 'display:grid;grid-template-columns:repeat(auto-fit,minmax(260px,1fr));gap:18px 32px' }, QUESTIONS.map(([q, a]) => h('div', { key: q }, h('h3', null, q), h('p.note', null, a))))),
    h('div.buttons', { style: 'margin-top:28px' }, line('Report a problem', () => api.openLink('report-issue').catch(trouble), { style: 'height:48px;font-size:14px' }), line('Fluxer community', () => api.openLink('fluxer').catch(trouble), { style: 'height:48px;font-size:14px' }), line('Who made this', () => go('credits'), { style: 'height:48px;font-size:14px' })),
  ],
}
