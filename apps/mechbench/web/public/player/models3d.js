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
    if (object.kind) {
      const mapped = byName.get(object.kind);
      if (mapped != null) return units.get(mapped);
    }
    const byId = object.id != null ? units.get(object.id) : undefined;
    if (byId && (!object.kind || byId.kind === object.kind)) return byId;
    return undefined;
  }

  // Compare each original rig to the measured resting pose once. Enforce
  // isotropic scaling (within ±1% rounding trim) so rotating turrets, wheels,
  // and saws never suffer affine shear, and keep that size through every
  // animation and both levels of detail.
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
    const sx = width/spanX, sd = depth/spanD, sh = height/spanH;
    const base = (sx + sd + sh) / 3;
    const clamp = (v) => Math.max(base * 0.99, Math.min(base * 1.01, v));
    return {x:clamp(sx), d:clamp(sd), h:clamp(sh)};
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
    const w = b.width || 30, d = b.depth || 10;
    // Armored plinth, sloped glacis breastwork, reinforced buttress piers & team crest.
    m.box(0,0,1.2,w,d,2.4,c.dark);
    m.wedge(0,0,4.1,w*.96,d*.92,3.8,c.steel);
    m.box(0,0,6.6,w*.9,d*.62,2.2,c.pale);
    m.wedge(0,-d*.14,7.9,w*.84,d*.36,1.1,c.white,0,.18);
    m.box(0,-d*.18,8.1,w*.78,d*.22,.55,c.team);
    for (const s of [-1,1]) {
      m.box(s*w*.34,0,4.4,Math.max(1.4,w*.06),d*.96,8.8,c.dark);
      m.wedge(s*w*.34,-d*.08,8.7,Math.max(1.6,w*.07),d*.7,1.4,c.steel);
      if (m.detail) {
        m.box(s*w*.46,0,3.2,Math.max(1,w*.045),d*.88,6.4,c.steel);
        m.box(s*w*.17,-d*.36,4.2,w*.12,.6,1.2,c.deep);
        m.box(s*w*.17,-d*.39,4.2,w*.07,.16,.45,c.glow);
      }
    }
  });
  function turret(m,p,c,b) {
    const heavy = b.kind === 'anti_armor_turret';
    const r = heavy ? 12 : 7;
    m.cone(0,0,r*.22,2*r,2*r,r*.44,c.steel);
    m.cyl(0,0,r*.5,r*1.58,r*1.58,r*.18,c.team);
    m.group(0,0,r*.92,p.turret,0,0,()=>{
      if (heavy) {
        // Heavy armored anti-armor casemate turret with single long rail-cannon (tip -15.2m).
        m.box(0,.5,0,r*1.18,r*1.28,r*.76,c.white);
        m.wedge(0,-.4,r*.42,r*.88,r*1.12,r*.32,c.team,0,.12);
        m.box(0,r*.66,r*.08,r*.96,r*.46,r*.62,c.dark);
        for (const side of [-1,1]) {
          m.wedge(side*r*.56,.1,r*.06,r*.42,r*1.36,r*.66,c.pale,side*.12);
          m.box(side*r*.74,.2,.08*r,r*.14,r*.68,r*.38,c.deep);
          if (m.detail) for (let i=0;i<3;i++) m.box(side*r*.5,r*(.15+i*.16),r*.44,r*.24,r*.08,r*.1,c.dark);
        }
        const kick = m.kick * 2.2;
        m.box(0,-2.8+kick,0,r*.42,r*1.05,r*.52,c.dark);
        m.wedge(0,-5.4+kick,.4,r*.34,r*.85,r*.34,c.team);
        m.rod(0,-1.5+kick,0,0,-14.6+kick,0,r*.23,c.steel);
        m.box(0,-14.7+kick,0,r*.31,1.2,r*.31,c.black);
        if (m.detail) m.box(0,-15.2+kick,0,r*.18,.2,r*.18,c.glow);
        if (m.flash) m.ball(0,-15.5+kick,0,r*.24,r*1.1*m.flash,r*.24,c.hot);
      } else {
        // Rapid-fire twin autocannon turret (tips at x=±0.95, d=-12.2m matching 2D muzzle).
        m.box(0,.2,0,r*1.25,r*1.38,r*.82,c.white);
        m.box(0,.2,r*.44,r*.78,r*.98,r*.22,c.team);
        for (const side of [-1,1]) {
          m.wedge(side*r*.54,.1,r*.1,r*.46,r*1.46,r*.66,c.pale);
          m.box(side*r*.76,.18*r,.12*r,r*.12,r*.6,r*.34,c.deep);
          if (m.detail) for (let i=0;i<3;i++) m.box(side*r*.49,r*(.13+i*.17),r*.48,r*.24,r*.08,r*.1,c.dark);
          const x = side * .95;
          const kick = m.kick * 1.4;
          m.box(x,-2.0+kick,0,1.65,6.2,3.4,c.dark);
          m.rod(x,-2.2+kick,0,x,-11.7+kick,0,1.2,c.steel);
          m.rod(x,-11.2+kick,0,x,-12.2+kick,0,1.55,c.black);
          if (m.flash) m.ball(x,-12.5+kick,0,1.3,5.2*m.flash,1.3,c.hot);
        }
      }
    });
  }
  for (const kind of ['rapid_fire_turret','anti_armor_turret']) structures.set(kind,turret);

  // Missile Interceptor: 4 splayed landing legs, white-plated domed pod, and
  // a single rotating team-coloured gatling on top (tip at [0, -6.7, 5.2]).
  structures.set('interceptor',(m,p,c)=>{
    for (const sx of [-1,1]) for (const sd of [-1,1]) {
      const fx = sx * 3.1, fd = sd * 3.1;
      const yaw = Math.atan2(fx, -fd);
      m.rod(sx * 1.4, sd * 1.4, 2.3, fx, fd, .45, .85, c.steel);
      m.wedge(fx * .72, fd * .72, 1.6, 1.3, 2.6, 1.1, c.white, yaw, .65);
      m.box(fx, fd, .35, 1.35, 1.65, .7, c.dark, yaw);
      if (m.detail) m.box(fx, fd, .75, .75, .95, .22, c.team, yaw);
    }
    m.cyl(0,0,2.2,5.0,5.0,1.6,c.dark);
    m.cone(0,0,3.4,5.2,5.2,1.5,c.white);
    m.cyl(0,0,4.2,3.8,3.8,.5,c.team);
    for (let i=0; i<4; i++) {
      const a = i * Math.PI / 2 + Math.PI / 4;
      m.wedge(Math.sin(a)*2.35, -Math.cos(a)*2.35, 2.9, 1.6, 1.4, 1.7, c.pale, a, .25);
    }
    m.group(0,0,5.2,p.turret,0,0,()=>{
      m.ball(0,.2,0,3.2,3.4,2.2,c.white);
      m.box(0,.5,.95,1.8,2.2,.65,c.team);
      const spin = p.fireAge < .5 ? p.t * 34 : 0;
      const kick = m.kick * .45;
      m.group(0,-1.8+kick,0,0,0,spin,()=>{
        m.cyl(0,-1.1,0,1.8,1.8,2.2,c.team,0,Math.PI/2);
        for (let i=0; i<4; i++) {
          const a = i * Math.PI / 2;
          m.rod(Math.sin(a)*.42,-2.0,Math.cos(a)*.42,Math.sin(a)*.42,-4.9,Math.cos(a)*.42,.34,c.steel);
        }
        m.cyl(0,-4.2,0,1.35,1.35,.55,c.dark,0,Math.PI/2);
        if (m.flash) m.ball(0,-5.1,0,.95,3.2*m.flash,.95,c.hot);
      });
    });
  });

  // 3D Sentry Missile: oriented along heading yaw with positive `pitch` = nose up.
  structures.set('sentry_missile',(m,p,c,obj)=>{
    const pitch = p.pitch ?? obj?.pitch ?? 0;
    m.group(0,0,0,0,-pitch,0,()=>{
      m.cyl(0,.6,0,1.75,1.75,10.6,c.dark,0,Math.PI/2);
      m.cyl(0,-3.4,0,1.92,1.92,1.6,c.caution,0,Math.PI/2);
      m.cyl(0,2.8,0,1.9,1.9,1.2,c.team,0,Math.PI/2);
      m.cone(0,-6.6,0,1.75,1.75,3.8,c.hot,0,Math.PI/2);
      m.cyl(0,6.2,0,1.35,1.35,1.1,c.steel,0,Math.PI/2);
      const flame = 2.6 + .7 * Math.sin(p.t * 42);
      m.cone(0,6.8+flame*.5,0,1.35,1.35,flame,c.hot,0,-Math.PI/2);
      for (let i=0; i<4; i++) {
        const a = i * Math.PI / 2 + Math.PI / 4;
        m.group(0,0,0,0,0,a,()=>{
          m.wedge(1.55,4.2,0,2.3,3.2,.24,c.pale,Math.PI/2);
          if (m.detail) m.wedge(1.1,-2.2,0,1.25,1.8,.2,c.steel,Math.PI/2);
        });
      }
    });
  });
  return {units,structures,unit,resolve:resolveUnit,draw,fit};
})();
