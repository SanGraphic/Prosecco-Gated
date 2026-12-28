import assert from 'node:assert/strict'
import test from 'node:test'
import { asked, answers, load, read, started } from './load.mjs'

const core = await load('core.ts')
const keys = await load('settings/keys.ts')
const bindings = await load('settings/bindings.ts')

test('the usual keys are the ones the native side starts with', () => {
  const rust = read('src-tauri/src/bindings.rs')
  const body = rust.slice(rust.indexOf('impl Default for Bindings'))
  const theirs = Object.fromEntries([...body.slice(0, body.indexOf('keys.insert')).matchAll(/\("(\w+)", &\[([^\]]*)\]/g)].map(([, key, list]) => [key, [...list.matchAll(/"([^"]+)"/g)].map(m => m[1])]))
  assert.deepEqual(bindings.defaultKeys, theirs)
  const named = keys.ACTIONS.flatMap(([, , list]) => list.map(a => a.key))
  assert.deepEqual([...named].sort(), Object.keys(theirs).sort(), 'every action has a line, once')
})

test('a press goes into the file in the file’s words', () => {
  const say = (code, key) => keys.tokenOf({ code, key })
  assert.equal(say('KeyQ', 'a'), 'A') // a French keyboard
  assert.equal(say('KeyD', 'в'), 'D') // a Russian one
  assert.equal(say('Numpad4', '4'), 'Num4')
  assert.equal(say('Digit4', '"'), '4')
  assert.equal(say('ShiftRight', 'Shift'), 'Shift')
  assert.equal(say('PageUp', 'PageUp'), '0x21')
  assert.equal(say('F13', 'F13'), null)
  assert.deepEqual([0, 1, 2, 3, 4].map(keys.mouseToken), ['Mouse1', 'Mouse3', 'Mouse2', 'Mouse4', 'Mouse5'])
  assert.equal(keys.keyName('0xDE'), "'")
  assert.equal(keys.keyName('Mouse1'), 'Left click')
})

test('a key takes the place that was pressed, and is never there twice', () => {
  assert.deepEqual(keys.placed(['R', 'Backspace'], 0, 'T', false), ['T', 'Backspace'])
  assert.deepEqual(keys.placed(['R', 'Backspace'], 0, 'backspace', false), ['Backspace'])
  assert.deepEqual(keys.placed(['R'], null, 'R', false), ['R'])
  assert.deepEqual(keys.placed(['Alt'], null, 'Z', true), ['Alt'])
})

test('changes are written one after another, each on what the last one left', async () => {
  await started(core)
  let digest = 0
  answers.load_bindings = { source: { path: 'game/bindings.ini', digest: null }, bindings: { ...bindings.bindingDefaults, enabled: true, keys: structuredClone(bindings.defaultKeys) }, error: null }
  answers.save_bindings = ({ bindings }) => ({ source: { path: 'data/bindings.ini', digest: String(++digest) }, bindings, error: null })
  await keys.readKeys()
  keys.dropKey('A', 1)
  keys.dropKey('B', 0)
  await keys.keysWritten()
  const saves = asked.filter(([name]) => name === 'save_bindings').map(([, args]) => args)
  assert.deepEqual(saves.map(s => s.expected.digest), [null, '1'])
  assert.deepEqual(saves[1].bindings.keys.A, ['Shift'])
  assert.deepEqual(saves[1].bindings.keys.B, ['Backspace'])
  assert.equal(core.state.config.paths.bindings, 'data/bindings.ini', 'the place it could be written to is kept')
})

test('the usual keys do not clash with each other', () => {
  assert.equal(bindings.bindingConflicts(bindings.defaultKeys, ['RightStickMouse']).size, 0)
})
