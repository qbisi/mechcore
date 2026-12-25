// Generic top-down sprite runtime with procedural fallback silhouettes and
// ModPack overlay pack registration (`Sprites.registerPack`).
//
// `snapshot.js` (`SnapshotContext`) can record the canvas calls made here as
// SVG for battle snapshots and sprite tests.

'use strict';

const Sprites = (() => {
  const TEAMS = [
    { name: 'Blue', accent: '#3d8dff', deep: '#1d4fa6', light: '#a6d2ff', rgb: '61,141,255' },
    { name: 'Red', accent: '#ff4f3c', deep: '#a8261b', light: '#ffb4a8', rgb: '255,79,60' },
  ];
  const BASE_MATERIALS = {
    white: '#e6e9ee', pale: '#c3c9d1', mid: '#7f8691', steel: '#575e68',
    dark: '#363b43', darker: '#23272d', black: '#121418', line: '#0a0c0f',
    glass: '#9cc6e6', sand: '#b7a47a', caution: '#f2a640', gold: '#e8c23a',
  };
  // Light, shaded and recessed armour share the level hue.
  const ARMOUR_BY_LEVEL = [
    BASE_MATERIALS,
    { ...BASE_MATERIALS, white: '#83dc91', pale: '#58ac6c', mid: '#467756' },
    { ...BASE_MATERIALS, white: '#ffdd69', pale: '#dcba51', mid: '#968143' },
    { ...BASE_MATERIALS, white: '#ff9d55', pale: '#d97940', mid: '#975838' },
  ];
  let M = BASE_MATERIALS;
  const GLOW = {};
  const SIZE = {};
  const UNITS = {};
  const BUILDINGS = {};
  const weaponMuzzlesHooks = [];
  const styleHooks = [];
  let sandwormFrameImpl = null;
  let centurionStateImpl = null;

  let MPP = 0.15; // CSS metres per pixel, set from the zoom
  let LW = 0.15; // active outline width in metres, scaled per unit span

  function strokeWidthFor(span) {
    const s = Math.max(2, Number(span) || 10);
    return Math.min(s * 0.02, Math.max(Math.min(0.12, s * 0.005), MPP * 0.75));
  }

  function notifyStyle() {
    for (const hook of styleHooks) hook(M, LW);
  }

  function setScale(metresPerPixel) {
    MPP = Math.max(0.005, Number(metresPerPixel) || 0.15);
    LW = strokeWidthFor(10);
    notifyStyle();
  }

  function weaponMuzzles(kind, skillKey, weapon, slot, fireIndex = 0, mode = 'default') {
    for (let i = weaponMuzzlesHooks.length - 1; i >= 0; i--) {
      const result = weaponMuzzlesHooks[i](kind, skillKey, weapon, slot, fireIndex, mode);
      if (result !== undefined) return result;
    }
    return undefined;
  }

  function sandwormFrame(p) {
    if (sandwormFrameImpl) return sandwormFrameImpl(p);
    return null;
  }

  function centurionState(p) {
    if (centurionStateImpl) return centurionStateImpl(p);
    return { mode: 'default', blend: 0, dual: false, swing: -1, move: 0 };
  }

  // ----------------------------------------------------------------- helpers
  function rr(c, x, y, w, h, r) {
    r = Math.min(r, w / 2, h / 2);
    c.beginPath();
    c.moveTo(x + r, y);
    c.arcTo(x + w, y, x + w, y + h, r);
    c.arcTo(x + w, y + h, x, y + h, r);
    c.arcTo(x, y + h, x, y, r);
    c.arcTo(x, y, x + w, y, r);
    c.closePath();
  }
  function poly(c, pts) {
    c.beginPath();
    c.moveTo(pts[0], pts[1]);
    for (let i = 2; i < pts.length; i += 2) c.lineTo(pts[i], pts[i + 1]);
    c.closePath();
  }
  function sym(half) {
    const out = half.slice();
    for (let i = half.length - 2; i >= 0; i -= 2) out.push(-half[i], half[i + 1]);
    return out;
  }
  function circle(c, x, y, r) {
    c.beginPath();
    c.arc(x, y, r, 0, Math.PI * 2);
  }
  function paint(c, fill, stroke = M.line, width = 1) {
    if (fill) { c.fillStyle = fill; c.fill(); }
    if (stroke) { c.lineWidth = LW * width; c.strokeStyle = stroke; c.stroke(); }
  }
  function line(c, x1, y1, x2, y2, colour, width) {
    c.beginPath();
    c.moveTo(x1, y1);
    c.lineTo(x2, y2);
    c.lineWidth = width;
    c.strokeStyle = colour;
    c.stroke();
  }
  function glow(c, x, y, r, colour, alpha) {
    if (alpha <= 0.01) return;
    const g = c.createRadialGradient(x, y, 0, x, y, r);
    g.addColorStop(0, colour);
    g.addColorStop(1, 'rgba(0,0,0,0)');
    c.save();
    c.globalAlpha = Math.min(1, alpha);
    c.globalCompositeOperation = 'lighter';
    c.fillStyle = g;
    c.fillRect(x - r, y - r, r * 2, r * 2);
    c.restore();
  }
  function flash(c, x, y, r, colour, age, life, seed = 0) {
    if (age < 0 || age > life) return;
    const k = 1 - age / life;
    glow(c, x, y, r * 1.6, colour, k);
    c.save();
    c.globalCompositeOperation = 'lighter';
    c.globalAlpha = k;
    c.fillStyle = '#ffffff';
    c.beginPath();
    const spikes = 6;
    for (let i = 0; i < spikes * 2; i++) {
      const a = (i / (spikes * 2)) * Math.PI * 2 + seed;
      const rr2 = i % 2 === 0 ? r * (0.8 + 0.4 * ((seed * 7 + i) % 3) / 2) : r * 0.25;
      const px = x + Math.sin(a) * rr2, py = y - Math.cos(a) * rr2;
      if (i === 0) c.moveTo(px, py); else c.lineTo(px, py);
    }
    c.closePath();
    c.fill();
    c.restore();
  }
  const ease = (t) => (t <= 0 ? 0 : t >= 1 ? 1 : t * t * (3 - 2 * t));
  function recoil(age, back = 0.45) {
    if (!(age >= 0) || age > back + 0.06) return 0;
    if (age < 0.06) return age / 0.06;
    return 1 - ease((age - 0.06) / back);
  }

  function pose() {
    return {
      t: 0, team: TEAMS[0], facing: 0, turret: 0, speed: 0, walk: 0, stance: 0,
      fireAge: Infinity, fireIndex: 0, fireSlot: null, fireWeapon: null, fireSkillKey: null,
      chargeIn: Infinity, mainWindup: null, mainImpactAge: Infinity,
      strike: -1, strikeIndex: 0, strikeReach: 0.4, strikeAir: false,
      spin: -1, burrow: -1, emerge: -1, underground: 0, crater: 0, seed: 0,
      weaponRotations: null, mode: 'default', modeBlend: 0, dualRanged: false,
      attackMode: 0, flyBlend: 0, invincible: false, emp: false,
      attacking: false, altitude: 0, life: 1,
    };
  }

  function shortBadge(label) {
    if (!label) return '';
    const words = String(label).split(/[\s_-]+/).filter(Boolean);
    if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
    return String(label).slice(0, 2).toUpperCase();
  }

  function generic(c, p, radius, label) {
    const r = Math.max(1.5, Number(radius) || 4);
    const T = p?.team || TEAMS[0];
    const facing = Number.isFinite(p?.facing) ? p.facing : 0;
    const oct = [];
    for (let i = 0; i < 8; i++) {
      const a = (i * Math.PI) / 4 + Math.PI / 8;
      oct.push(Math.cos(a) * r, Math.sin(a) * r);
    }
    poly(c, oct);
    paint(c, M.dark);
    circle(c, 0, 0, r * 0.74);
    paint(c, T.accent, M.line, 0.5);
    const kick = p ? recoil(p.fireAge, 0.16) * r * 0.18 : 0;
    poly(c, [
      0, -r * 1.08 + kick,
      r * 0.36, -r * 0.56 + kick,
      -r * 0.36, -r * 0.56 + kick,
    ]);
    paint(c, M.white);
    if (p && p.fireAge < 0.14) {
      flash(c, 0, -r * 1.18, r * 0.45, T.light, p.fireAge, 0.14, p.fireIndex || 0);
    }
    const badge = shortBadge(label);
    if (badge) {
      c.save();
      c.rotate(-facing);
      c.fillStyle = M.white;
      c.font = `bold ${(r * 0.72).toFixed(2)}px sans-serif`;
      c.textAlign = 'center';
      c.textBaseline = 'middle';
      c.fillText(badge, 0, 0);
      c.restore();
    }
  }

  function drawUnit(c, kind, p, radius, level = 1) {
    const draw = UNITS[kind];
    const previous = M;
    const prevLW = LW;
    const sz = SIZE[kind];
    const span = sz ? Math.min(sz[0], sz[1]) : Math.max(3, (Number(radius) || 4) * 2);
    LW = strokeWidthFor(span);
    M = ARMOUR_BY_LEVEL[Math.min(level, 4) - 1] || BASE_MATERIALS;
    notifyStyle();
    c.save();
    c.lineJoin = 'round';
    try {
      if (draw) draw(c, p);
      else generic(c, p, radius, kind);
    } finally {
      c.restore();
      M = previous;
      LW = prevLW;
      notifyStyle();
    }
  }

  function genericBuilding(c, p, width, depth, label) {
    const w = Math.max(4, Number(width) || 10);
    const d = Math.max(4, Number(depth) || 10);
    const T = p?.team || TEAMS[0];
    rr(c, -w / 2, -d / 2, w, d, Math.min(w, d) * 0.15);
    paint(c, M.dark);
    rr(c, -w / 3, -d / 3, w * 2 / 3, d * 2 / 3, Math.min(w, d) * 0.1);
    paint(c, T.accent, null);
    const badge = shortBadge(label);
    if (badge) {
      c.save();
      c.fillStyle = M.white;
      c.font = `bold ${(Math.min(w, d) * 0.36).toFixed(2)}px sans-serif`;
      c.textAlign = 'center';
      c.textBaseline = 'middle';
      c.fillText(badge, 0, 0);
      c.restore();
    }
  }

  function drawBuilding(c, kind, p, width, depth) {
    const draw = BUILDINGS[kind];
    const prevLW = LW;
    const sz = SIZE[kind];
    const span = sz ? Math.min(sz[0], sz[1]) : Math.max(4, Math.min(Number(width) || 10, Number(depth) || 10));
    LW = strokeWidthFor(span);
    notifyStyle();
    c.save();
    c.lineJoin = 'round';
    try {
      if (draw) draw(c, p);
      else genericBuilding(c, p, width, depth, kind);
    } finally {
      c.restore();
      LW = prevLW;
      notifyStyle();
    }
  }

  function shieldGenerator(c, team, t) {
    poly(c, [0, -3.2, 2.8, -1.6, 2.8, 1.6, 0, 3.2, -2.8, 1.6, -2.8, -1.6]);
    paint(c, M.dark);
    poly(c, [0, -2.2, 1.9, -1.1, 1.9, 1.1, 0, 2.2, -1.9, 1.1, -1.9, -1.1]);
    paint(c, M.white, null);
    circle(c, 0, 0, 1.0);
    paint(c, team.accent);
    glow(c, 0, 0, 4, `rgba(${team.rgb},1)`, 0.6 + 0.3 * Math.sin(t * 3));
  }

  function materials(kind, level, team) {
    return {
      ...(ARMOUR_BY_LEVEL[Math.min(level, 4) - 1] || BASE_MATERIALS),
      team: team.accent, deep: team.deep, light: team.light,
      glow: GLOW[kind] || team.light, ice: '#58edff', hot: '#ff9a2e',
    };
  }

  const packApi = {
    TEAMS, BASE_MATERIALS, ARMOUR_BY_LEVEL,
    rr, poly, sym, circle, paint, line, glow, flash, ease, recoil,
  };

  function registerPack(factory) {
    const pack = typeof factory === 'function' ? factory(packApi) : factory;
    if (!pack || typeof pack !== 'object') return;
    if (pack.glow) Object.assign(GLOW, pack.glow);
    if (pack.size) Object.assign(SIZE, pack.size);
    if (pack.units) Object.assign(UNITS, pack.units);
    if (pack.buildings) Object.assign(BUILDINGS, pack.buildings);
    if (typeof pack.weaponMuzzles === 'function') weaponMuzzlesHooks.push(pack.weaponMuzzles);
    if (typeof pack.sandwormFrame === 'function') sandwormFrameImpl = pack.sandwormFrame;
    if (typeof pack.centurionState === 'function') centurionStateImpl = pack.centurionState;
    if (typeof pack.onStyle === 'function') {
      styleHooks.push(pack.onStyle);
      pack.onStyle(M, LW);
    }
  }

  return {
    TEAMS, GLOW, SIZE, weaponMuzzles, setScale, pose, drawUnit, drawBuilding, shieldGenerator,
    materials, sandwormFrame, centurionState, registerPack,
    glow, flash, ease,
  };
})();
