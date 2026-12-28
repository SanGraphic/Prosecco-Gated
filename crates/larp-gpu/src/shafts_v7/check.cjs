// Independent CPU reference for the design constraints. Does not run DXIL.
const assert = require('node:assert/strict')
const clamp = x => Math.max(0, Math.min(1, x))
function smooth(a,b,x) {
  const t = clamp((x-a)/(b-a))
  return t*t*(3-2*t)
}
function lift({sun=[.5,.5], uv=[.4,.5], day=1, valid=true, clear=0,
               depth=clear, sample=()=>1, aspect=16/9, samples=8}={}) {
  if (!valid || !sun.every(Number.isFinite) || !Number.isFinite(day) ||
      ![0,1].includes(clear) || depth !== clear ||
      !Number.isInteger(samples) || samples < 1 || samples > 16) return 0
  const [x,y]=sun, dx=x-uv[0], dy=y-uv[1]
  const fade=clamp(day)*smooth(0,.09,Math.min(x,y,1-x,1-y))
  const r=Math.hypot(dx*aspect,dy)
  let sum=0
  for(let i=0;i<samples;i++) {
    const t=(i+.5)*.44/samples
    sum+=(samples-i)*sample(uv[0]+dx*t,uv[1]+dy*t)
  }
  return .025*fade*(1-smooth(.04,.42,r))*sum/(samples*(samples+1)/2)
}
for (const opts of [{valid:false},{day:0},{sun:[NaN,.5]},{sun:[1.01,.5]},
                    {depth:.00001},{clear:1,depth:.99999},{clear:.5},
                    {sample:()=>0},{uv:[.1,.5]}]) assert.equal(lift(opts),0)
assert.ok(lift()>0)
assert.equal(lift({clear:1}),lift())
assert.equal(lift({day:.5}),lift()/2)
const near=lift({sample:x=>Number(x>.422)})
const far=lift({sample:x=>Number(x<.422)})
assert.ok(near>0 && near<far && far<lift())
for (const aspect of [4/3,16/9,21/9]) {
  for (let i=0;i<=1000;i++) {
    const x=lift({aspect,sun:[i/1000,.5],day:2})
    assert.ok(x>=0 && x<=.025000001)
  }
}
console.log('CPU reference passed: validity, depth conventions, daylight, radial occlusion, 3003 positions')

for (const samples of [1, 4, 8, 12, 16]) assert.equal(lift({samples}), lift())
for (const samples of [0, 1.5, 17, NaN]) assert.equal(lift({samples}), 0)
function blockIsSky(depth, width, height, x, y, stride, clear) {
  if (x + stride > width || y + stride > height) return false
  for (let dy=0; dy<stride; dy++) {
    for (let dx=0; dx<stride; dx++) {
      if (depth[(y+dy)*width+x+dx] !== clear) return false
    }
  }
  return true
}
for (const stride of [1, 2, 4]) {
  const depth = Array(25).fill(0)
  assert.ok(blockIsSky(depth, 5, 5, 0, 0, stride, 0))
  assert.equal(blockIsSky(depth, 5, 5, 4, 4, stride, 0), stride === 1)
  depth[(stride-1)*5+stride-1] = .5
  assert.ok(!blockIsSky(depth, 5, 5, 0, 0, stride, 0))
}
console.log('Independent sample counts and full-footprint foreground rejection passed')
