// Dates, sizes and lists the way people say them.

const day = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short' })
const dayYear = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short', year: 'numeric' })
const clock = new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit' })

function midnight(at: Date): number {
  return new Date(at.getFullYear(), at.getMonth(), at.getDate()).getTime()
}

/** `seconds` since 1970: "Today", "Yesterday", "19 Dec", "2 Jan 2025". */
export function onDay(seconds: number, now = new Date()): string {
  const at = new Date(seconds * 1000)
  const ago = Math.round((midnight(now) - midnight(at)) / 86_400_000)
  if (ago === 0) return 'Today'
  if (ago === 1) return 'Yesterday'
  return (at.getFullYear() === now.getFullYear() ? day : dayYear).format(at)
}

/** "19 Dec, 22:14" */
export function onDayAt(seconds: number, now = new Date()): string {
  return `${onDay(seconds, now)}, ${clock.format(new Date(seconds * 1000))}`
}

/** The same in the middle of a sentence: "yesterday, 22:14" */
export function atDayAt(seconds: number, now = new Date()): string {
  return onDayAt(seconds, now).replace(/^(Today|Yesterday)/, day => day.toLowerCase())
}

/** "2 h 10 min", "12 min", "40 s" */
export function span(seconds: number): string {
  if (seconds < 60) return `${Math.round(seconds)} s`
  const minutes = Math.round(seconds / 60)
  if (minutes < 60) return `${minutes} min`
  return minutes % 60 ? `${Math.floor(minutes / 60)} h ${minutes % 60} min` : `${minutes / 60} h`
}

export function count(n: number, one: string, many = one + 's'): string {
  return `${n.toLocaleString('en-GB')} ${n === 1 ? one : many}`
}

/** A small number in words, for the start of a sentence: "Three". */
export function numeral(n: number): string {
  return ['None', 'One', 'Two', 'Three', 'Four', 'Five', 'Six', 'Seven', 'Eight', 'Nine'][n] ?? String(n)
}

export function gb(n: number): string {
  return n.toFixed(1)
}

/** Of a download: "61 MB", "0.4 MB", "1.2 GB". */
export function size(bytes: number): string {
  const mb = bytes / 1e6
  if (mb >= 1000) return `${(mb / 1000).toFixed(1)} GB`
  return mb >= 10 ? `${Math.round(mb)} MB` : `${Math.max(0.1, mb).toFixed(1)} MB`
}

export function list(items: string[]): string {
  return items.length < 2 ? items.join('') : `${items.slice(0, -1).join(', ')} and ${items[items.length - 1]}`
}

/** The last part of a path, on either kind of slash. */
export function leaf(path: string): string {
  return path.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || path
}

/** What went wrong, without the wrapping an error arrives in. */
export function why(error: unknown): string {
  const text = typeof error === 'string' ? error : error instanceof Error ? error.message : JSON.stringify(error)
  const line = text.replace(/^Error:\s*/, '').trim()
  return /[.!?]$/.test(line) ? line : line + '.'
}
