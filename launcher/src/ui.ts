// The page is described as a tree and patched into place, so an open menu,
// the caret and the focus stay where they are while numbers change around them.

type Prop = unknown
export type Props = Record<string, Prop>
type Kid = VNode | string
export type Child = Kid | number | false | null | undefined | Child[]

export interface VNode {
  tag: string
  key?: string
  props: Props
  kids: Kid[]
}

const SVG = 'http://www.w3.org/2000/svg'
/** Set as properties, and `value` and `checked` only when the page differs. */
const LIVE = new Set(['value', 'checked', 'disabled', 'selected', 'open', 'hidden', 'indeterminate'])

function flat(kids: Child[], out: Kid[] = []): Kid[] {
  for (const kid of kids) {
    if (Array.isArray(kid)) flat(kid, out)
    else if (typeof kid === 'number') out.push(String(kid))
    else if (kid) out.push(kid)
  }
  return out
}

/** `h('button.primary', { onclick }, 'Play')` */
export function h(tag: string, props?: Props | null, ...kids: Child[]): VNode {
  const [name, ...classes] = tag.split('.')
  const { key, class: more, ...rest } = props ?? {}
  if (more) classes.push(String(more))
  if (classes.length) rest.class = classes.join(' ')
  return { tag: name || 'div', key: key as string | undefined, props: rest, kids: flat(kids) }
}

function assign(el: Element, name: string, value: Prop): void {
  if (name === 'ref') return
  if (name.startsWith('on')) {
    ;(el as unknown as Props)[name] = value ?? null
  } else if (LIVE.has(name)) {
    const at = el as unknown as Props
    const next = value ?? (name === 'value' ? '' : false)
    if (at[name] !== next) at[name] = next
  } else if (value === false || value === null || value === undefined) {
    if (name.startsWith('aria-') && value === false) el.setAttribute(name, 'false')
    else el.removeAttribute(name)
  } else {
    el.setAttribute(name, value === true ? (name.startsWith('aria-') ? 'true' : '') : String(value))
  }
}

function make(node: Kid, svg: boolean): Node {
  if (typeof node === 'string') return document.createTextNode(node)
  const inside = svg || node.tag === 'svg'
  const el = inside ? document.createElementNS(SVG, node.tag) : document.createElement(node.tag)
  // A menu takes its value only once its options are there.
  for (const [name, value] of Object.entries(node.props)) if (name !== 'value') assign(el, name, value)
  for (const kid of node.kids) el.append(make(kid, inside))
  if ('value' in node.props) assign(el, 'value', node.props.value)
  if (typeof node.props.ref === 'function') node.props.ref(el)
  return el
}

function same(a: Kid, b: Kid): boolean {
  if (typeof a === 'string' || typeof b === 'string') return typeof a === typeof b
  return a.tag === b.tag && a.key === b.key && a.props.type === b.props.type
}

function update(at: Node, old: Kid, next: Kid, svg: boolean): void {
  if (typeof next === 'string') {
    if (old !== next) at.nodeValue = next
    return
  }
  const el = at as Element
  const before = (old as VNode).props
  for (const name in before) if (!(name in next.props)) assign(el, name, undefined)
  for (const name in next.props) {
    if (name !== 'value' && (LIVE.has(name) || before[name] !== next.props[name])) assign(el, name, next.props[name])
  }
  patch(el, (old as VNode).kids, next.kids, svg || next.tag === 'svg')
  if ('value' in next.props) assign(el, 'value', next.props.value)
}

export function patch(parent: Element, old: Kid[], next: Kid[], svg = false): void {
  const left = [...old]
  next.forEach((kid, at) => {
    const found = left.findIndex((other, i) => i >= at && same(other, kid))
    if (found < 0) {
      parent.insertBefore(make(kid, svg), parent.childNodes[at] ?? null)
      left.splice(at, 0, kid)
      return
    }
    if (found > at) {
      parent.insertBefore(parent.childNodes[found], parent.childNodes[at])
      left.splice(at, 0, left.splice(found, 1)[0])
    }
    update(parent.childNodes[at], left[at], kid, svg)
    left[at] = kid
  })
  while (parent.childNodes.length > next.length) parent.lastChild!.remove()
}

/** Draws `next` into `root`, which only ever holds what this put there. */
export function mount(root: Element): (next: Child[]) => void {
  let drawn: Kid[] = []
  return next => {
    const focus = document.activeElement as HTMLElement | null
    const kids = flat(next)
    patch(root, drawn, kids)
    drawn = kids
    // Moving an element in the page takes the focus off it.
    if (focus && focus !== document.activeElement && focus !== document.body && focus.isConnected) focus.focus({ preventScroll: true })
  }
}
