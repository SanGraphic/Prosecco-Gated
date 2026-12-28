// V7.0.3 offline rehearsal. No game access. Only consume the active subseason's
// logged seasonal variants. Occurrence counts are not measured duration.
'use strict'
const fs = require('node:fs')
const families = {
  clear: ['f5a87b65','614a1f91','36a83d84'],
  cloud: ['30fdaf5c','bb898d2d','19d4f1d9','27c5e0d7','cd489a71'],
  mist: ['5974e8e5'], fog: ['d61bde01'],
  rain: ['995c7f44','e72679d5','031e5073','54a69840'],
  heavy: ['e7cb5783','7d710bf6'], thunder: ['7c1c4a13','606dfa69']
}
function pool(line) {
  const match = /V7_WEATHER_POOL rank=([0-7]) slots=([0-9a-f:,]+)(?:\s|$)/.exec(line)
  if (!match) throw Error('Missing valid seasonal evidence')
  const types = new Map()
  for (const item of match[2].split(',')) {
    const row = /^(\d+):([a-f0-9]{8}):(\d+)$/.exec(item)
    if (!row) throw Error('Invalid slot')
    const id = +row[1], n = +row[3]
    if (id < 17 || id > 255 || !n || n > 65535 || types.has(id)) throw Error('Invalid or duplicate ID')
    const family = Object.keys(families).find(key => families[key].includes(row[2]))
    // Unknown kinds and special types have no eligible family.
    types.set(id, {id, n, family})
  }
  return {rank: +match[1], types}
}
// One stable draw per simulated calendar day. Menus and frame rate cannot
// reroll the forecast. Morning and evening support mist, afternoon supports storms.
function plan(p, day, salt = 1) {
  if (!Number.isSafeInteger(day) || day < 0 || !Number.isInteger(salt)) return
  let s = (salt ^ Math.imul(day + 1, 0x9e3779b1) ^ (p.rank << 24)) >>> 0
  function rand() {
    s = (s + 0x6d2b79f5) >>> 0
    let z = Math.imul(s ^ s >>> 15, s | 1)
    z ^= z + Math.imul(z ^ z >>> 7, z | 61)
    return ((z ^ z >>> 14) >>> 0) / 4294967296
  }
  const slots = [...p.types.values()].filter(r => r.family)
  function pick(weights) {
    const w = slots.map(r => r.n * (weights[r.family] ?? 0))
    let x = rand() * w.reduce((a,b) => a+b,0)
    return slots.find((_,i) => (x -= w[i]) < 0)
  }
  // Trial weights, never claimed to be the title's probabilities.
  // Use only weather present in this subsection of the story calendar.
  // Extra opportunities scale with its share of weather-bearing slots.
  const share = slots.reduce((sum,r) => sum + (['clear','cloud'].includes(r.family) ? 0 : r.n),0) /
    Math.max(1,slots.reduce((sum,r) => sum+r.n,0))
  if (rand() >= Math.min(0.42, share * 1.25)) return
  const peak = pick({mist:1, fog:0.65, rain:1, heavy:0.85, thunder:0.45})
  if (!peak) return
  const haze = ['mist','fog'].includes(peak.family)
  const start = (haze ? (rand() < 0.62 ? 300 : 1060) : 670) +
    Math.floor(rand() * (haze ? 80 : 305))
  // Most dawn/dusk events use only part of the local look. Never make a
  // full fog wall or use a different season when a variant is missing.
  const strength = haze ? 0.25 + rand() * (peak.family === 'mist' ? 0.4 : 0.24) : 1
  const shoulder = haze ? undefined : pick({cloud:1})
  const rain = haze ? undefined : pick({rain:1})
  if (!haze && (!shoulder || !rain)) return
  const chain = haze ? [peak] : [shoulder,rain,peak]
  const duration = 75 + Math.floor(rand()*51)
  return {day, rank:p.rank, start, duration, strength, peak:peak.family,
    path:[...chain,...chain.slice(0,-1).reverse()].map(x => x.id)}
}
// Fail closed. Never change the clock, lock weather, synthesize special types,
// resume midway after a mission, or start across an upcoming native transition.
function playback(p) {
  let active, lastDay = -1, lastEnd = -Infinity
  return (event, f) => {
    const t = f.minute
    const allowed = event && f.enabled === true && f.freeRoam === true && f.exterior === true &&
      f.clockRunning === true && f.mission === false && f.cutscene === false &&
      f.preset === false && f.script === false && f.externalFx === false &&
      f.loading === false && f.blending === false && f.held === false &&
      f.day === event.day && f.rank === p.rank && event.rank === p.rank &&
      Number.isInteger(f.storyMin) && f.storyMin >= 0 && f.storyMin <= p.rank &&
      Number.isFinite(t) && t >= 0 && t < 1440 &&
      Number.isFinite(f.untilNext) && f.untilNext >= event.start + event.duration - t + 10 &&
      ['clear','cloud'].includes(p.types.get(f.base)?.family)
    if (!allowed || (active && (event !== active.event || f.base !== active.base ||
      t < active.t || t - active.t > 2))) {
      active = undefined
      return
    }
    if (!active) {
      if (lastDay >= f.day || f.day*1440+t - lastEnd < 720 ||
          t < event.start || t >= event.start + 1) return
      lastDay = f.day
      lastEnd = f.day*1440 + event.start + event.duration
      active = {event, base:f.base, t}
    }
    active.t = t
    const u = (t - event.start) / event.duration
    if (u >= 1) { active = undefined; return }
    // Hold the peak for the middle quarter, blend both shoulders continuously.
    const keys = [f.base,...event.path,f.base]
    const v = Math.min(0.5, u/0.75) + Math.max(0,(u-0.625)/0.75)
    const x = v * (keys.length - 1)
    const i = Math.min(keys.length - 2, Math.floor(x)), b = x-i
    const mix = b*b*(3-2*b)
    if (event.strength < 1)
      return {from:f.base,to:event.path[0],mix:event.strength * (i ? 1-mix : mix)}
    return {from:keys[i],to:keys[i+1],mix}
  }
}
module.exports = {pool,plan,playback}
if (require.main === module) {
  const input = fs.readFileSync(process.argv[2],'utf8')
  const rows = input.split(/\r?\n/).filter(l => l.includes('V7_WEATHER_POOL'))
  if (!rows.length) throw Error('No V7 weather-pool evidence in this log')
  for (const row of rows) {
    const p = pool(row)
    const candidates = Array.from({length:30},(_,d) => plan(p,d)).filter(Boolean)
    console.log(JSON.stringify({scope:'illustrative proposals only, before live guards', rank:p.rank,candidates}))
  }
}
