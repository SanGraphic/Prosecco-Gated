import assert from 'node:assert/strict'
import { readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import test from 'node:test'
import { load, read } from './load.mjs'

const words = await load('words.ts')
const checks = await load('checks.ts')
const { zoomFor } = await load('scale.ts')
const { notes } = await load('screens/updates.ts')

const files = readdirSync(fileURLToPath(new URL('../src', import.meta.url)), { recursive: true }).filter(name => /\.(ts|css)$/.test(name)).map(name => name.replaceAll('\\', '/'))

test('only the credits name VODKA', () => {
  for (const name of files) if (name !== 'screens/credits.ts') assert.doesNotMatch(read('src/' + name).replace(/^\s*(\/\/|\*|\/\*).*$/gm, ''), /vodka/i, name)
  assert.match(read('src/screens/credits.ts'), /VODKA by skuza/)
  assert.doesNotMatch(read('index.html'), /vodka/i)
})

test('nothing here says that the graphics card crash is solved, or uses long dashes', () => {
  for (const name of files) {
    const text = read('src/' + name)
    assert.doesNotMatch(text, /[—–→]/, name)
    assert.doesNotMatch(text, /887A0005|crash[^.'`\n]{0,40}\b(?<!not )(fixed|solved)\b/i, name)
  }
})

test('nothing comes from outside', () => {
  for (const name of files) assert.doesNotMatch(read('src/' + name).replaceAll('http://www.w3.org/2000/svg', ''), /https?:\/\//, name)
  assert.doesNotMatch(read('index.html'), /https?:|<script>|onload=/)
})

test('the size follows the window', () => {
  assert.deepEqual([[820, 560], [1040, 700], [1280, 717], [1920, 1080], [2560, 1440], [3840, 2160], [500, 300]].map(([w, h]) => zoomFor(w, h)), [0.8, 0.95, 1, 1.5, 1.95, 2.9, 0.8])
  assert.equal(zoomFor(0, 0), 1)
  assert.ok(zoomFor(1280, 717, 'biggest') > zoomFor(1280, 717, 'bigger'))
})

test('dates and sizes the way people say them', () => {
  const now = new Date(2026, 11, 24, 9, 0)
  const at = (...when) => new Date(...when).getTime() / 1000
  assert.equal(words.onDayAt(at(2026, 11, 23, 23, 8), now), 'Yesterday, 23:08')
  assert.equal(words.atDayAt(at(2026, 11, 24, 8, 5), now), 'today, 08:05')
  assert.equal(words.onDay(at(2025, 0, 2), now), '2 Jan 2025')
  assert.equal(words.span(7800), '2 h 10 min')
  assert.equal(words.span(59.7 * 60), '1 h')
  assert.equal(words.size(61e6), '61 MB')
  assert.equal(words.list(['a', 'b', 'c']), 'a, b and c')
})

test('a check speaks the launcher’s own words', () => {
  const said = (id, status, detail, more = {}) => checks.said({ id, status, detail, ...more })
  assert.match(said('pagefile', 'bad', 'Custom and small (up to 4 GB; commit limit ~20 GB). The game and shader compiler can crash with os error 1455.'), /only grow to 4 GB/)
  assert.match(said('pagefile', 'warn', 'System managed, but only 6.2 GB free on C:. Windows needs about 20 GB free'), /Drive C has only 6.2 GB/)
  assert.match(said('memory', 'warn', '8 GB RAM: 16 GB or more is needed; keep the pagefile System Managed and close other apps. Only 9 GB free on the shader cache drive: keep at least 20 GB free.'), /has 8 GB.*Only 9 GB is free/)
  assert.match(said('shaders', 'warn', "Found 3 unrecognized extra file(s) in shader-replace."), /^3 files/)
  assert.match(said('driver', 'warn', 'Version 566.36. Older than 572.16: update'), /^You have 566.36\./)
  assert.match(said('remappers', 'warn', 'DS4Windows, reWASD running: it can swap'), /^DS4Windows, reWASD are running/)
  assert.equal(said('made-up', 'warn', 'As it came.'), 'As it came.')
  assert.equal(checks.outcomeText('pagefile', false, 'cancelled', null).bad, false)
  assert.equal(checks.outcomeText('dxr', true, 'something new', 5).bad, true)
})

test('release notes are read as text, never as a page', () => {
  const text = JSON.stringify(notes('## New\n- **One** [thing](javascript:x)\n- <img src=x onerror=y> two\n\nPlain `text`.\n---\n'))
  assert.match(text, /"One thing"/)
  assert.doesNotMatch(text, /javascript|onerror|\*\*|---/)
})
