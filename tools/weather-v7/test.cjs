'use strict'
const assert = require('node:assert/strict')
const {plan,pool,playback} = require('./forecast.cjs')
const {precipitation,modules} = require('./rain.cjs')
const prefix = 'V7_WEATHER_POOL rank=2 slots='
const sky = '17:614a1f91:25,18:30fdaf5c:10'
const fog = '19:5974e8e5:7,20:d61bde01:3'
const rain = '21:54a69840:8,22:7d710bf6:6'
const thunder = '23:7c1c4a13:3'
const special = '24:320d0951:200,25:6515d1fa:100,26:00000000:40'
const fixture = rows => pool(prefix+rows)
const complete = fixture([sky,fog,rain,thunder,special].join(','))
for(const row of ['','17:bad:2','17:614a1f91:0','8:614a1f91:1','256:614a1f91:1',sky+','+sky]) {
  assert.throws(()=>fixture(row))
}
const counts = {morning:0,evening:0,rain:0,heavy:0,thunder:0,unchanged:0}
const free = {rank:2,storyMin:1,base:17,untilNext:230,enabled:true,exterior:true,freeRoam:true,
  clockRunning:true,mission:false,cutscene:false,held:false,preset:false,script:false,
  externalFx:false,loading:false,blending:false}
let sample
for(let day=0;day<10000;day++) {
  const event = plan(complete,day)
  assert.deepEqual(plan(complete,day),event)
  if (!event) {counts.unchanged++;continue}
  assert.ok(event.path.every(id => id >= 18 && id <= 23))
  if (event.strength < 1) {
    assert.ok(event.start >= 300 && event.start < 380 || event.start >= 1060 && event.start < 1140)
    assert.ok(event.strength >= 0.25 && event.strength <= 0.65)
    counts[event.start < 600 ? 'morning':'evening']++
  } else {
    counts[event.peak]++
    assert.deepEqual(event.path.slice(0,2),[18,21])
    assert.deepEqual(event.path.slice(-2),[21,18])
    sample ??= event
  }
}
assert.ok(Object.values(counts).every(n => n>0))
for (let day=0;day<1500;day++) {
  assert.equal(plan(fixture(sky+','+special),day),undefined)
  const dry=plan(fixture([sky,fog].join(',')),day)
  if (dry) assert.ok(['mist','fog'].includes(dry.peak))
  const noFog=plan(fixture([sky,rain,thunder].join(',')),day)
  if (noFog) assert.ok(['rain','heavy','thunder'].includes(noFog.peak))
}
const start = {...free,day:sample.day,minute:sample.start}
for(const bad of [{enabled:false},{mission:true},{exterior:false},{freeRoam:false},{clockRunning:false},
  {cutscene:true},{preset:true},{held:true},{externalFx:true},{script:true},{loading:true},
  {blending:true},{base:25},{day:99},{rank:4},{storyMin:4},{storyMin:undefined},{untilNext:70},{minute:NaN}]) {
  const play = playback(complete)
  assert.equal(play(sample,{...start,...bad}),undefined)
  assert.ok(play(sample,start))
  assert.equal(play(sample,{...start,minute:start.minute+1,...bad}),undefined)
  assert.equal(play(sample,start),undefined)
}
const play = playback(complete)
assert.equal(play(sample,{...start,minute:start.minute+4}),undefined)
for (let i=0;i<sample.duration;i++) {
  const r=play(sample,{...start,minute:start.minute+i})
  assert.ok(r.mix>=0 && r.mix<=1)
  if (!i) assert.deepEqual(r,{from:17,to:18,mix:0})
  if (i===sample.duration-1) assert.equal(r.to,17)
}
assert.equal(play(sample,{...start,minute:start.minute+sample.duration}),undefined)
const wet = {...free,raining:true,resolved:true,stockActive:false,amount:1,owner:null,ticket:'A',
  generation:42,shelterKnown:true,seconds:0}
for (const bad of [{script:true},{preset:true},{held:true},{mission:true},{cutscene:true},{exterior:false},
  {raining:false},{shelterKnown:false},{stockActive:true},{externalFx:true},{amount:NaN},{amount:0},
  {owner:'other'},{generation:undefined},{resolved:false},{loading:true},{enabled:false}]) {
  assert.equal(precipitation()({...wet,...bad}).op,'stock')
}
const drops=precipitation()
const own={...wet,owner:'A'}
assert.equal(drops(wet).module,modules[0])
assert.equal(drops({...own,seconds:2}).op,'hold')
for(let i=1;i<=3;i++) assert.equal(drops({...own,seconds:i*5}).module,modules[i])
assert.equal(drops({...own,seconds:16,owner:'game'}).op,'yield')
assert.equal(drops({...own,mission:true}).op,'stock')
assert.equal(drops(wet).claim.version,'A')
assert.equal(drops({...own,generation:43}).op,'yield')
drops(wet)
assert.equal(drops({...own,mission:true}).op,'fadeOutIfOwned')
assert.equal(drops({...own,mission:true}).op,'stock')
console.log(JSON.stringify({scope:'synthetic test calendar, no gameplay data',counts,ok:true}))
