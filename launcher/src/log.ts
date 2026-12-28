// The lines the game and the launcher write while the window is open, the newest few thousand.
import { draw, state } from './core'
import type { LogLine } from './types'

const MOST = 8000

export interface Written extends LogLine {
  n: number
  at: string
}

export const log = {
  lines: [] as Written[],
  next: 0,
}

export type Kind = 'all' | 'game' | 'shaders' | 'launcher' | 'problems'

const clock = new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit', second: '2-digit' })

let waiting = false

export function record(lines: LogLine[]): void {
  const at = clock.format(new Date())
  for (const line of lines.slice(-MOST)) log.lines.push({ ...line, n: log.next++, at })
  if (log.lines.length > MOST) log.lines.splice(0, log.lines.length - MOST)
  // A few times a second is plenty to read along, and leaves the game its processor.
  if (state.place !== 'logs' || waiting) return
  waiting = true
  setTimeout(() => {
    waiting = false
    draw()
  }, 300)
}

export function clearLog(): void {
  log.lines = []
  draw()
}

export const isProblem = (line: LogLine): boolean => line.level === 'warn' || line.level === 'error'

export function picked(kind: Kind, wanted: string): Written[] {
  const text = wanted.trim().toLowerCase()
  return log.lines.filter(line => (kind === 'all' || (kind === 'problems' ? isProblem(line) : line.category === kind)) && (!text || line.text.toLowerCase().includes(text)))
}

export const asText = (lines: Written[]): string => lines.map(line => `[${line.at}] [${line.source}] ${line.text}\n`).join('')
