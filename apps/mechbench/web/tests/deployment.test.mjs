import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert/strict';

const source = (name) => readFileSync(new URL(`../public/player/${name}.js`, import.meta.url), 'utf8');
// Minimal synthetic NativeSkillIcons overlay fixture (one distinct cubic loop per skill kind).
const SYNTHETIC_SKILL_ICONS = `
const NativeSkillIcons = (() => {
  const KINDS = [
    'sticky_oil_bomb', 'incendiary_bomb', 'acid_blast', 'smoke_bomb', 'ion_blast',
    'missile_strike', 'heavy_missile_strike', 'nuke', 'orbital_javelin',
    'orbital_bombardment', 'lightning_storm',
    'underground_threat', 'rhino_assault', 'wasp_swarm', 'mobilize_battleship', 'vulcans_descent',
  ];
  return Object.fromEntries(KINDS.map((k, i) => {
    const d = 12 + i * 0.8;
    return [k, (c, color) => {
      c.save();
      c.fillStyle = color;
      c.beginPath();
      c.moveTo(0, -d);
      c.bezierCurveTo(d, -d, d, d, 0, d);
      c.bezierCurveTo(-d, d, -d, -d, 0, -d);
      c.closePath();
      c.fill();
      c.restore();
    }];
  }));
})();
`;
const { SkillPreview, OpeningView, SnapshotContext } = vm.runInNewContext(
  `${source('snapshot')}\n${SYNTHETIC_SKILL_ICONS}\n${source('deployment')}\n${source('opening')}\n({ SkillPreview, OpeningView, SnapshotContext });`, { Math });
const team = { rgb: '61,141,255' };
const release = (key = 'sticky_oil_bomb', extra = {}) => SkillPreview.prepare({
  key, geometry: 'line', team: 0, ordinal: 0, x0: -6000, z0: -4000, x1: 6000, z1: -4000,
  radius: 3000, start_ms: 3000, interval_ms: 200, count: 7, ...extra,
  ...(key === 'ion_blast' ? { radius: 2000, interval_ms: 300, count: 60, ...extra } : {}),
});
const circle = (key, extra = {}) => release(key, {
  geometry:'circle', x0:2000, z0:3000, x1:2000, z1:3000,
  radius:key==='nuke'?10000:key==='orbital_javelin'?3000:4000,
  start_ms:key==='nuke'?15000:3000, interval_ms:0, count:1, ...extra,
});
const scattered = (key, extra = {}) => circle(key, {
  radius:13000, interval_ms:key==='lightning_storm'?400:1000,
  count:key==='lightning_storm'?30:15, ...extra,
});

const beacon = (path, extra={}) => release('mobile_beacon', {
  geometry:'path', path, radius:4000, start_ms:0, interval_ms:0, count:1, ...extra,
});

test('beacon flow follows both ordered segments and persists without an icon or countdown', () => {
  const d=beacon([[0,0],[10000,0],[10000,-10000]]);
  assert.equal(d.routeLength,200);
  const marker = (frame,index) => frame[index].markers.find(p=>p.along>=0 && p.along<46);
  const a=marker(SkillPreview.flow(d,21,20),0), b=marker(SkillPreview.flow(d,25,20),0);
  assert.ok(b.x>a.x);
  const c=marker(SkillPreview.flow(d,21,20),1), e=marker(SkillPreview.flow(d,25,20),1);
  assert.ok(e.y>c.y);
  assert.equal(SkillPreview.state(d,2000,20).countdown,false);
  const draw=t=>{
    const c=new SnapshotContext();
    SkillPreview.draw(c,d,t,20,team);
    assert.equal(c.stack.length,0);
    return c.snapshot('beacon',400,300);
  };
  const initial=draw(21);
  assert.notEqual(initial,draw(31));
  assert.equal(initial,draw(21));
  assert.match(draw(2000),/<path/);
  assert.doesNotMatch(initial,/<image|NaN|Infinity|<ellipse|<circle/);
  // The path has no glyph in NativeSkillIcons; successful rendering must
  // take the path branch without relying on the icon-based release preview.
});

test('beacon legs have full endpoint circles and clip the paired chevron texture', () => {
  const d=beacon([[0,0],[10000,0],[10000,-10000]]);
  const c=new SnapshotContext(), arcs=[];
  const arc=c.arc.bind(c);
  c.arc=(x,y,r,a,b,...rest)=>{
    arcs.push({centre:Array.from(c.point(x,y)),r,span:b-a});
    arc(x,y,r,a,b,...rest);
  };
  SkillPreview.draw(c,d,21,20,team);
  assert.equal(arcs.length,6);
  assert.deepEqual(arcs.map(a=>a.centre),[[100,0],[0,0],[0,0],[100,100],[100,0],[100,100]]);
  for (const a of arcs) {
    assert.equal(a.r,40);
    assert.ok(Math.abs(a.span-Math.PI)<1e-9);
  }
  for (const [x,y] of [[0,0],[100,100]]) {
    const total=arcs.filter(a=>a.centre[0]===x && a.centre[1]===y).reduce((sum,a)=>sum+a.span,0);
    assert.ok(Math.abs(total-Math.PI*2)<1e-9);
  }
  for (const leg of SkillPreview.flow(d,21,20)) {
    for (let i=1;i<leg.markers.length;i++) {
      assert.ok(Math.abs(leg.markers[i].along-leg.markers[i-1].along-46)<1e-9);
    }
  }
  const svg=c.snapshot('beacon',400,300);
  assert.equal((svg.match(/<clipPath /g)||[]).length,2);
  assert.equal(c.stack.length,0);
  assert.doesNotMatch(svg,/NaN|Infinity|<image/);
});

test('beacon paths handle reverse, folded and coincident control points', () => {
  for (const path of [
    [[10000,0],[0,0],[0,10000]],
    [[0,0],[10000,0],[0,0]],
    [[0,0],[0,0],[0,10000]],
    [[0,0],[10000,0],[10000,0]],
    [[0,0],[0,0],[0,0]],
  ]) {
    const d=beacon(path);
    const c=new SnapshotContext();
    SkillPreview.draw(c,d,101,20,{rgb:'255,79,60'});
    const svg=c.snapshot('beacon',400,300);
    assert.doesNotMatch(svg,/NaN|Infinity/);
    if (d.routeLength) assert.match(svg,/rgb\(255,79,60\)/);
    else assert.equal(c.body.length,0);
    assert.equal(c.stack.length,0);
  }
  const backwards=beacon([[10000,0],[0,0],[0,10000]]);
  const marker=(tick,index)=>SkillPreview.flow(backwards,tick,20)[index].markers.find(p=>p.along>=0 && p.along<46);
  assert.ok(marker(25,0).x<marker(21,0).x);
  assert.ok(marker(25,1).y<marker(21,1).y);
});

test('beacon hides after every initially selected unit finishes or dies, including seeking', () => {
  const d=beacon([[0,0],[10000,0],[10000,-10000]]);
  const unit=(id,X,Z,extra={})=>({id,team:0,from:1,to:X.length,n:X.length,
    radius:2,X,Z,L:X.map(()=>100),...extra});
  // Preserve a 10m lateral offset: the final destination is (110,100).
  const finishes=unit(1,[10,110,110,110],[0,0,-60,-100]);
  // This unit dies before reaching either waypoint.
  const dies=unit(2,[0,0,0,0,0],[0,0,0,0,0],{death:{tick:5}});
  const later=unit(3,[0,0,0],[0,0,0],{from:2,to:4});
  const enemy=unit(4,[0,0,0],[0,0,0],{team:1});
  const outside=unit(5,[100,100,100],[0,0,0]);
  SkillPreview.bindPaths([d],[finishes,dies,later,enemy,outside]);
  assert.equal(d.endTick,5);
  const draw=t=>{
    const c=new SnapshotContext();
    SkillPreview.draw(c,d,t,20,team);
    return {body:c.body.length,svg:c.snapshot('beacon',400,300)};
  };
  assert.ok(draw(4).body>0);
  assert.equal(draw(5).body,0);
  assert.equal(draw(500).body,0);
  assert.equal(SkillPreview.state(d,5,20),null);
  assert.equal(draw(4).svg,draw(4).svg);
  assert.doesNotMatch(draw(4).svg,/223,244,255/);

  const completion=beacon([[0,0],[10000,0],[10000,-10000]]);
  SkillPreview.bindPaths([completion],[finishes]);
  assert.equal(completion.endTick,4);
  const empty=beacon([[0,0],[10000,0],[10000,-10000]]);
  SkillPreview.bindPaths([empty],[later,enemy,outside]);
  assert.equal(SkillPreview.state(empty,1,20),null);
});

test('beacon keeps unfinished units and assigns overlapping releases only once', () => {
  const path=[[0,0],[10000,0],[0,0]];
  const a=beacon(path), b=beacon(path);
  // Being at the final point initially does not mean the round trip is done.
  const u={id:1,team:0,from:1,to:3,n:3,radius:2,
    X:[0,0,0],Z:[0,0,0],L:[100,100,100]};
  SkillPreview.bindPaths([a,b],[u]);
  assert.equal(a.endTick,Infinity);
  assert.equal(b.endTick,1);
  assert.ok(SkillPreview.state(a,200,20));
  const dead=beacon(path);
  SkillPreview.bindPaths([dead],[{...u,L:[100,0,100]}]);
  assert.equal(dead.endTick,2); // Rebirth does not restore an old instruction.
});

test('buffs and shield airdrop clear their release preview without predicting targets or shields', () => {
  const pictures = new Set();
  for (const [kind, radius, start_ms] of [
    ['electromagnetic_impact',6000,2700], ['electromagnetic_blast',13000,2700],
    ['photon_emission',11000,600], ['shield_airdrop',7000,1000],
  ]) {
    const d = circle(kind, {radius,start_ms});
    const initial = () => {
      const c = new SnapshotContext();
      SkillPreview.draw(c,d,1,20,team);
      assert.equal(c.stack.length,0);
      return c.snapshot(kind,400,300);
    };
    const svg = initial();
    assert.match(svg, /<path/);
    assert.doesNotMatch(svg, /NaN|Infinity|<image|data:image/);
    assert.equal(SkillPreview.state(d,1+start_ms/100,20).progress,0.5);
    const ended = new SnapshotContext();
    SkillPreview.draw(ended,d,start_ms/50+2,20,team);
    SkillPreview.drawStrike(ended,d,start_ms/50+2,20,team);
    assert.equal(ended.body.length,0);
    assert.equal(SkillPreview.strike(d,60,20),null);
    assert.equal(SkillPreview.scatteredStrike(d,60,20),null);
    assert.equal(initial(),svg);
    // Compare only drawing, not the distinct document title.
    pictures.add(svg.replaceAll(kind,'skill'));
  }
  assert.equal(pictures.size,4);
});

test('the footprint follows world coordinates and its configured radius', () => {
  const short = release();
  const long = release('sticky_oil_bomb', { x0: -12000, x1: 12000 });
  assert.equal(short.x, 0); assert.equal(short.y, 40);
  assert.equal(short.length, 180); assert.equal(long.length, 300);
  assert.equal(short.r, long.r);
  const upright = release('acid_blast', { x0: 0, z0: 0, x1: 0, z1: 12000 });
  assert.equal(upright.y, -60);
  assert.equal(upright.angle, -Math.PI / 2);
});

test('countdown and whole-view cleanup follow configured times', () => {
  const d = release();
  assert.equal(SkillPreview.state(d, 1, 20).progress, 0);
  assert.equal(SkillPreview.state(d, 31, 20).progress, 0.5);
  assert.equal(SkillPreview.state(d, 61, 20).countdown, false);
  assert.ok(SkillPreview.state(d, 89, 20));
  assert.equal(SkillPreview.state(d, 90, 20), null);
  assert.equal(SkillPreview.state(d, 0, 20).countdown, true);
  assert.equal(SkillPreview.state(d, 0, 20).progress, 0);
  assert.equal(SkillPreview.state(d, -1, 20), null);
});

test('five glyphs draw distinct, repeatable SVG without bitmap assets', () => {
  const pictures = new Set();
  for (const kind of ['sticky_oil_bomb', 'incendiary_bomb', 'acid_blast', 'smoke_bomb', 'ion_blast']) {
    const d = release(kind);
    const draw = (tick) => {
      const c = new SnapshotContext();
      SkillPreview.draw(c, d, tick, 20, team);
      assert.equal(c.stack.length, 0);
      return c.snapshot('deployment', 400, 300);
    };
    const initial = draw(1);
    draw(50);
    assert.equal(draw(1), initial);
    assert.notEqual(draw(31), initial);
    assert.doesNotMatch(initial, /NaN|Infinity|<image|data:image/);
    pictures.add(initial);
    const ended = new SnapshotContext();
    SkillPreview.draw(ended, d, Math.ceil((d.start+d.interval*d.count)*20)+2, 20, team);
    assert.equal(ended.body.length, 0);
  }
  assert.equal(pictures.size, 5);
});

test('zero-length control segments stay finite and team tint is supplied by the page', () => {
  const d = release('smoke_bomb', { x0: 0, x1: 0 });
  const c = new SnapshotContext();
  SkillPreview.draw(c, d, 1, 20, { rgb: '255,79,60' });
  const svg = c.snapshot('red', 300, 300);
  assert.match(svg, /rgb\(255,79,60\)/);
  assert.doesNotMatch(svg, /NaN|Infinity/);
});

test('the rounded band spans the impact segment plus one terrain radius at either end', () => {
  const d = release();
  assert.equal(d.points.length, 7);
  assert.deepEqual(Array.from(d.points, p => p.x), [-60, -40, -20, 0, 20, 40, 60]);
  assert.equal(d.x-d.length/2, -90);
  assert.equal(d.x+d.length/2, 90);
  assert.equal(d.y-d.r, 10);
  assert.equal(d.y+d.r, 70);
  const reverse = release('sticky_oil_bomb', { x0: 6000, x1: -6000 });
  assert.equal(reverse.length, d.length);
});

test('contour reflection follows forward, reversed and diagonal release order', () => {
  for (const [extra, dx, dy] of [
    [{}, 1, 0],
    [{ x0: 6000, x1: -6000 }, -1, 0],
    [{ x0: 0, z0: 0, x1: 6000, z1: 6000 }, 1, -1],
  ]) {
    const c = new SnapshotContext();
    const gradients = [];
    const linear = c.createLinearGradient.bind(c);
    c.createLinearGradient = (...v) => {
      gradients.push([...c.point(v[0],v[1]),...c.point(v[2],v[3])]);
      return linear(...v);
    };
    const d = release('sticky_oil_bomb', extra);
    SkillPreview.draw(c, d, 10, 20, team);
    SkillPreview.draw(c, d, 20, 20, team);
    const centre = g => [(g[0]+g[2])/2, (g[1]+g[3])/2];
    const a = centre(gradients[0]), b = centre(gradients[1]);
    const sign = v => Math.abs(v) < 1e-9 ? 0 : Math.sign(v);
    assert.equal(sign(b[0]-a[0]), dx);
    assert.equal(sign(b[1]-a[1]), dy);
  }
});

test('the Ion forecast follows its configured cadence and clears its final residual', () => {
  const d = release('ion_blast');
  assert.equal(SkillPreview.strike(d,60,20), null);
  const first = SkillPreview.strike(d,61,20);
  assert.equal(first.cursor.x,-60);
  assert.equal(first.flashes[0].age,0);
  const next = SkillPreview.strike(d,67,20);
  assert.ok(Math.abs(next.flashes[0].x-(-60+120/59))<1e-9);
  assert.ok(next.flashes[0].age<1e-9);
  const between = SkillPreview.strike(d,70,20);
  assert.ok(between.cursor.x>next.cursor.x);
  assert.ok(between.cursor.x<d.points[2].x);
  const last = SkillPreview.strike(d,415,20);
  assert.ok(Math.abs(last.cursor.x-60)<1e-9);
  assert.ok(SkillPreview.strike(d,420,20).fade<1);
  assert.equal(SkillPreview.strike(d,427,20),null);
  assert.equal(SkillPreview.strike(release(),70,20),null);
});

test('Ion cursor and flashes preserve reverse direction and seek deterministically', () => {
  const d = release('ion_blast',{ x0:6000,x1:-6000 });
  const first = SkillPreview.strike(d,61,20);
  const next = SkillPreview.strike(d,67,20);
  assert.ok(next.cursor.x<first.cursor.x);
  const draw = tick => {
    const c = new SnapshotContext();
    SkillPreview.draw(c,d,tick,20,team);
    SkillPreview.drawStrike(c,d,tick,20,team);
    assert.equal(c.stack.length,0);
    return c.snapshot('Ion forecast',400,300);
  };
  const early = draw(67);
  assert.notEqual(draw(70),early);
  draw(350);
  assert.equal(draw(67),early);
  assert.doesNotMatch(early,/NaN|Infinity|<image|data:image/);
  const ended = new SnapshotContext();
  SkillPreview.drawStrike(ended,d,427,20,team);
  assert.equal(ended.body.length,0);
});

test('coincident Ion endpoints retain a finite circular forecast', () => {
  const d = release('ion_blast',{ x0:0,z0:0,x1:0,z1:0 });
  const s = SkillPreview.strike(d,100,20);
  assert.equal(s.cursor.x,0); assert.equal(s.cursor.y,0);
  const c = new SnapshotContext();
  SkillPreview.drawStrike(c,d,100,20,{rgb:'255,79,60'},2);
  const svg = c.snapshot('stationary Ion',300,300);
  assert.match(svg,/rgb\(255,79,60\)/);
  assert.doesNotMatch(svg,/NaN|Infinity/);
});

test('single impacts use native vector icons inside circles at their configured world radius', () => {
  const icons = new Set();
  for (const kind of ['missile_strike','heavy_missile_strike','nuke','orbital_javelin']) {
    const d = circle(kind);
    assert.equal(d.x,20); assert.equal(d.y,-30);
    const draw = tick => {
      const c = new SnapshotContext();
      SkillPreview.draw(c,d,tick,20,team);
      assert.equal(c.stack.length,0);
      return c.snapshot('single-impact',400,300);
    };
    const initial = draw(1);
    assert.match(initial,new RegExp(`A${d.r} ${d.r}`));
    assert.match(initial,/C/);
    assert.doesNotMatch(initial,/NaN|Infinity|<image|data:image/);
    draw(21); assert.equal(draw(1),initial);
    icons.add(initial);
    assert.equal(SkillPreview.strike(d,100,20),null);
  }
  assert.equal(icons.size,4);
});

test('Nuke retains its longer countdown while the three-second impact previews clear', () => {
  const missile=circle('missile_strike'), nuke=circle('nuke');
  assert.equal(SkillPreview.state(missile,62,20),null);
  assert.ok(SkillPreview.state(nuke,62,20).countdown);
  assert.ok(Math.abs(SkillPreview.state(nuke,151,20).progress-0.5)<1e-9);
  assert.equal(SkillPreview.state(nuke,302,20),null);
  const c=new SnapshotContext();
  SkillPreview.draw(c,nuke,302,20,team);
  assert.equal(c.body.length,0);
});

test('summon symbols preview the native appearance delay and fade as units arrive',()=>{
  const icons=new Set();
  for(const kind of ['underground_threat','rhino_assault','wasp_swarm','mobilize_battleship','vulcans_descent']){
    const d=circle(kind,{radius:2500,start_ms:2300});
    assert.equal(SkillPreview.state(d,21,20).countdown,true);
    assert.equal(SkillPreview.state(d,48,20).countdown,false);
    assert.ok(SkillPreview.state(d,48,20).opacity<1);
    assert.equal(SkillPreview.state(d,52,20),null);
    const c=new SnapshotContext();
    SkillPreview.draw(c,d,21,20,team);
    const svg=c.snapshot('summon',400,300);
    assert.match(svg,/C/);
    assert.doesNotMatch(svg,/NaN|Infinity|<image|data:image/);
    icons.add(svg);
  }
  assert.equal(icons.size,5);
});

test('single-impact contour highlights stay aligned with their countdown arcs', () => {
  for (const kind of ['missile_strike','heavy_missile_strike','nuke','orbital_javelin']) {
    const d=circle(kind);
    for (const progress of [0,0.25,0.5,0.9]) {
      const c=new SnapshotContext(), arcs=[], arc=c.arc.bind(c);
      c.arc=(...args)=>{ arcs.push(args); return arc(...args); };
      SkillPreview.draw(c,d,1+progress*d.start*20,20,team);
      const reflection=arcs.find(a=>a[2]===d.r && Math.abs(a[4]-a[3]-0.3)<1e-9);
      const countdown=arcs.find(a=>a[2]<d.r && a[4]===Math.PI*1.5);
      assert.ok(reflection && countdown);
      assert.ok(Math.abs(reflection[4]-countdown[3])<1e-9);
    }
  }
});

test('large circles add an outer rail without moving their actual range contour', () => {
  for (const radius of [9900,10000,10100]) {
    const d=circle('nuke',{radius}), c=new SnapshotContext(), arcs=[], arc=c.arc.bind(c);
    c.arc=(...args)=>{ arcs.push(args); return arc(...args); };
    SkillPreview.draw(c,d,21,20,team);
    assert.ok(arcs.some(a=>a[2]===d.r && a[3]===0 && a[4]===Math.PI*2));
    assert.equal(arcs.filter(a=>a[2]>d.r).length,radius>=10000?4:0);
  }
});

test('all deployment glyphs and their rings scale in proportion to battlefield zoom', () => {
  const previews=[
    ...['sticky_oil_bomb','incendiary_bomb','acid_blast','smoke_bomb','ion_blast'].map(k=>release(k)),
    ...['missile_strike','heavy_missile_strike','nuke','orbital_javelin'].map(k=>circle(k)),
    ...['orbital_bombardment','lightning_storm'].map(k=>scattered(k)),
  ];
  for (const d of previews) {
    const measure=zoom=>{
      const c=new SnapshotContext(), boxes=[];
      let ringWeight;
      const fill=c.fill.bind(c), stroke=c.stroke.bind(c);
      c.fill=(...args)=>{
        if (c.fillStyle===`rgba(${team.rgb},0.92)`) boxes.push(c.pathBox.slice());
        return fill(...args);
      };
      c.stroke=(...args)=>{
        if (c.strokeStyle===`rgba(${team.rgb},0.35)`) ringWeight=c.lineWidth*c.scaleOf();
        return stroke(...args);
      };
      c.scale(zoom,zoom);
      SkillPreview.draw(c,d,21,20,team,zoom);
      assert.ok(boxes.length>0);
      return [Math.max(...boxes.map(b=>b[2]))-Math.min(...boxes.map(b=>b[0])),
        Math.max(...boxes.map(b=>b[3]))-Math.min(...boxes.map(b=>b[1])),ringWeight];
    };
    const a=measure(1), b=measure(2);
    for (let i=0;i<a.length;i++) assert.ok(Math.abs(b[i]-2*a[i])<1e-9,d.key);
  }
});

test('random strike previews fade with their first effect and never expose fabricated impact points', () => {
  const icons=new Set();
  for (const kind of ['orbital_bombardment','lightning_storm']) {
    const d=scattered(kind);
    assert.equal(d.r,130);
    assert.equal(d.points.length,1);
    assert.equal(d.points[0].x,d.x);
    assert.equal(d.points[0].y,d.y);
    assert.equal(SkillPreview.state(d,31,20).progress,0.5);
    assert.equal(SkillPreview.state(d,61,20).opacity,1);
    assert.ok(Math.abs(SkillPreview.state(d,63,20).opacity-0.6)<1e-9);
    assert.equal(SkillPreview.state(d,66,20),null);
    assert.equal(SkillPreview.state(d,100,20),null);
    const draw=tick=>{
      const c=new SnapshotContext();
      SkillPreview.draw(c,d,tick,20,team);
      assert.equal(c.stack.length,0);
      return c.snapshot('random-strike',500,400);
    };
    const before=draw(31);
    assert.match(before,/A130 130/);
    assert.doesNotMatch(before,/NaN|Infinity|<image|data:image/);
    assert.notEqual(draw(63),before);
    draw(100);
    assert.equal(draw(31),before);
    icons.add(before);
    const ended=new SnapshotContext();
    SkillPreview.draw(ended,d,66,20,team);
    assert.equal(ended.body.length,0);
    assert.equal(SkillPreview.strike(d,100,20),null);
  }
  assert.equal(icons.size,2);
});

test('recorded battle_skill_resolved events drive random strike impacts and skip shield-intercepted ground blasts', () => {
  const images=new Set();
  for (const kind of ['orbital_bombardment','lightning_storm']) {
    const d=scattered(kind,{trigger_tick:63,skill_id:1});
    SkillPreview.bindResolved([d],[
      {kind:'battle_skill_resolved',tick:63,ordinal:0,skill_id:1,team:0,layout_ordinal:0,sub_index:0,x:0,y:0,z:5000,radius:3000},
      {kind:'battle_skill_resolved',tick:82,ordinal:0,skill_id:1,team:0,layout_ordinal:0,sub_index:1,x:3000,y:1500,z:1000,radius:3000,interrupted_by:{kind:'shield',id:99}},
      {kind:'battle_skill_resolved',tick:83,ordinal:0,skill_id:1,team:0,layout_ordinal:0,sub_index:2,x:7000,y:0,z:-4000,radius:3000},
    ]);
    assert.equal(SkillPreview.scatteredStrike(d,62,20),null);
    assert.equal(SkillPreview.state(d,62,20).countdown,true);
    assert.equal(SkillPreview.state(d,63,20).countdown,false);
    const first=SkillPreview.scatteredStrike(d,63,20);
    assert.equal(first.radius,30);
    assert.equal(first.flashes.length,1);
    assert.equal(first.flashes[0].x,0);
    assert.equal(first.flashes[0].y,-50);
    assert.equal(first.flashes[0].age,0);
    // Sub-effect 1 was intercepted by a shield at tick 82 and must not draw a ground blast.
    assert.equal(SkillPreview.scatteredStrike(d,82,20),null);
    const next=SkillPreview.scatteredStrike(d,83,20);
    assert.equal(next.flashes[0].x,70);
    assert.equal(next.flashes[0].y,40);
    const draw=tick=>{
      const c=new SnapshotContext();
      SkillPreview.drawStrike(c,d,tick,20,team);
      assert.equal(c.stack.length,0);
      return c.snapshot('recorded strike',500,400);
    };
    const initial=draw(63);
    assert.match(initial,/A30 30/);
    assert.doesNotMatch(initial,/NaN|Infinity|<image|data:image/);
    assert.notEqual(draw(83),initial);
    draw(100);
    assert.equal(draw(63),initial);
    images.add(initial);
    const ended=new SnapshotContext();
    SkillPreview.drawStrike(ended,d,100,20,team);
    assert.equal(ended.body.length,0);
  }
  assert.equal(images.size,2);
});

test('opening S(0) renders green new frames, yellow moved frames and arrows, upgrade badges, tech strips, deployment skills, and translucent recovered ghosts', () => {
  const data = {
    rosters: [
      [
        {
          kind: 'marksman', count: 1, investment_supply: 300,
          techs: [
            { key: 'range_enhancement', active: true, activated_this_round: false },
            { key: 'double_shot', active: true, activated_this_round: true },
            { key: 'electromagnetic_shot', active: false, activated_this_round: false },
          ],
        },
        {
          kind: 'crawler', count: 1, investment_supply: 200,
          techs: [{ key: 'mechanical_rage', active: true, activated_this_round: false }],
        },
      ],
      [
        {
          kind: 'fang', count: 1, investment_supply: 100,
          techs: [{ key: 'ignite', active: true, activated_this_round: true }],
        },
      ],
    ],
    opening: {
      sides: [{ opening_supply: 500 }, { opening_supply: 400 }],
      formations: [
        {
          team: 0, placement_index: 0, formation_id: 10, kind: 'marksman', origin: 'bought',
          stance: { x: 0, z: -3000, width: 2000, depth: 2000, facing: 0, level: 2 },
          level_before: 1,
          applied_skills: [{ skill_key: 'intensive_training', kind: 'intensive_training' }],
        },
        {
          team: 0, placement_index: 1, formation_id: 11, kind: 'crawler', origin: 'legacy',
          stance: { x: 2000, z: -1500, width: 5000, depth: 2000, facing: 0, level: 1 },
          moved_from: { x: -4000, z: -2000, width: 5000, depth: 2000, facing: 0, level: 1 },
          applied_skills: [{ skill_key: 'redeployment', kind: 'redeployment' }],
        },
        {
          team: 0, placement_index: 2, kind: 'rhino', origin: 'legacy',
          stance: { x: 9000, z: -3000, width: 3000, depth: 3000, facing: 0, level: 1 },
          recovered: true,
          applied_skills: [{ skill_key: 'field_recovery', kind: 'field_recovery' }],
        },
        {
          team: 1, placement_index: 0, formation_id: 20, kind: 'fang', origin: 'legacy',
          stance: { x: 6000, z: 2000, width: 5000, depth: 2000, facing: 1800, level: 1 },
        },
      ],
      recovered_constructions: [
        {
          team: 0, index: 0, kind: 'defensive_wall', x: 0, z: -4000, width: 6000, depth: 1000,
          facing: 0, segment_offsets: [-2400, -1200, 0, 1200, 2400], skill_key: 'field_recovery',
        },
      ],
      new_contraptions: [],
    },
  };
  const units = [
    { id: 1, team: 0, from: 0, formation: 10, kind: 'marksman', radius: 8, air: false, X: [0], Y: [0], Z: [-30], B: [0], R: [0] },
    { id: 2, team: 0, from: 0, formation: 11, kind: 'crawler', radius: 2, air: false, X: [20], Y: [0], Z: [-15], B: [0], R: [0] },
    { id: 3, team: 1, from: 0, formation: 20, kind: 'fang', radius: 2, air: false, X: [60], Y: [0], Z: [20], B: [1800], R: [1800] },
  ];
  const model = OpeningView.prepare(data, units);
  assert.equal(OpeningView.boundsOf(model, 10).x, 0);
  assert.equal(OpeningView.boundsOf(model, 11).w, 50);

  // S(0) (cursor = 0) draws green new frame, yellow moved frame & connector, upgrade badge, vector skill badges, and recovered ghosts.
  const c = new SnapshotContext();
  const ghostUnits = [];
  const ghostBuildings = [];
  const h = {
    place: () => c.setTransform(1, 0, 0, 1, 200, 200),
    sx: (x) => 200 + x,
    sy: (z) => 200 - z,
    scale: 1,
    ui: 1,
    teams: [{ rgb: '61,141,255', accent: '#60b8ff' }, { rgb: '255,79,60', accent: '#ff7060' }],
    unit: (f, m, level, alpha) => ghostUnits.push({ kind: m.m.kind, level, alpha }),
    building: (rc, x, z, alpha) => ghostBuildings.push({ kind: rc.kind, x, z, alpha }),
  };
  OpeningView.drawGround(c, model, 0, 20, h, true);
  OpeningView.drawGhosts(c, model, 0, h, false, true);
  OpeningView.drawGhosts(c, model, 0, h, true, true);
  OpeningView.drawFrames(c, model, 0, 20, h, true);
  OpeningView.drawOverlay(c, model, 0, 20, h, { enabled: true, vectorSkills: true });
  const svg0 = c.snapshot('opening-s0', 400, 400);
  assert.equal(c.stack.length, 0);
  assert.doesNotMatch(svg0, /NaN|Infinity|<image/);
  // Green dashed frame for bought marksman; yellow dashed frame for moved crawler; legacy unmoved fang has neither.
  assert.match(svg0, /stroke="rgb\(62,230,138\)"[^>]*stroke-dasharray="5 3.5"/);
  assert.match(svg0, /stroke="rgb\(255,210,77\)"[^>]*stroke-dasharray="5 3.5"/);
  assert.match(svg0, /↑ Lv\.2/);
  // Recovered rhino (1 member) and 5-segment defensive wall draw translucent ghosts strictly on S(0).
  assert.equal(ghostUnits.length, 1);
  assert.equal(ghostUnits[0].kind, 'rhino');
  assert.ok(ghostUnits[0].alpha > 0 && ghostUnits[0].alpha < 0.5);
  assert.equal(ghostBuildings.length, 5);
  assert.ok(ghostBuildings.every((b) => b.kind === 'defensive_wall' && b.alpha < 0.5));

  // DOM overlay descriptors distinguish prior-round techs from gold this-round techs, and include deployment skills.
  const dom0 = OpeningView.domOverlays(model, 0, 20, true);
  const marksmanTech = dom0.techs.find((t) => t.key === 't:0:0');
  assert.deepEqual(Array.from(marksmanTech.items, (x) => [x.key, x.isNew]), [
    ['range_enhancement', false],
    ['double_shot', true],
  ]);
  const fangTech = dom0.techs.find((t) => t.key === 't:1:0');
  assert.deepEqual(Array.from(fangTech.items, (x) => [x.key, x.isNew]), [['ignite', true]]);
  assert.equal(dom0.techs.find((t) => t.key === 't:0:2'), undefined, 'recovered formation emits no tech strip');
  assert.equal(dom0.skills.length, 4, '3 formation deployment skills + 1 recovered construction skill');

  // Once combat begins (tick >= 1), recovered ghosts disappear immediately and markers fade out cleanly by 2s.
  ghostUnits.length = 0;
  ghostBuildings.length = 0;
  OpeningView.drawGhosts(c, model, 1, h, false, true);
  assert.equal(ghostUnits.length, 0);
  assert.equal(ghostBuildings.length, 0);
  assert.equal(OpeningView.domOverlays(model, 1, 20, true).skills.length, 2, 'recovered formation & construction skill badges drop at tick 1');
  const faded = OpeningView.domOverlays(model, 40, 20, true);
  assert.equal(faded.techs.length, 0);
  assert.equal(faded.skills.length, 0);
});

test('combat battle skill paths and circles display at opening tick 0 (S(0))', () => {
  const path = beacon([[-10000, -20000], [5000, 0], [5000, 10000]]);
  path.endTick = 1; // even if no units matched during combat, S(0) still displays the placed route
  const pathState0 = SkillPreview.state(path, 0, 20);
  assert.ok(pathState0 && pathState0.opacity === 1);
  const nuke = circle('nuke');
  const nukeState0 = SkillPreview.state(nuke, 0, 20);
  assert.deepEqual({ ...nukeState0 }, { elapsed: 0, countdown: true, opacity: 1, progress: 0 });
});
