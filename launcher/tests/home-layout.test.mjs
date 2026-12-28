import test from 'node:test'
import assert from 'node:assert/strict'
import { load, started, asked, answers } from './load.mjs'

const core = await load('core.ts')
const { playPanel } = await load('screens/home.ts')
const all = tree => Array.isArray(tree) ? tree.flatMap(all) : !tree || typeof tree !== 'object' ? [] : [tree, ...tree.kids.flatMap(all)]
const buttons = tree => all(tree).filter(node => node.tag === 'button')

test('Play screen exposes honest preparation and direct routes', async () => {
  await started(core)
  core.state.config.launch.beerMode = 'performance'
  core.go('home')
  let played = 0
  const view = () => playPanel(() => played++)
  const text = JSON.stringify(view())
  assert.match(text, /Play will check/)
  assert.doesNotMatch(text, /Ready to play/)
  assert.match(text, /BEER Performance/)
  assert.match(text, /pipelines may still compile/)
  for (const [label, route] of [['Runtimes', 'parts'], ['Mods', 'mods']]) {
    buttons(view()).find(button => button.kids.includes(label)).props.onclick()
    assert.equal(core.state.place, route)
    core.back()
  }
  assert.equal(played, 0)
  assert.equal(asked.some(([name]) => name === 'start'), false)
  assert.ok(buttons(view()).some(button => button.kids.includes('Prepare shaders')))
  buttons(view()).find(button => button.kids.includes('Play')).props.onclick()
  assert.equal(played, 1)
})
