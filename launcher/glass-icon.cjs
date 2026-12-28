// Build the Windows icon from the launcher's still-glass renderer. Run with Node 24.
const fs = require('node:fs'), z = require('node:zlib'), ts = require('typescript')
const source = fs.readFileSync(__dirname + '/src/glass.ts', 'utf8')
const geometry = source.slice(source.indexOf('const TURN ='),source.indexOf('const INK ='))
const rng = Object.create(Math)
let seed = 740
rng.random = () => ((seed = (Math.imul(seed,1664525)+1013904223)>>>0)/4294967296)
const {dots, stands, bowl} = new Function('Math',ts.transpile(geometry.replaceAll('export ',''),{target:ts.ScriptTarget.ES2022}) + '\nreturn {dots,stands,bowl}')(rng)
const points = dots()
const out = __dirname+'/src-tauri/icons/'
function render(size) {
  const pixels = new Float32Array(size*size*4), thin = Math.min(1,32/size), level=.81, safe=.72
  const wide= .715 + thin*.105
  const X = x => (.5+x*wide)*size, Y = y => (.635-.545*y)*size
  const ice=[155,227,255], snow=[235,250,255], blue=[61,172,255], foam=[162,241,255]
  for(let y=0;y<size;y++)for(let x=0;x<size;x++){
    const u=(x+.5)/size-.5,v=(y+.5)/size-.5
    const edge=.225-Math.hypot(Math.max(0,Math.abs(u)-.275),Math.max(0,Math.abs(v)-.275))
    const rim=Math.max(0,1-Math.abs(edge*size-.55)/(.6+size*.005))
    const glow=Math.exp(-9*u*u-5*(v+.12)**2)
    pixels.set([4+11*glow+rim*32,12+24*glow+rim*51,20+39*glow+rim*65,255*Math.min(1,Math.max(0,edge*size+.5))],(y*size+x)*4)
  }
  function dot(x,y,r,c,a) {
    for(let j=Math.max(0,Math.floor(y-r));j<Math.min(size,y+r);j++)
    for(let i=Math.max(0,Math.floor(x-r));i<Math.min(size,x+r);i++){
      const opacity=a*Math.max(0,1-((i+.5-x)**2+(j+.5-y)**2)/(r*r))**2
      const k=(j*size+i)*4
      for(let channel=0;channel<3;channel++)pixels[k+channel]+=c[channel]*opacity
    }
  }
  const r=Math.max(1.18,size*.0054), scale=(size/256)**2*(1.74/r)**2
  for(const [k,s,q,o,h,b] of points) {
    const p=stands(k,s,q,o,level,safe)
    if (!p) continue
    const [radius,height,alpha,wine=0]=p
    const x=X(Math.cos(q)*radius), y=Y(height-Math.sin(q)*radius*.17)
    const hue = wine>safe||k===3||k===4 ? foam : k===7||k===8||k===9 ? snow : k===1||k===2 ? blue : b>.7 ? snow:ice
    const strength=[.4,.204,.09,.045,.16,0,0,.212,.46,.095,.086][k]
    const energy=scale*strength*alpha*(1+thin*.12)*(k===1||k===2 ? .40+2.4*b**7:1)
    dot(x,y,r,hue,wine>safe?energy*1.7:energy)
    if(b<.15)dot(x,y,r*4,hue,.085*energy)
  }
  // Keep the silhouette visible when individual particles are smaller than one pixel.
  const n=size*3
  function line(x,y,c,alpha) {dot(x,y,r*1.05,c,alpha/r)}
  for(let i=0;i<n;i++){
    const s=i/n,t=s*2*Math.PI, h=-.1+1.1*s
    for(const d of [-1,1])line(X(d*bowl(s)),Y(h),ice,.26+.18*thin)
    for(const [height,radius,color] of [[1,bowl(1),snow],[safe,bowl(safe),ice],[-.52,.272,ice]]){
      line(X(radius*Math.cos(t)),Y((height<0?height:-.1+1.1*height)-Math.sin(t)*radius*.17),color,.26+.22*thin)
    }
    line(X(0),Y(-.49+s*.398),ice,.02+.08*thin)
  }
  for(let i=0;i<(size<40?4:45);i++){
    const h=.1+.565*rng.random(),x=X(bowl(h)*(.72*rng.random()-.36)*2),y=Y(-.1+1.1*h)
    dot(x,y,r*(.8+1.3*rng.random()),snow,.9)
  }
  const rows=Buffer.alloc(size*(1+4*size))
  for(let i=0;i<pixels.length;i++)rows[1+Math.floor(i/(size*4))+i]=Math.min(255,Math.round(pixels[i]))
  function int(x){const b=Buffer.alloc(4);b.writeUInt32BE(x);return b}
  function chunk(name,data){const body=Buffer.concat([Buffer.from(name),data]);return Buffer.concat([int(data.length),body,int(z.crc32(body))])}
  return Buffer.concat([Buffer.from('89504e470d0a1a0a','hex'),chunk('IHDR',Buffer.concat([int(size),int(size),Buffer.from([8,6,0,0,0])])),chunk('IDAT',z.deflateSync(rows,{level:9})),chunk('IEND',Buffer.alloc(0))])
}
const sizes=[16,20,24,32,40,48,64,96,128,160,192,256], header=Buffer.alloc(6+16*sizes.length)
header.writeUInt16LE(1,2); header.writeUInt16LE(sizes.length,4)
let offset=header.length
const icons = sizes.map((size,k)=>{
  const png=render(size),at=6+16*k
  header[at]=header[at+1]=size%256
  header.writeUInt16LE(1,at+4);header.writeUInt16LE(32,at+6)
  header.writeUInt32LE(png.length,at+8);header.writeUInt32LE(offset,at+12)
  offset+=png.length
  return png
})
fs.writeFileSync(out+'icon.ico',Buffer.concat([header,...icons]))
fs.writeFileSync(out+'icon.png',icons.at(-1))
if (process.argv[2]) fs.writeFileSync(process.argv[2],render(1024))

