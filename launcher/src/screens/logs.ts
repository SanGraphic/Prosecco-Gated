// The log, as it is written.
import { api } from '../api'
import { copy, draw, onLeave, state, trouble } from '../core'
import { asText, clearLog, isProblem, log, picked, type Kind } from '../log'
import type { Screen } from '../screen'
import { terms } from '../settings/list'
import { lit } from '../settings/rows'
import { h } from '../ui'
import { icon, link, note, small, title } from '../view'
import { count } from '../words'

/** More than anybody scrolls through. The rest is in the copy and in the folder. */
const SHOWN = 600

const KINDS: [Kind, string][] = [['all', 'Everything'], ['game', 'Game'], ['shaders', 'Preparing'], ['launcher', 'Launcher'], ['problems', 'Problems']]

const page = {
  kind: 'all' as Kind,
  query: '',
  /** Keeps the newest line in sight, until somebody scrolls up. */
  follow: true,
}

const box = () => document.getElementById('log')

function toEnd(): void {
  const list = box()
  if (list && page.follow) list.scrollTop = list.scrollHeight
}

export const logs: Screen = {
  plate: () => log.lines.length ? count(log.lines.length, 'line') : 'V7',
  enter() {
    page.follow = true
    onLeave(() => { page.query = '' })
  },
  draw() {
    const lines = picked(page.kind, page.query)
    const wanted = terms(page.query)
    queueMicrotask(toEnd)
    return [
      h('div.titles', null, title('Log'),
        h('label.field.find-one', null, icon('search', 18), h('input', {
          id: 'log-search', type: 'text', placeholder: 'Search the log', 'aria-label': 'Search the log', value: page.query, autocomplete: 'off', spellcheck: 'false',
          oninput: (e: Event) => { page.query = (e.target as HTMLInputElement).value; draw() },
          onkeydown: (e: KeyboardEvent) => { if (e.key === 'Escape' && page.query) { e.stopPropagation(); page.query = ''; draw() } },
        }))),
      h('div.tabs', { role: 'group', 'aria-label': 'Which lines' }, KINDS.map(([kind, name]) => {
        const problems = kind === 'problems' ? log.lines.filter(isProblem).length : 0
        return h('button', { key: kind, type: 'button', 'aria-pressed': page.kind === kind, onclick: () => { page.kind = kind; page.follow = true; draw() } }, name, problems > 0 && ` (${problems})`)
      })),
      h('div.log', { id: 'log', tabindex: 0, role: 'log', 'aria-label': 'Log', 'aria-live': 'off',
        onscroll: (e: Event) => {
          const { scrollTop, scrollHeight, clientHeight } = e.target as HTMLElement
          const follow = scrollHeight - scrollTop - clientHeight < 24
          if (follow !== page.follow) { page.follow = follow; draw() }
        } },
      lines.length ? lines.slice(-SHOWN).map(line => h('p', { key: line.n, class: line.level }, h('time', null, line.at), h('span', null, lit(line.text, wanted))))
        : note(log.lines.length ? 'No line like that.' : 'Nothing yet. Lines show up here while the game prepares and runs.')),
      h('div.buttons.under', null,
        small('Copy', () => copy(Promise.resolve(asText(lines)), `${count(lines.length, 'line')} copied.`), { disabled: !lines.length }),
        small('Clear', clearLog, { disabled: !log.lines.length }),
        small('Open the folder', () => api.openLogs().catch(trouble)),
        !page.follow && link('To the newest line', () => { page.follow = true; draw() })),
    ]
  },
}
