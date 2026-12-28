// Offline command planner. A runtime adapter must prove that it owns the
// graph slot, can release that exact claim, and has the local shelter mask.
// Weather generation and drop visibility have independent off switches.
'use strict'
const modules = ['w_mod_precip_100_drizzle','w_mod_precip_40_rain',
  'w_mod_precip_100_rain','w_mod_precip_100_heavyrain']
function precipitation() {
  let claim, last = -Infinity
  return f => {
    const valid = f.enabled === true && f.freeRoam === true && f.mission === false &&
      f.cutscene === false && f.preset === false && f.script === false && f.loading === false &&
      f.externalFx === false && f.held === false && f.exterior === true && f.raining === true &&
      f.shelterKnown === true && f.clockRunning === true && f.resolved === true &&
      Number.isFinite(f.amount) && f.amount > 0 && f.amount <= 1 &&
      Number.isSafeInteger(f.generation) && f.generation >= 0 && Number.isFinite(f.seconds)
    // A winning external owner is NEVER cleared. A stock rainy weather with
    // the correct module is a control, including when drop contrast is poor.
    if (claim && (claim.version !== f.owner || claim.generation !== f.generation)) {
      claim = undefined
      return {op:'yield'}
    }
    if (!valid || f.stockActive !== false || (claim && f.seconds < last)) {
      if (!claim) return {op:'stock'}
      const expected = claim
      claim = undefined
      return {op:'fadeOutIfOwned',expected,seconds:3}
    }
    if (!claim && (f.owner !== null || !f.ticket)) return {op:'stock'}
    if (claim && f.seconds - last < 4) return {op:'hold'}
    const level = f.amount < 0.28 ? 0 : f.amount < 0.53 ? 1 : f.amount < 0.85 ? 2 : 3
    const target = claim ? claim.level+Math.sign(level-claim.level) : 0
    if (claim?.level === target) return {op:'hold'}
    claim = {generation:f.generation,version:claim?.version ?? f.ticket,level:target}
    last = f.seconds
    return {op:'blendIfOwnedOrFree',expected:f.owner,claim:{...claim},module:modules[target],seconds:3}
  }
}
module.exports = {precipitation,modules}
