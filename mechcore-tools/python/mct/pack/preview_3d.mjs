// mct pack preview work/player/units.html
// Standalone visual checkpoints in catalog order. Each #<unit_type> link
// exercises the player's own rig with repeatable example poses, without a
// recording, the installed game, a server or third-party JavaScript.
import {existsSync, mkdirSync, readFileSync, writeFileSync} from 'node:fs';
import {dirname, join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

function findDataRoot() {
  if (process.env.MECHCORE_DATA_ROOT) return resolve(process.env.MECHCORE_DATA_ROOT);
  for (const start of [process.cwd(), dirname(fileURLToPath(import.meta.url))]) {
    let cur = resolve(start);
    while (true) {
      if (existsSync(join(cur, 'GAME_VERSION'))) return cur;
      const parent = dirname(cur);
      if (parent === cur) break;
      cur = parent;
    }
  }
  throw new Error('Cannot locate GAME_VERSION; pass --data-root or set MECHCORE_DATA_ROOT');
}

const root = findDataRoot();
const read = path => readFileSync(join(root,path),'utf8');
const catalog = JSON.parse(read('packs/mechabellum/data/units.json'));
const models = Object.entries(catalog.units).map(([kind,u]) => ({
  kind, id:u.id, air:u.domain === 'air', travel:u.move_speed,
  direct:u.attack.path.type !== 'projectile',
  name:u.localization?.en ?? (kind === 'larva' ? 'Larva' : 'Spider Mine'),
  zh:u.localization?.zh ?? (kind === 'larva' ? '幼虫' : '蜘蛛雷'),
})).sort((a,b)=>a.id-b.id);
const files = ['sandworm-motion','sprites','scene3d','board3d','model-sizes','models3d',
  'models/01-12','models/13-24','models/worm','models/25-2002'];

function inspect(units) {
  const $ = id => document.getElementById(id);
  const canvas = $('stage'), ctx = canvas.getContext('2d');
  const v = {x:0,z:0,w:1,h:1,dpr:1,s:1};
  const cam = new Scene3D.Camera(v);
  const fail = () => { $('error').hidden=false; };
  let renderer;
  try { renderer=Scene3D.renderer(fail); }
  catch (e) { fail(); throw e; }
  const links = units.map(u => {
    if (Models3D.units.get(u.id)?.kind !== u.kind) throw new Error('Missing model '+u.id);
    const a=document.createElement('a');
    a.href='#'+u.id;
    a.textContent=String(u.id).padStart(2,'0');
    a.title=u.zh+' · '+u.name;
    a.setAttribute('aria-label',a.textContent+' '+a.title);
    $('index').append(a);
    return a;
  });
  let current, index, span, altitude, focus, zoom, mode='cycle', team=0;
  let t=0, running=!matchMedia('(prefers-reduced-motion: reduce)').matches;
  function fit() {
    cam.orbit(current.id===9 ? .63 : -.63,.54);
    zoom=1;
  }
  function change() {
    index=Math.max(0,units.findIndex(u => u.id===Number(location.hash.slice(1))));
    current=units[index];
    links.forEach((a,i)=>a.setAttribute('aria-current',String(i===index)));
    $('zh').textContent=current.zh;
    $('name').textContent=current.name;
    $('code').textContent='TYPE '+String(current.id).padStart(4,'0');
    $('number').textContent=String(index+1).padStart(2,'0')+' / '+units.length;
    $('domain').textContent=current.air?'空中':'地面';
    $('prev').href=links[(index+links.length-1)%links.length].hash;
    $('next').href=links[(index+1)%links.length].hash;
    const worm=current.id===23 || current.id===1001;
    $('special').hidden=!(worm || current.id===5 || current.id===32);
    $('special').textContent=worm?'潜行':current.id===32?'近战':'旋风';
    if (mode==='special' && $('special').hidden) mode='cycle';
    const {width,depth,height}=MODEL_SIZES_3D[current.kind];
    $('dimensions').textContent=[width,depth,height].map(n=>n.toFixed(2)).join(' × ')+' m';
    span=Math.max(width,depth,height);
    // Size once from the resting rig. Keep this frame of reference fixed
    // through recoil, stride, rotation and burrow transitions.
    const probe = new Scene3D.Rig();
    Models3D.draw(probe,current,Sprites.pose(),0,0,0,0,1,100);
    const bounds=probe.bounds();
    altitude=current.air ? Math.max(.32*span,.17*span-bounds.low) : 0;
    focus=(Math.max(0,bounds.low+altitude)+bounds.high+altitude)/2;
    span=Math.max(span,bounds.high-Math.max(-altitude,bounds.low),bounds.radius*1.28);
    links[index].scrollIntoView({block:'nearest',inline:'nearest'});
    fit();
    t=0;
    draw();
  }
  function pose() {
    const p=Sprites.pose();
    p.t=t;
    p.team=Sprites.TEAMS[team];
    const action=mode==='cycle' ? (t<2?'idle':t<4?'walk':'attack') : mode;
    const phase=t%2;
    if (action==='walk') {
      p.speed=current.travel;
      p.walk=t*p.speed;
      if (current.kind==='larva'||current.kind==='sandworm') p.underground=1;
    }
    if (action==='special') {
      if (current.id===5) p.spin=phase/2;
      else if (current.id===32) {
        p.mode='melee';
        if (t<1.5) p.modeBlend=t/1.5;
        else {
          p.modeBlend=1;
          const m=t-1.5;
          p.strikeIndex=Math.floor(m/1.125);
          p.strike=(m%1.125)/1.125;
        }
      }
      else if (t<1.5) p.burrow=t/1.5;
      else if (t<3) {p.underground=1;p.walk=(t-1.5)*current.travel;}
      else if (t<4.5) p.emerge=(t-3)/1.5;
    }
    if (action==='attack') {
      p.stance=1;
      p.attacking=true;
      p.turret=.22*Math.sin(Math.PI*phase);
      p.strikeIndex=p.fireIndex=Math.floor(t/2);
      if (current.direct) {
        p.strike=phase/2;
        p.strikeAir=p.strikeIndex===2;
        p.strikeReach=.22;
      } else {
        p.chargeIn=phase<.8 ? .8-phase : Infinity;
        p.fireAge=phase>=.8 ? phase-.8 : Infinity;
      }
    }
    return p;
  }
  function draw() {
    for (const b of document.querySelectorAll('[data-mode]')) b.setAttribute('aria-pressed',String(mode===b.dataset.mode));
    $('seek').value=t;
    $('time').textContent=t.toFixed(2)+' s';
    $('pause').textContent=running?'暂停':'播放';
    v.s=zoom*Math.min(v.w*.61,v.h*.56)/span;
    const center=(focus*cam.lift-v.h*.055/v.s)/cam.rise;
    v.x=-cam.s*center;
    v.z=cam.c*center;
    Board3D.backdrop(ctx,v);
    cam.plane(ctx,0,0);
    const r=span*.74;
    ctx.save();
    ctx.scale(r,r);
    const disc=(size,color)=>{
      ctx.fillStyle=color;
      ctx.beginPath();
      ctx.arc(0,0,size,0,Math.PI*2);
      ctx.fill();
    };
    disc(1.02,'#0a131e');
    disc(1,'#3a5163');
    disc(.996,'#192a38');
    disc(.955,'#243846');
    ctx.clip();
    ctx.lineWidth=.002;
    ctx.strokeStyle='#b2dfff1c';
    ctx.beginPath();
    for(let i=-10;i<=10;i++) {
      ctx.moveTo(i/10,-1);ctx.lineTo(i/10,1);
      ctx.moveTo(-1,i/10);ctx.lineTo(1,i/10);
    }
    ctx.stroke();
    for(let i=0;i<120;i++) {
      ctx.rotate(Math.PI/60);
      ctx.fillStyle=i%10?'#7690a3':Sprites.TEAMS[team].light;
      ctx.fillRect(-.002,.945,.004,i%10?-.014:-.055);
    }
    ctx.restore();
    const p=pose();
    Models3D.draw(renderer.rig,current,p,0,0,altitude,Math.PI,1,v.s);
    renderer.paint(ctx,cam);
  }
  function resize() {
    v.dpr=window.devicePixelRatio||1;
    v.w=canvas.clientWidth; v.h=canvas.clientHeight;
    canvas.width=Math.round(v.w*v.dpr);canvas.height=Math.round(v.h*v.dpr);
  }
  let drag;
  canvas.onpointerdown=e=>{canvas.setPointerCapture(e.pointerId);drag=[e.clientX,e.clientY];};
  canvas.onpointermove=e=>{
    if(!drag) return;
    cam.dragOrbit(e.clientX-drag[0],e.clientY-drag[1]);
    drag=[e.clientX,e.clientY];draw();
  };
  canvas.onlostpointercapture=()=>{drag=null;};
  canvas.onwheel=e=>{e.preventDefault();zoom=Math.min(3,Math.max(.35,zoom*Math.exp(-.001*e.deltaY)));draw();};
  $('fit').onclick=()=>{fit();draw();};
  $('team').onclick=()=>{team=1-team;$('team').textContent=team?'红方':'蓝方';draw();};
  $('pause').onclick=()=>{running=!running;draw();};
  $('seek').oninput=e=>{t=Number(e.target.value);running=false;draw();};
  for (const b of document.querySelectorAll('[data-mode]')) {
    b.onclick=()=>{mode=b.dataset.mode;t=0;running=true;draw();};
  }
  window.onkeydown=e=>{
    if(e.target.matches('input,button,a')||e.metaKey||e.altKey||e.ctrlKey) return;
    if(e.key==='ArrowRight') $('next').click();
    if(e.key==='ArrowLeft') $('prev').click();
    if(e.key===' ') { e.preventDefault();$('pause').click(); }
  };
  window.onhashchange=change;
  window.onresize=()=>{resize();draw();};
  resize();
  change();
  let then=performance.now();
  function tick(now) {
    if(running) {t=(t+Math.min(.1,(now-then)/1000))%6;draw();}
    then=now;
    requestAnimationFrame(tick);
  }
  requestAnimationFrame(tick);
}

const output=process.argv[2];
if(!output) throw new Error('Pass an output HTML file');
mkdirSync(dirname(output), {recursive:true});
writeFileSync(output,`<!doctype html>
<html lang="zh-CN"><meta charset="UTF-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Mechcore · 3D 模型检视</title>
<style>
*{box-sizing:border-box} body{margin:0;background:#101a26;color:#eaf4ff;font:14px system-ui,sans-serif}
body{display:grid;height:100dvh;grid-template-columns:296px 1fr}aside{padding:28px 24px;background:#101b28;border-right:1px solid #314456;overflow:auto}
main{position:relative;min-width:0;min-height:0}canvas{position:absolute;width:100%;height:100%;touch-action:none;cursor:grab}
canvas:active{cursor:grabbing}h1{font-size:23px;letter-spacing:.08em;margin:5px 0 26px}
small,#code,#number,#time{font:12px ui-monospace,monospace;letter-spacing:.1em;color:#86d6ff}
h2{font-size:36px;margin:14px 0 4px;font-weight:650}#name{font-size:20px;color:#aabece}
.dimensions{font-size:12px;color:#94aebf;margin:14px 0 0;line-height:1.8}
#dimensions{font:13px ui-monospace,monospace;color:#d7ebff}
p{color:#91a9bd;font-size:12px;line-height:1.8}#index{display:grid;grid-template-columns:repeat(5,1fr);gap:6px;margin:14px 0}
button,a{border:1px solid #33485d;border-radius:5px;background:#192a3c;color:inherit;cursor:pointer;padding:9px;font:inherit;text-decoration:none;text-align:center}
button:hover,a:hover{border-color:#83cdf6}
#index a{font:13px ui-monospace,monospace;padding:10px 0}
[aria-current=true],[aria-pressed=true]{background:#98deff;color:#07141e;border-color:#b3e9ff}
.row{display:flex;gap:7px;align-items:center;flex-wrap:wrap}.split{justify-content:space-between}
aside .row a{flex:1;font-size:13px}
#tools{position:absolute;top:23px;right:24px}#tools button{font-size:12px}
footer{position:absolute;bottom:22px;left:50%;transform:translateX(-50%);width:min(570px,93%);background:#0d1725d9;border:1px solid #344657;padding:12px 16px;border-radius:10px;font-size:13px}
footer button{padding:6px 14px}#seek{flex:1;min-width:80px;accent-color:#8ad6ff}
#pause{margin-left:auto}footer .row+.row{margin-top:10px}#error{position:absolute;top:40%;left:20%;color:#ffc050}
@media(max-width:750px){body{display:flex;flex-direction:column}aside{padding:12px;flex:none}h1,aside p,aside>small,#name{display:none}h2{font-size:21px;margin:8px 0}#index{display:flex;overflow:auto;margin:6px 0}#index a{min-width:46px}
aside .row a{padding:4px}main{flex:1}#tools{top:8px;right:8px}footer{bottom:8px;padding:8px}footer button{padding:6px}}
</style>
<aside>
<small>MECHCORE　/　3D</small><h1>模型检视</h1>
<div class="row split"><span id="code"></span><span id="domain"></span></div>
<h2 id="zh"></h2><div id="name"></div>
<div class="dimensions">待机宽 × 深 × 高<br><span id="dimensions"></span></div>
<p>按单位类型编号选择模型</p>
<nav id="index" aria-label="单位编号"></nav>
<div class="row split"><a id="prev">← 上一个</a><span id="number"></span><a id="next">下一个 →</a></div>
<p>向右拖动旋转，向下拖动俯看，滚轮缩放。<br>动作使用示例姿态，可拖动进度逐帧查看。</p>
</aside>
<main>
<canvas id="stage"></canvas>
<div id="tools" class="row"><button id="team" title="切换阵营">蓝方</button><button id="fit">重置镜头</button></div>
<p id="error" hidden>此预览需要 WebGL 2</p>
<footer>
<div class="row"><button data-mode="cycle">循环</button><button data-mode="idle">待机</button>
<button data-mode="walk">移动</button><button data-mode="attack">攻击</button>
<button data-mode="special" id="special"></button><button id="pause">暂停</button></div>
<div class="row"><input id="seek" aria-label="动作进度" type="range" min="0" max="6" step=".001"><output id="time"></output></div>
</footer>
</main>
<script>
${files.map(name=>read('apps/mechbench/web/public/player/'+name+'.js')).join('\n')}
(${inspect})(${JSON.stringify(models).replaceAll('<','\\u003c')});
</script></html>`);
console.log(models.length+' model checkpoints written to '+output);
