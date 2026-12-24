// Original articulated miniatures. Keys are catalog type IDs, independent of
// the instance IDs used by replay events. Buildings have a separate namespace.
'use strict';

const Models3D = (() => {
  const units = new Map(), structures = new Map();
  const byName = new Map();
  function unit(id, kind, draw) {
    if (units.has(id) || byName.has(kind)) throw new Error('Duplicate model ' + kind);
    units.set(id, {kind,draw});
    byName.set(kind,id);
  }

  const FALLBACK_COLORS = {
    white: '#e6e9ee', pale: '#c3c9d1', mid: '#7f8691', steel: '#575e68',
    dark: '#363b43', darker: '#23272d', black: '#121418', line: '#0a0c0f',
    glass: '#9cc6e6', sand: '#b7a47a', caution: '#f2a640', gold: '#e8c23a',
    team: '#3d8dff', deep: '#1d4fa6', light: '#a6d2ff', glow: '#a6d2ff',
    ice: '#58edff', hot: '#ff9a2e',
  };

  function modelSizes() {
    return typeof MODEL_SIZES_3D !== 'undefined' ? MODEL_SIZES_3D : null;
  }

  function resolveUnit(object) {
    if (!object) return undefined;
    const id = object.unit_type ?? object.id;
    const byId = id != null ? units.get(id) : undefined;
    if (byId && (!object.kind || byId.kind === object.kind)) return byId;
    if (object.kind) {
      const mapped = byName.get(object.kind);
      if (mapped != null) return units.get(mapped);
    }
    return undefined;
  }

  // Compare each original rig to the measured resting pose once. Correct
  // its local axes before turning the body, then keep that size through
  // every animation and both levels of detail.
  let reference;
  function calibrate(model) {
    const dims = modelSizes()?.[model.kind];
    if (!dims || typeof Scene3D === 'undefined' || typeof Sprites === 'undefined') return null;
    const {width,depth,height,air} = dims;
    const rig = reference ??= new Scene3D.Rig();
    rig.clear();
    const p = Sprites.pose(), colors = Sprites.materials(model.kind,1,p.team);
    rig.start(p,colors,0,0,0,0,1,true);
    model.draw(rig,p,colors,{kind:model.kind,air});
    const b = rig.bounds();
    const spanX = b.maxX-b.minX, spanD = b.maxD-b.minD, spanH = b.high-(air ? b.low : 0);
    if (!(spanX > 0 && spanD > 0 && spanH > 0)) return null;
    return {x:width/spanX, d:depth/spanD, h:height/spanH};
  }

  function drawFallbackUnit(m, p, c, object, radius) {
    const r = Math.max(1.5, Number(radius) || 4);
    const stride = m.move ? Math.sin(p.walk * 0.65) * r * 0.08 : 0;
    const swing = p.strike >= 0 ? Math.sin(Math.min(1, p.strike) * Math.PI) * r * 0.28 : 0;
    const kick = m.kick * r * 0.25;
    if (object.air) {
      const bob = Math.sin(p.t * 3 + (p.walk || 0) * 0.25) * r * 0.08;
      m.keel(0, -swing * 0.4, r * 0.45 + bob, r * 1.4, r * 2.1, r * 0.65, c.white);
      m.box(0, r * 0.08, r * 0.4 + bob, r * 2.2, r * 0.55, r * 0.16, c.team);
      m.wedge(0, -r * 0.72 + kick - swing, r * 0.48 + bob, r * 0.55, r * 0.7, r * 0.34, c.pale);
      if (m.flash) m.ball(0, -r * 1.15, r * 0.48 + bob, r * 0.25, r * 0.6 * m.flash, r * 0.25, c.hot);
      return;
    }
    m.cyl(0, 0, r * 0.25 + Math.abs(stride) * 0.4, r * 1.9, r * 1.9, r * 0.5, c.dark);
    m.cyl(0, 0, r * 0.58 + stride * 0.3, r * 1.5, r * 1.5, r * 0.24, c.team);
    m.group(0, 0, r * 0.82 + Math.abs(stride) * 0.25, p.turret || 0, 0, 0, () => {
      m.box(0, 0, 0, r * 0.95, r * 1.05, r * 0.48, c.pale);
      m.wedge(0, -r * 0.62 + kick - swing, 0, r * 0.46, r * 0.72, r * 0.34, c.white);
      if (m.flash) m.ball(0, -r * 1.05, 0, r * 0.22, r * 0.55 * m.flash, r * 0.22, c.hot);
    });
  }

  function draw(m, object, p, x, z, height, yaw, scale, pixels, alpha=1, clip=null) {
    if (alpha <= 0 || scale <= 0) return;
    const {kind,level = 1,radius = 4} = object;
    const colors = typeof Sprites !== 'undefined' && typeof Sprites.materials === 'function'
      ? Sprites.materials(kind,level,p.team || Sprites.TEAMS[0])
      : FALLBACK_COLORS;
    const unit = resolveUnit(object);
    const size = modelSizes()?.[kind];
    const detail = pixels * scale * (size ? Math.max(size.width,size.depth,size.height) : radius*2) > 38;
    if (unit && unit.axes === undefined) unit.axes = calibrate(unit);
    m.start(p,colors,x,z,height,yaw,scale,detail,alpha,clip,unit?.axes ?? null);
    const model = unit?.draw ?? structures.get(kind);
    if (model) model(m,p,colors,object);
    else drawFallbackUnit(m,p,colors,object,radius);
  }

  // Available space is different on all four sides of an actual member.
  // A formation uses the tightest of these limits for every member. Sample
  // both meshes so switching detail with the wheel cannot cross an edge.
  function fit(rig, object, p, x, z, box) {
    rig.clear();
    for (const pixels of [0,100]) draw(rig,object,p,0,0,0,p.facing,1,pixels);
    const b=rig.bounds();
    const dx=x-box.x, dz=z-box.z;
    const w=box.w/2, d=box.d/2;
    // An off-board arrival may already be outside its destination at tick
    // one. No scale can fit its centre, so leave that member unconstrained.
    if (Math.abs(dx)>=w || Math.abs(dz)>=d) return 1;
    const limit=(room,reach)=>reach>0 ? (room-.0001)/reach : 1;
    return Math.min(1, limit(w-dx,b.maxX), limit(w+dx,-b.minX),
      limit(d+dz,b.maxD), limit(d-dz,-b.minD));
  }

  structures.set('research_center',(m,p,c)=>{
    m.box(0,0,2,22,20,4,c.steel);
    m.box(0,0,4.4,20,18,1,c.team);
    m.box(0,0,6.2,18,16,3,c.white);
    m.box(0,0,12,10,10,11,c.dark);
    for (const s of [-1,1]) {
      const x=s*3.1;
      m.box(x,0,20,4.8,12,23,c.deep);
      m.box(x,0,23,4.1,13,22,c.pale);
      m.wedge(x,0,23,4.6,13.4,4,c.team,0,Math.PI/2);
      m.box(x,-6.6,24,1.3,.5,14,c.ice);
      m.box(x,0,34,3.9,11,.6,c.dark);
      if (m.detail) for (let j=0;j<6;j++) m.box(x,-4+j*1.6,34.4,3.2,.55,.34,c.steel);
    }
    m.ball(-8,-3,9,5.6,5.6,7,c.light);
    m.cyl(0,0,30,1,1,9+Math.sin(p.t*2),c.ice);
  });
  structures.set('energy_tower',(m,p,c)=>{
    m.cyl(0,0,1.2,23,23,2.4,c.black);
    m.cyl(0,0,2.6,21,21,1.3,c.team);
    m.cone(0,0,7,20,20,8,c.steel);
    m.cyl(0,0,13,11,11,11,c.dark);
    m.cyl(0,0,18,9,9,2,c.gold);
    m.cyl(0,0,26,4,4,15,c.ice);
    for (let i=0; i<3; i++) {
      m.group(0,0,0,Math.PI*(2*i+1)/3,0,0,()=>{
        m.box(0,-8,7,5,4,11,c.white,0,-.25);
        m.cyl(0,-7,13,5,5,8,c.team);
        m.cyl(0,-7,16,5.6,5.6,2,c.pale);
        m.rod(0,-3,18,0,-3,34,1.3,c.steel);
        if (m.detail) for (const z of [6,7,8]) m.box(0,-10+(z-7)*.25,z,3.4,.6,.48,c.dark);
      });
    }
    m.cyl(0,0,34,9,9,2,c.steel);
    m.group(0,0,36,p.t*.6,0,0,()=>{
      for (let i=0;i<4;i++) m.group(0,0,0,i*Math.PI/2,0,0,()=>{
        m.wedge(0,4,0,3,6,2,c.team,0,.67);
      });
    });
    m.cone(0,0,37,5,5,5,c.white);
    m.ball(0,0,40,2.4,2.4,2.4,c.hot);
  });
  structures.set('defensive_wall',(m,p,c,b)=>{
    m.box(0,0,3,b.width,b.depth,6,c.steel);
    m.box(0,0,6,b.width*.94,b.depth*.8,4,c.pale);
    m.box(0,-.4,8,b.width*.8,b.depth*.24,.5,c.team);
    for (const s of [-1,1]) m.box(s*b.width*.34,0,4,1,b.depth,8,c.dark);
  });
  function turret(m,p,c,b) {
    const heavy = b.kind === 'anti_armor_turret';
    const r = heavy ? 10 : b.kind === 'interceptor' ? 4 : 7;
    m.cone(0,0,r*.2,2*r,2*r,r*.4,c.steel);
    m.cyl(0,0,r*.45,r*1.5,r*1.5,r*.18,c.team);
    m.group(0,0,r*.9,p.turret,0,0,()=>{
      m.box(0,0,0,r*1.25,r*1.4,r*.85,c.white);
      m.box(0,0,r*.45,r*.76,r,r*.22,c.team);
      for (const side of [-1,1]) {
        m.wedge(side*r*.53,0,r*.13,r*.48,r*1.52,r*.68,c.pale);
        m.box(side*r*.75,.15*r,.14*r,r*.11,r*.6,r*.36,c.deep);
        if (m.detail) for (let i=0;i<3;i++) m.box(side*r*.49,r*(.13+i*.17),r*.5,r*.25,r*.08,r*.1,c.dark);
      }
      for (const side of heavy ? [0] : [-1,1]) {
        const x = side*r*.33;
        m.box(x,0,0,r*.47,r*1.65,r*.62,c.dark);
        const d = r*(m.kick*.32-1.45), bore = r*(heavy ? .32 : .21);
        m.rod(x,0,0,x,d,0,bore,c.steel);
        m.rod(x,d+.18*r,0,x,d-.09*r,0,bore*1.3,c.black);
        if (m.flash) m.ball(x,d-.15*r,0,bore,bore*4*m.flash,bore,c.hot);
      }
    });
  }
  for (const kind of ['rapid_fire_turret','anti_armor_turret','interceptor']) structures.set(kind,turret);
  return {units,unit,resolve:resolveUnit,draw,fit};
})();
