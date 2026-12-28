import assert from 'node:assert/strict'
import test from 'node:test'
import { asked, answers, load, started } from './load.mjs'
const core = await load('core.ts')
const { scan } = await load('screens/scan.ts')
const { saves } = await load('screens/saves.ts')
const nodes = xs => xs.flatMap(x => Array.isArray(x) ? nodes(x) : !x || typeof x !== 'object' ? [] : [x, ...nodes(x.kids ?? [])])
const button = (tree, text) => nodes(tree).find(x => x.tag === 'button' && x.kids.includes(text))
const tick = () => new Promise(resolve => setTimeout(resolve, 0))
test('review requires confirmation before replacing an existing save', async () => {
  await started(core, { saves: { slots: 1, newest: 100, dataDir: 'd' } })
  scan.found = { saves: [{ path: 'source', name: 'Old PC', newest: 200, copy: false, slots: [{ slot: { profile: 'p', name: 's', title: 'Slot 1' }, label: 'Story', newest: 200, yours: {label: 'Mine', newest: 100}, beside: 'theirsNewer' }] }], games: [], settings: [], folders: 0, stopped: false }
  answers.preview_save_import = { token: 'preview' }
  button(saves.draw(), 'Choose saves to import').props.onclick()
  const check = nodes(saves.draw()).find(x => x.props.role === 'checkbox')
  assert.equal(check.props['aria-checked'], false)
  check.props.onclick()
  const pending = button(saves.draw(), 'Review and import 1').props.onclick()
  await tick()
  assert.match(core.state.question.text, /replace an existing save.*backup/)
  assert.equal(asked.some(([name]) => name === 'bring_in_saves'), false)
  core.state.question.answer(false)
  await pending
  assert.equal(asked.some(([name]) => name === 'bring_in_saves'), false)
})
