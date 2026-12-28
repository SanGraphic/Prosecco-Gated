// The glass of dots. How full it stands is how much graphics memory the
// settings ask for. Drawn with WebGL, about thirty times a second, and not at
// all while the game runs or the window is out of sight.

const VERTEX = `
attribute vec4 a; attribute vec4 e;
uniform float t, f, safe, asp, wide, sz, hal, sl, plain, word, ws, show; uniform vec2 m; uniform vec4 box;
varying vec4 C; varying float B;
float R(float s) { return .33 * pow(max(s, .0004), .4) * (1.13 - .2 * s); }
float bell(float x, float w) { return exp(-x * x * w); }
void main() {
  float k = a.x, s = a.y, q = a.z, r = 0., y = 0., al = 0., z0 = 1., tw = .5 + .5 * sin(t * (1.5 + e.x * 3.) + e.y * 40.);
  vec3 ice = mix(vec3(.22, .56, .90), vec3(.70, .91, 1.), e.x), white = vec3(.93, .98, 1.), col = ice;
  float wet = 0.; B = 0.;
  if (k < .5) {
    q += t * .13; r = R(s); y = -.1 + 1.1 * s;
    float fr = pow(1. - abs(sin(q)), 1.5), front = smoothstep(-.1, .3, sin(q));
    float gl = bell(cos(q) + .66, 130.) * (.35 + .65 * smoothstep(.05, .5, s)) + .55 * bell(cos(q) - .8, 420.) + .3 * bell(cos(q) + .42, 700.);
    float sweep = bell(s - fract(t * .06) * 1.7 + .3, 90.);
    al = .075 + .5 * fr + front * gl * .95 + sweep * .38; col = mix(ice, white, .35 + .65 * front * gl); z0 = .82 + .5 * front * gl;
  } else if (k < 1.5) {
    s *= f; wet = 1.; q += t * (.22 + .08 * sin(s * 7. + t * .3)); r = R(s) * .955; y = -.1 + 1.1 * s;
    float ca = pow(.5 + .5 * sin(q * 3. + s * 17. - t * 1.1 + 1.7 * sin(q * 2. - s * 9. + t * .6)), 5.);
    al = .14 + .8 * ca + .25 * pow(1. - abs(sin(q)), 2.); col = mix(vec3(.24, .6, .95), vec3(.72, .93, 1.), ca); z0 = .85 + .45 * ca;
  } else if (k < 2.5) {
    s = fract(s + .012 * sin(t * .5 + e.x * 30.)) * f; wet = 1.; q += t * (.62 - .4 * a.w); r = R(s) * a.w * .93; y = -.1 + 1.1 * s;
    float ca = pow(.5 + .5 * sin(q * 2. + s * 12. + t * .9 + 2. * sin(s * 7. - t * .5)), 3.);
    al = (.24 + .6 * ca) * (.5 + .5 * tw); col = mix(vec3(.16, .5, .92), vec3(.5, .82, 1.), e.x); z0 = .85 + .7 * e.y * e.y;
  } else if (k < 4.5) {
    float w = a.w, am = .0035 + .03 * sl; wet = 1.; s = f + .001; q += t * .3;
    r = R(f) * w * .955;
    y = -.1 + 1.1 * f + am * (sin(q * 2. + t * 2.3) * w + .6 * sin(w * 22. - t * 3.6) + .5 * sin(q * 5. - t * 1.7) * w) + .012 * pow(w, 14.) + sl * .05 * w * cos(q - t * 5.);
    if (k < 3.5) { float ri = .5 + .5 * sin(w * 30. - t * 2.6 + 1.5 * sin(q * 3.)); al = .22 + .5 * ri * ri + .35 * pow(w, 10.); col = mix(ice, white, .45); z0 = .85; }
    else { float po = fract(e.x * 9. + t * (.12 + .3 * e.y)); al = .8 * smoothstep(0., .15, po) * (1. - smoothstep(.9, 1., po)); z0 = 1.3 + 3. * po * e.y; y += .004; col = white; B = step(2.2, z0); }
  } else if (k < 5.5) {
    float h = fract(e.x + t * (.055 + .06 * e.y)); wet = 1.; h = pow(h, 1.25); s = h * f; float g2 = a.w * (s < .1 ? s * 10. : 1.);
    q += t * .09 + .28 * h * sin(h * 11. + a.z * 5. + t * .5); r = R(s) * g2 * .92; y = -.1 + 1.1 * s;
    z0 = (1.1 + 3.2 * h * (.35 + .65 * e.y * e.y)) * (1. + .3 * a.y); al = .9 * smoothstep(0., .04, h); col = mix(vec3(.55, .84, 1.), white, e.y); B = step(2.3, z0);
  } else if (k < 6.5) {
    float v = .5 + .5 * e.y, h = fract(e.x + t * .55 * v); r = R(f) * a.w * (1. + .15 * h); y = -.1 + 1.1 * f + (.12 + .22 * sl) * v * v * 4. * h * (1. - h);
    al = .85 * (1. - h); col = white; wet = 1.; s = f; z0 = .9;
  } else if (k < 7.5) {
    q += t * .13; r = R(1.) * (1. - .012 * a.y); y = 1. - .006 * a.y; al = .42 + .5 * bell(cos(q) + .5, 16.) + .4 * bell(cos(q) - .85, 40.); col = white; z0 = 1.05;
  } else if (k < 8.5) {
    r = R(safe) * 1.018; y = -.1 + 1.1 * safe; q += t * .05; al = (1. - plain) * (.8 + .2 * tw); col = white; z0 = 1.3;
  } else if (k < 9.5) {
    y = mix(-.5, -.092, s); r = .0135 + .055 * exp(-(y + .5) * 30.) + .05 * exp((y + .092) * 34.); q += y * 34. + t * .7;
    float pu = bell(s - fract(t * .22) * 1.5 + .25, 60.); al = .28 + .3 * tw * e.x + .6 * pu + .3 * abs(cos(q)); col = mix(ice, white, .4 + .5 * pu); z0 = .85 + .5 * pu;
  } else if (k < 10.5) {
    r = .272 * a.w; y = -.52 + .05 * exp(-a.w * 9.); q += t * .13; float ri = .5 + .5 * sin(a.w * 46. - t * 1.9);
    al = .10 + .34 * ri * ri * (1. - .5 * a.w) + .75 * smoothstep(.965, 1., a.w) + .5 * bell(cos(q) + .6, 60.) * a.w; col = mix(ice, white, .4); z0 = .85;
  } else if (k < 11.5) {
    r = .27 + .36 * a.w; y = -.528; float ca = pow(.5 + .5 * sin(q * 5. + a.w * 14. - t * .8 + 2. * sin(q * 3. + t * .5)), 4.); al = (.05 + .5 * ca) * pow(1. - a.w, 1.6); z0 = .9;
  } else {
    q += t * (.05 + .12 * e.x); r = .4 + .42 * a.w; y = -.55 + 1.7 * fract(s + t * (.008 + .02 * e.y)); al = .45 * tw; z0 = .7 + 1.5 * e.y * e.y;
  }
  if (wet > .5 && plain < .5) { float o = smoothstep(safe - .002, safe + .004, s); col = mix(col, mix(vec3(1., .42, .32), vec3(1., .74, .66), e.x * .8), o); al *= 1. + .25 * o; }
  if (k > .5 && k < 5.6) al *= clamp(.12 + f * 1.1, 0., 1.);
  float x = cos(q) * r, z = sin(q) * r; x += m.x * .05 * (y + .5);
  float pz = 1. / (1. - z * .34), d = clamp(z / .33 * .5 + .5, 0., 1.);
  y -= z * (.17 + m.y * .10);
  al *= mix(.42, 1., d);
  gl_Position = vec4(x * pz * 1.16279 / asp, (y - .24) * 1.16279, 0., 1.);
  gl_Position.xy = gl_Position.xy * box.xy + box.zw;
  if (word > .001) {
    float g1 = smoothstep(0., 1., clamp(word * 1.7 - e.x * .7, 0., 1.)), arc = g1 * (1. - g1);
    vec2 wp = vec2(e.z * ws + .004 * sin(t * 1.3 + e.y * 40.), e.w * ws * wide + .006 * cos(t * 1.1 + e.x * 50.));
    gl_Position.xy = mix(gl_Position.xy, wp, g1) + vec2(sin(e.y * 40. + t) * .22, .28 * (e.y - .2)) * arc;
    al = mix(al, .30 + .5 * tw * e.y, g1); col = mix(col, ice, g1); z0 = mix(z0, .95, g1); pz = mix(pz, 1., g1); if (g1 > .5) B = 0.;
  }
  float px = (.95 + .75 * e.y) * z0 * pz * sz;
  if (B > .5) px = max(px, 3.);
  gl_PointSize = hal > .5 ? px * 7. + 3. : px + .6; if (hal > .5) B = 0.;
  C = vec4(col, al * show * (hal > .5 ? .055 : 1.));
}`

const FRAGMENT = `
precision mediump float; varying vec4 C; varying float B;
void main() {
  vec2 c = gl_PointCoord - .5; float d = length(c) * 2., a = smoothstep(1., .25, d);
  if (B > .5) { a = .16 + .9 * smoothstep(.45, .78, d); a *= smoothstep(1., .84, d); a += smoothstep(.3, .0, length(c - vec2(-.16, -.18)) * 2.); }
  a *= C.a; gl_FragColor = vec4(C.rgb * a, a);
}`

const TURN = Math.PI * 2
const GOLDEN = 2.399963

/** Half the bowl's width at a height from 0 (its bottom) to 1 (its rim), as in the shader. */
export function bowl(height: number): number {
  return 0.33 * Math.max(height, 0.0004) ** 0.4 * (1.13 - 0.2 * height)
}

/** Where a height stands on the canvas, from its top, as a share of the canvas height. */
export function fromTop(height: number): number {
  return 0.5 - ((-0.1 + 1.1 * height - 0.24) * 1.16279) / 2
}

/** Which part of the glass a dot belongs to, and where it sits on it. */
function dots(): number[][] {
  const { random, pow, sqrt } = Math
  const all: number[][] = []
  const add = (n: number, at: (i: number, u: number) => number[]) => {
    for (let i = 0; i < n; i++) all.push([...at(i, i / n), random(), random()])
  }
  add(15000, (i, u) => [0, pow(u, 0.82), i * GOLDEN, 1]) // glass
  add(11000, (i, u) => [1, pow(u, 0.8), i * GOLDEN, 1]) // wine against it
  add(13000, () => [2, pow(random(), 0.8), random() * TURN, sqrt(random())]) // wine inside
  add(5200, (i, u) => [3, 0, i * GOLDEN, sqrt(u)]) // surface
  add(1500, () => [4, 0, random() * TURN, 0.84 + 0.16 * sqrt(random())]) // foam
  const strings = Array.from({ length: 13 }, () => [random() * TURN, 0.1 + 0.75 * sqrt(random())])
  add(1500, i => [5, 0, strings[i % 13][0] + random() * 0.05, strings[i % 13][1]]) // strings of bubbles
  add(420, () => [5, 1, random() * TURN, sqrt(random()) * 0.9]) // loose bubbles
  add(420, () => [6, 0, random() * TURN, sqrt(random()) * 0.8]) // fizz above
  add(1500, (i, u) => [7, i % 3, u * 3 * TURN, 1]) // rim
  add(520, (_, u) => [8, 0, u * TURN, 1]) // safe line
  add(4200, (i, u) => [9, u, ((i % 4) * TURN) / 4 + (random() - 0.5) * 0.55, 1]) // stem
  add(6000, (i, u) => [10, 0, i * GOLDEN, sqrt(u)]) // foot
  add(2600, () => [11, 0, random() * TURN, random()]) // light on the table
  add(700, () => [12, random(), random() * TURN, random()]) // drifting sparks
  // Mixed, so that the first fifth of them is a fair sample for the glow.
  for (let i = all.length - 1; i > 0; i--) {
    const j = (random() * (i + 1)) | 0
    ;[all[i], all[j]] = [all[j], all[i]]
  }
  return all
}

/** For the still glass: how far out a dot stands, how high, how bright, and at which height of the wine. */
function stands(part: number, up: number, turn: number, out: number, level: number, safe: number):
  [wide: number, high: number, bright: number, wine?: number] | null {
  const lift = (height: number) => -0.1 + 1.1 * height
  switch (part) {
    case 0: return [bowl(up), lift(up), 0.12 + 0.5 * (1 - Math.abs(Math.sin(turn)))]
    case 1: return [bowl(up * level) * 0.955, lift(up * level), 0.55, up * level]
    case 2: return [bowl(up * level) * out * 0.93, lift(up * level), 0.5, up * level]
    case 3:
    case 4: return [bowl(level) * out * 0.955, lift(level), 0.6, level]
    case 7: return [bowl(1), 1, 0.8]
    case 8: return [bowl(safe) * 1.018, lift(safe), 0.9]
    case 9: {
      const high = -0.5 + 0.408 * up
      return [0.0135 + 0.055 * Math.exp(-(high + 0.5) * 30) + 0.05 * Math.exp((high + 0.092) * 34), high, 0.5]
    }
    case 10: return [0.272 * out, -0.52 + 0.05 * Math.exp(-out * 9), 0.35]
  }
  return null
}

const INK = { width: 900, height: 210 }

/** The pixels of the name, for the dots to stand on. */
function name(): number[] {
  const canvas = document.createElement('canvas')
  canvas.width = INK.width
  canvas.height = INK.height
  const at = canvas.getContext('2d', { willReadFrequently: true })
  const ink: number[] = []
  if (at) {
    at.font = '600 200px Outfit, sans-serif'
    at.textAlign = 'center'
    at.textBaseline = 'middle'
    at.fillText('Prosecco', INK.width / 2, INK.height / 2, INK.width - 20)
    const { data } = at.getImageData(0, 0, INK.width, INK.height)
    for (let i = 0; i < INK.width * INK.height; i++) if (data[i * 4 + 3] > 128) ink.push(i)
  }
  return ink.length ? ink : [(INK.width * INK.height) / 2]
}

const UNIFORMS = ['t', 'f', 'safe', 'asp', 'wide', 'sz', 'hal', 'sl', 'plain', 'word', 'ws', 'show', 'm', 'box'] as const

interface Look {
  t: number
  level: number
  slosh: number
  x: number
  y: number
  word: number
  show: number
}

type Painter = (look: Look) => void

/** Room over the glass, and all that the glass leaves of the pane. styles.css has the same two. */
export const ABOVE = 46
export const PLATE = 188

const OPENING = { hold: 0.75, pour: 1.55 }
/** When the rest of the launcher starts to show, in seconds. */
export const CURTAIN = OPENING.hold + 0.35

export class Glass {
  /** 0 to 1 of the card. */
  level = 0.12
  safe = 0.8
  /** Without the safe line and its colours. */
  plain = true
  private still = matchMedia('(prefers-reduced-motion: reduce)')
  private paint: Painter | null | undefined
  private shown = 0.12
  private slosh = 0
  private age = 0
  private time = 20
  private last = 0
  private frame = 0
  private resting = false
  private opening: boolean
  private aim = { x: 0, y: 0 }
  private lean = { x: 0, y: 0 }

  constructor(private canvas: HTMLCanvasElement, private pane: HTMLElement, private opened: () => void) {
    this.opening = !this.still.matches
    canvas.addEventListener('webglcontextlost', e => {
      e.preventDefault()
      this.paint = null
    })
    canvas.addEventListener('webglcontextrestored', () => { this.paint = this.webgl() })
    pane.addEventListener('pointermove', e => {
      const at = pane.getBoundingClientRect()
      this.aim = { x: (e.clientX - at.left) / at.width - 0.5, y: (e.clientY - at.top) / at.height - 0.5 }
    })
    pane.addEventListener('pointerleave', () => { this.aim = { x: 0, y: 0 } })
    pane.addEventListener('click', () => this.nudge())
    addEventListener('resize', () => this.changed())
    this.still.addEventListener('change', () => this.wake())
  }

  start(): void {
    this.paint = this.webgl() ?? this.flat()
    if (!this.opening) this.settle()
    this.wake()
  }

  /** Ends the opening at once. */
  skip(): void {
    if (this.opening) this.age = Math.max(this.age, OPENING.hold + OPENING.pour)
  }

  nudge(by = 0.7): void {
    this.slosh = Math.min(1, this.slosh + by)
  }

  /** Nothing is drawn while the game has the graphics card. */
  rest(resting: boolean): void {
    if (this.resting === resting) return
    this.resting = resting
    this.wake()
  }

  /** A new level or line, for the times when nothing moves by itself. */
  changed(): void {
    // Before the start there is nothing to draw with, and the opening is still to come.
    if (this.paint === undefined) return
    if (this.quiet) this.once()
  }

  private get quiet(): boolean {
    return this.still.matches || this.resting || !this.paint
  }

  private settle(): void {
    this.opening = false
    this.opened()
  }

  private wake(): void {
    if (this.paint === undefined) return
    cancelAnimationFrame(this.frame)
    if (this.quiet) this.once()
    else this.frame = requestAnimationFrame(at => this.loop(at))
  }

  /** One picture, without movement. */
  private once(): void {
    if (this.opening) this.settle()
    this.shown = this.level
    this.paint?.({ t: 20, level: this.level, slosh: 0, x: 0, y: 0, word: 0, show: this.resting ? 0.35 : 1 })
  }

  private loop(at: number): void {
    this.frame = requestAnimationFrame(next => this.loop(next))
    if (at - this.last < 30 || document.hidden) return
    const dt = Math.min(0.08, (at - this.last) / 1000)
    this.last = at
    this.time += dt
    this.age += dt
    const gap = this.level - this.shown
    this.shown += gap * Math.min(1, dt * 2.6)
    this.slosh = Math.max(this.slosh * (1 - dt * 1.1), Math.min(1, Math.abs(gap) * 22))
    this.lean.x += (this.aim.x - this.lean.x) * Math.min(1, dt * 4)
    this.lean.y += (this.aim.y - this.lean.y) * Math.min(1, dt * 4)
    let word = 0
    if (this.opening) {
      word = 1 - Math.min(1, Math.max(0, (this.age - OPENING.hold) / OPENING.pour))
      if (word <= 0) this.settle()
    }
    this.paint?.({
      t: this.time, level: this.shown, slosh: this.slosh, x: this.lean.x, y: this.lean.y, word, show: Math.min(1, this.age / 0.4),
    })
  }

  /** Where the glass stands. While the name is up the canvas is the whole window. */
  private place(): { width: number; height: number; box: [number, number, number, number]; ratio: number } | null {
    const { canvas, pane } = this
    const at = pane.getBoundingClientRect()
    const width = canvas.clientWidth
    const height = canvas.clientHeight
    if (!width || !height || !at.width) return null
    const tall = Math.max(1, at.height - PLATE)
    const own = canvas.getBoundingClientRect()
    return {
      width, height, ratio: at.width / tall,
      box: [
        at.width / width, tall / height,
        (2 * (at.left - own.left + at.width / 2)) / width - 1,
        1 - (2 * (at.top + ABOVE - own.top + tall / 2)) / height,
      ],
    }
  }

  private size(width: number, height: number): number {
    const d = Math.min(2, devicePixelRatio || 1)
    const w = Math.round(width * d)
    const h = Math.round(height * d)
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w
      this.canvas.height = h
    }
    return d
  }

  private webgl(): Painter | null {
    const gl = this.canvas.getContext('webgl', { alpha: true, antialias: false, powerPreference: 'low-power' })
    if (!gl) return null
    const program = gl.createProgram()
    for (const [type, source] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, FRAGMENT]] as const) {
      const shader = gl.createShader(type)!
      gl.shaderSource(shader, source)
      gl.compileShader(shader)
      gl.attachShader(program, shader)
    }
    gl.linkProgram(program)
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null
    gl.useProgram(program)
    const all = dots()
    const ink = name()
    const data = new Float32Array(all.length * 8)
    all.forEach((dot, i) => {
      const spot = ink[(Math.random() * ink.length) | 0]
      data.set(dot, i * 8)
      data[i * 8 + 6] = ((spot % INK.width) + Math.random() - INK.width / 2) / (INK.width / 2)
      data[i * 8 + 7] = (INK.height / 2 - ((spot / INK.width) | 0) - Math.random()) / (INK.width / 2)
    })
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer())
    gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW)
    ;['a', 'e'].forEach((attribute, i) => {
      const at = gl.getAttribLocation(program, attribute)
      gl.enableVertexAttribArray(at)
      gl.vertexAttribPointer(at, 4, gl.FLOAT, false, 32, i * 16)
    })
    gl.enable(gl.BLEND)
    gl.blendFunc(gl.ONE, gl.ONE)
    const u = Object.fromEntries(UNIFORMS.map(n => [n, gl.getUniformLocation(program, n)])) as Record<(typeof UNIFORMS)[number], WebGLUniformLocation | null>
    return look => {
      const at = this.place()
      if (!at) return
      const d = this.size(at.width, at.height)
      gl.viewport(0, 0, this.canvas.width, this.canvas.height)
      gl.clear(gl.COLOR_BUFFER_BIT)
      gl.uniform1f(u.t, look.t)
      gl.uniform1f(u.f, look.level)
      gl.uniform1f(u.safe, this.safe)
      gl.uniform1f(u.asp, at.ratio)
      gl.uniform1f(u.wide, at.width / at.height)
      gl.uniform1f(u.sl, look.slosh)
      gl.uniform1f(u.plain, this.plain ? 1 : 0)
      gl.uniform2f(u.m, look.x, look.y)
      gl.uniform4f(u.box, ...at.box)
      gl.uniform1f(u.word, look.word)
      gl.uniform1f(u.ws, 0.78)
      gl.uniform1f(u.show, look.show)
      gl.uniform1f(u.sz, d * Math.min(1.7, Math.max(0.8, (this.pane.clientHeight - PLATE) / 760)))
      gl.uniform1f(u.hal, 1)
      gl.drawArrays(gl.POINTS, 0, (all.length / 5) | 0)
      gl.uniform1f(u.hal, 0)
      gl.drawArrays(gl.POINTS, 0, all.length)
    }
  }

  /** Without WebGL: the same glass, standing still and with fewer dots. */
  private flat(): Painter | null {
    const ink = this.canvas.getContext('2d')
    if (!ink) return null
    const some = dots().filter((_, i) => i % 5 === 0)
    return look => {
      const at = this.place()
      if (!at) return
      const d = this.size(at.width, at.height)
      ink.setTransform(d, 0, 0, d, 0, 0)
      ink.clearRect(0, 0, at.width, at.height)
      const tall = at.box[1] * at.height
      const middle = ((at.box[2] + 1) / 2) * at.width
      const top = ((1 - at.box[3]) / 2) * at.height - tall / 2
      for (const [part, up, turn, out, , shade] of some) {
        if (part === 8 && this.plain) continue
        const spot = stands(part, up, turn, out, look.level, this.safe)
        if (!spot) continue
        const [wide, high, bright, wine = 0] = spot
        const low = high - Math.sin(turn) * wide * 0.17
        ink.globalAlpha = bright * look.show
        ink.fillStyle = wine > this.safe && !this.plain ? '#FF9A85' : shade > 0.7 ? '#EAF3F9' : '#7CC4EB'
        ink.fillRect(middle + (Math.cos(turn) * wide * 1.16279 * tall) / 2, top + (0.5 - ((low - 0.24) * 1.16279) / 2) * tall, 1.3, 1.3)
      }
    }
  }
}
