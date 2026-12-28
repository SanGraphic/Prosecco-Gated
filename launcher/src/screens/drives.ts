// How the last drive went, in numbers, and what was marked on the way.
import { api } from '../api'
import { change, copy, go, lookBack, putBack, remember, say, state } from '../core'
import type { Screen } from '../screen'
import type { LookBack, Moment, Session, Values } from '../types'
import { h, type Child } from '../ui'
import { buttons, lead, line, link, main, small, title } from '../view'
import { atDayAt, count, gb, onDayAt, span } from '../words'
import { nameOf, sayValue } from '../settings/list'

function headline({ session, moments }: LookBack): [string, string] {
  const { play, overShare } = session!
  const { fps } = play
  const first = fps >= 40 ? 'That went down well.' : fps >= 29 ? 'A decent pour.' : fps >= 22 ? 'A bit heavy.' : 'Hard work.'
  const over = overShare >= 0.25 ? 'Graphics memory was too full for a good part of it, and that is where slow moments come from.'
    : overShare >= 0.03 ? 'Now and then graphics memory got too full.' : 'Graphics memory never got too full.'
  const marked = moments.length ? ` You marked ${count(moments.length, 'moment')}.` : ''
  return [first, `${span(play.seconds)} of driving. ${over}${marked}`]
}

function numbers(session: Session): Child {
  const { play, city, peakMb, lineMb, overShare } = session
  const item = (name: string, value: Child, unit: string) => h('div', { key: name }, h('dt', null, name), h('dd', null, value, h('small', null, ` ${unit}`)))
  return h('dl.numbers', null,
    item('On average', Math.round(play.fps), 'FPS'),
    city.seconds >= 60 && item('In the busy city', Math.round(city.fps), 'FPS'),
    peakMb > 0 && item('Most memory used', h('span', { class: lineMb && peakMb > lineMb ? 'over' : '' }, gb(peakMb / 1024)), 'GB'),
    lineMb > 0 && item('Memory too full', Math.round(overShare * 100), '% of the time'))
}

/** The slowest frame of each second, in the minute before the press. */
function chart({ slowestMs, number }: Moment): Child {
  if (slowestMs.length < 5) return null
  const top = Math.max(120, ...slowestMs)
  const w = 600 / slowestMs.length
  const worst = Math.max(...slowestMs)
  return h('svg.chart', { viewBox: '0 0 600 54', preserveAspectRatio: 'none', role: 'img', 'aria-label': `The slowest picture of each second. The worst took ${Math.round(worst)} thousandths of a second.` },
    slowestMs.map((ms, i) => {
      const height = Math.max(2, (ms / top) * 52)
      return h('rect', { key: `${number}-${i}`, x: (i * w).toFixed(2), y: (54 - height).toFixed(1), width: Math.max(1, w - 2).toFixed(2), height: height.toFixed(1), rx: 1, fill: ms > 100 ? 'var(--coral)' : 'var(--ice)', opacity: ms > 100 ? 1 : 0.75 })
    }))
}

function moments(all: Moment[]): Child {
  if (!all.length) return h('section.part', { key: 'none' }, h('h2', null, 'Moments'), h('p.note', null, 'Press F2 in the game when something looks or feels wrong. It keeps the minute before, and it shows up here.'))
  return h('section.part', { key: 'moments' }, h('h2', null, 'Moments you marked'), h('p.note', null, 'The slowest picture of every second, in the minute before you pressed F2. Coral is a stutter you could feel.'),
    h('ul', { style: 'display:grid;gap:10px' }, [...all].reverse().map(m => h('li.card', { key: m.number, style: 'padding:16px 22px' },
      h('p', { style: 'display:flex;flex-wrap:wrap;gap:2px 18px;margin-bottom:10px' }, h('strong', null, m.tag ?? 'Marked'), h('span.note', null, onDayAt(m.at)), m.says && h('span.note', null, m.says)), chart(m)))))
}

const names = (values: Values, ghosted: string): Child => h('ul', null, Object.entries(values).map(([key, value]) => h('li', { key }, `${nameOf(key)}: `, h('span', { class: ghosted }, sayValue(key, value)))))

async function lighten(to: Values): Promise<void> {
  const was = remember()
  if (!await change({ values: to })) return
  say('Changed. It counts from the next start.', ['Undo', () => void putBack(was).then(lookBack)])
  await lookBack()
}

function advice({ advice: at }: LookBack): Child {
  if (!at) return null
  return h('section.word', { key: 'advice', style: 'margin-top:26px' }, h('div', { style: 'flex:1 1 300px' },
    h('h3', null, 'Worth a try'), h('p', null, at.why === 'memory' ? 'It ran out of graphics memory more than once. One step down helps there first.' : 'It ran slower than it should. One step down gives it some air.'),
    h('div', { style: 'margin-top:8px' }, names(at.change, 'fine'))), main('Change it', () => lighten(at.change), { style: 'height:52px;font-size:15px' }))
}

export const drives: Screen = {
  plate() {
    const at = state.look?.session
    return at ? `Last drive: ${atDayAt(at.updated)}` : 'No drives yet'
  },
  enter: () => void lookBack(),
  draw() {
    const { look } = state
    if (!look?.session || look.session.play.seconds < 60) {
      return [title('Nothing to look back on.'), lead('Drive for a few minutes first. This is where you see how it went.'),
        buttons(line('Back to home', () => go('home'))), moments(look?.moments ?? [])]
    }
    const [says, more] = headline(look)
    return [
      h('div.titles', null, title(says), small('Copy summary', () => copy(api.driveReport(state.config), 'Copied. Paste it wherever you like.'))),
      lead(more), numbers(look.session), advice(look), moments(look.moments),
      h('p.note', { style: 'margin-top:22px' }, 'Real pictures only. The extra ones a graphics card makes up are not counted. ', link('Look at your settings', () => go('settings')), '.'),
    ]
  },
}
