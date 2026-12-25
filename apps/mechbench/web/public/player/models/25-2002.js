// Coordinates are metres in the chassis frame (right, aft, up).
'use strict';

// Phantom Ray. Twin tail booms and banks of stores on the cranked wings.
Models3D.unit(25, 'phantom_ray', (m, p, c) => {
  const bank = Math.sin(p.t * 1.9 + p.seed) * (0.035 + 0.09 * m.move);
  m.group(0, 0, 0, 0, 0.1 * m.move - 0.09 * m.kick, bank, () => {
    m.ball(0, -2.2, 0, 4.8, 10.8, 3.7, c.white);
    m.ball(0, -4.7, 1, 2.8, 5.1, 2.25, c.dark);
    m.box(0, -6.7, 1.26, 1.4, 1, 0.38, c.ice, 0, 0.45);
    m.box(0, 7.68, 1.01, 4.23, 1.74, 0.63, c.pale);
    m.wedge(0, -1.52, 1.9, 1.18, 2.94, 0.9, c.team, 0, 0.16);
    if (m.detail) {
      m.box(0, -7.13, -0.06, 1.66, 1.35, 0.54, c.deep, 0, 0.17);
      m.box(0, -7.85, -0.16, 1.03, 0.23, 0.26, c.ice);
    }
    for (const s of [-1, 1]) {
      m.box(s * 0.7, 4.5, 0.72, 0.61, 7.69, 0.83, c.steel, 0, 0.13);
      m.wedge(s * 2.24, 8.31, 2.65, 0.93, 4.95, 1.6, c.team, 0, -1.28, s * 0.34);
      m.wedge(s * 2.93, 7.76, 0.3, 1.1, 2.54, 0.95, c.pale, s * 1.7, 0.64);
      m.wedge(s * 2.39, 0.96, -0.21, 2.89, 3.83, 1, c.white, -s * 0.92);
      m.cyl(s * 3.26, 1.54, 0.12, 2.38, 3.42, 3.44, c.team, 0, -0.17 * m.move);
      for (const end of [-1, 1]) {
        m.cyl(s * 3.26, 1.54 + end * 0.75, -0.19, 1.41, 1.41, 4.64, c.dark, 0, -0.17 * m.move);
        if (m.detail) m.ball(s * 3.26, 1.54 + end * 0.75 - m.move * 0.41, -2.4, 0.94, 0.94, 1 + m.move, c.ice);
      }
      // Cranked wings banking as one piece; stores stay chassis-aligned (0° splay).
      const wingRoll = s * (0.51 - 0.08 * m.move);
      m.group(s * 1.64, -3.21, -1.1, s * 0.19, 0, wingRoll, () => {
        m.wedge(s * 3.06, 0, 0, 3.68, 6, 1.83, c.team, s * Math.PI / 2);
        m.box(s * 5.77, -0.41, 0, 1.06, 3.19, 1.06, c.dark);
        if (m.detail) {
          m.wedge(s * 5.88, -0.83, -0.14, 1.21, 3.44, 0.96, c.pale);
          m.box(s * 3.52, -0.3, 0.16, 3.81, 1.76, 1.07, c.steel);
        }
      });
      const cy = Math.cos(s * 0.19), sy = Math.sin(s * 0.19);
      const cr = Math.cos(wingRoll), sr = Math.sin(wingRoll);
      const active = s === (p.fireIndex % 2 ? 1 : -1);
      const n = m.detail ? 4 : 2;
      for (let i = 0; i < n; i++) {
        const lx = s * (2 + i * 2.71 / (n - 1)), ld = -0.45, lh = 1.06;
        const wx = s * 1.64 + lx * (cy * cr) + ld * sy + lh * (cy * sr);
        const wd = -3.21 + lx * (-sy * cr) + ld * cy + lh * (-sy * sr);
        const wh = -1.1 + lx * (-sr) + lh * cr;
        const released = active && Math.floor(p.fireIndex / 2) % n === i;
        if (released && p.fireAge < 0.42) {
          if (m.flash > 0) m.ball(wx, wd - 1.05, wh, 1, 3 * m.flash, 1, c.hot);
        } else {
          m.cyl(wx, wd, wh, 0.65, 0.65, 2.24, c.deep, 0, Math.PI / 2);
          if (m.detail) m.cone(wx, wd - 1.31, wh, 0.63, 0.63, 0.75, c.mid, 0, Math.PI / 2);
        }
      }
      if (m.detail) {
        m.rod(s * 1.31, -5.23, 1.08, 0, -5.73, 2.1, 0.14, c.mid);
        m.box(s * 0.7, 4.74, 1.16, 0.36, 6.52, 0.21, c.white, 0, 0.13);
        m.wedge(s * 1.61, -4.04, -1.49, 1.46, 5.82, 1.7, c.pale);
        m.rod(s * 1.61, -5.84, -1.54, s * 1.61, -8.39, -1.54, 0.24, c.steel);
        m.wedge(s * 1.41, -4.66, 0.44, 2.23, 5.45, 1.81, c.white, -s * 0.1, 0.23);
        for (let i = 0; i < 4; i++) m.box(s * 4.4, 1.54, -0.51 + i * 0.39, 0.29, 1.83, 0.23, c.black);
      }
    }
  });
});

// Farseer. The radar scans independently of the traversing launch cradle.
Models3D.unit(26, 'farseer', (m, p, c) => {
  m.box(0, 0, 3, 11.4, 21, 3.6, c.steel);
  m.wedge(0, -3.52, 5.29, 12.9, 14.22, 5.76, c.white, 0, 0.13);
  m.wedge(0, -8.75, 5.89, 9.0, 4.86, 2.63, c.pale, 0, 0.22);
  m.cyl(0, 6, 7.41, 5.8, 5.8, 6.89, c.dark);
  m.cyl(0, 6, 10.59, 8.61, 8.61, 1.16, c.mid);
  m.box(0, -10.5, 3.7, 12.1, 1.6, 2.5, c.team);
  if (m.detail) {
    m.box(0, 10.57, 3.72, 7.95, 0.75, 2.31, c.dark);
    for (let i = -2; i <= 2; i++) m.box(i * 1.31, 10.96, 3.71, 0.53, 0.54, 1.77, c.steel);
    m.box(0, -10.18, 5.69, 5.83, 1.13, 1.29, c.dark, 0, 0.42);
    m.box(0, -11.24, 3.39, 6.83, 0.59, 1.64, c.black);
    for (let i = -2; i <= 2; i++) m.box(i * 1.21, -11.56, 3.42, 0.42, 0.26, 1.28, c.mid, 0, 0, 0.4);
    m.cyl(5.6, 1.53, 7.01, 2.76, 2.76, 2.87, c.gold, 0, 0, Math.PI / 2);
    for (const x of [4.2, 7.0]) m.cyl(x, 1.53, 7.01, 3.18, 3.18, 0.42, c.steel, 0, 0, Math.PI / 2);
    m.cyl(7.3, 1.53, 7.01, 1.24, 1.24, 0.37, c.pale, 0, 0, Math.PI / 2);
  }
  for (const s of [-1, 1]) {
    for (const d of [-8.4, -2.8, 2.8, 8.4]) {
      m.group(s * 5.95, d, 2.44, 0, p.walk / 2.44, 0, () => {
        m.cyl(0, 0, 0, 4.88, 4.88, 3.1, c.black, 0, 0, Math.PI / 2);
        m.cyl(s * 1.54, 0, 0, 3.02, 3.02, 0.45, c.mid, 0, 0, Math.PI / 2);
        m.box(s * 1.80, 0, 0, 0.22, 2.35, 0.62, c.dark);
        if (m.detail) m.cyl(s * 1.90, 0, 0, 1, 1, 0.44, c.team, 0, 0, Math.PI / 2);
      });
    }
    m.wedge(s * 5.9, -6.46, 4.71, 3.3, 10.41, 2.08, c.team, 0, 0.08);
    m.rod(s * 4.4, 7.83, 4.86, s * 4.3, 5.68, 10.79, 1.55, c.mid);
    m.rod(s * 4.4, 1.84, 6.86, s * 4.3, 5.68, 10.79, 1.12, c.steel);
    m.box(s * 4.3, 6.11, 11.26, 3.36, 7.43, 2.84, c.team);
    m.wedge(s * 4.3, 6.11, 14.02, 3.31, 8.07, 3.3, c.team, 0, -0.08);
    if (m.detail) m.box(s * 4.3, 2.49, 11.23, 2.33, 0.39, 1.62, c.dark);
    m.box(s * 3.4, -10.2, 5.36, 2.05, 0.77, 0.82, c.ice);
    if (m.detail) {
      m.rod(s * 4.6, 8.5, 14, s * 4.6, 9.65, 17.5, 0.21, c.steel);
      m.box(s * 6.05, -7.8, 5.35, 2.4, 4.68, 0.37, c.deep);
      m.box(s * 6.05, -4.59, 5.68, 2.55, 0.8, 0.28, c.white);
      m.box(s * 6.05, 8.19, 5.16, 1.7, 4.97, 0.72, c.steel);
      m.box(s * 5.2, 10, 4.45, 3.6, 0.85, 1.01, c.hot);
      for (let i = 0; i < 4; i++) m.box(s * 4.3, 5.8 + i * 0.7, 15.27 + 0.04 * i, 1.74, 0.44, 0.25, c.black);
    }
  }
  m.cyl(0, 5.5, 11.98, 8.5, 8.5, 3.22, c.dark);
  m.group(0, 5.5, 14.33, p.t * 1.38, 0, 0, () => {
    m.ball(0, 0, 0, 7.75, 7.75, 7.8, c.pale);
    m.box(0, 0, 2.5, 1.7, 6.4, 1.7, c.deep);
    m.box(0, -3.17, 1.88, 3.9, 1, 1.05, c.glow, 0, 0.46);
    if (m.detail) {
      m.cyl(0, 0, 3.73, 2.7, 2.7, 0.71, c.white);
      m.cyl(0, 0, 4.16, 1.57, 1.57, 0.41, c.steel);
      m.cyl(0, 0, 0.44, 8.1, 8.1, 0.39, c.team);
      for (let i = 0; i < 6; i++) {
        const angle = Math.PI / 3 * i;
        m.wedge(2.48 * Math.sin(angle), -2.48 * Math.cos(angle), 2.66,
          1.87, 2.37, 0.54, [c.white, c.light, c.pale][i % 3], angle, 0.74);
      }
    }
  });
  m.group(0, -4.4, 7.98, p.turret, 0, 0, () => {
    m.cyl(0, 0, 0, 7, 7, 2, c.dark);
    m.ball(0, -0.6, 1.4, 3.6, 3.6, 3.8, c.team);
    if (m.detail) {
      m.cyl(0, -2.31, 1.64, 1.86, 1.86, 0.92, c.dark, 0, Math.PI / 2);
      m.ball(0, -2.63, 1.64, 1.28, 0.74, 1.28, c.ice);
    }
    for (const s of [-1, 1]) {
      const fired = s === (p.fireIndex % 2 ? 1 : -1);
      m.group(s * 2.94, fired ? m.kick * 1.1 : 0, 1.36, 0, -0.35, 0, () => {
        m.box(0, 0, 0, 2.7, 6, 2.5, c.steel);
        m.box(0, 0, 1, 2.95, 4.1, 1.1, c.white);
        m.cyl(0, -3, 0, 1.9, 1.9, 0.58, c.black, 0, Math.PI / 2);
        if (m.detail) {
          m.cone(0, -3.32, 0, 1.4, 1.4, 0.86, c.mid, 0, Math.PI / 2);
          m.box(0, -0.91, 1.55, 1.77, 0.81, 0.22, c.team);
        }
        if (fired && m.flash > 0) m.ball(0, -3.6, 0, 2, 5 * m.flash, 2, c.ice);
      });
    }
  });
});

// Direct attacks have hit cues, even when there is no projectile release.
// The player's default 0.60-second strike lands 0.25 seconds into the pose.
function discharge3D(p) {
  return Math.max(0, 1 - Math.abs(p.strike * 0.6 - 0.25) / 0.21);
}

// Raiden. Causal post-attack presentation chain matching native Unity Animator:
// BattleIdle -> AttackA (0..1.917s flash/recoil/vent) -> PreAttackA (1.917..2.895s
// rail extension & sequential coil ignition) -> ReadyAttackA (2.895s+ charged loop).
Models3D.unit(27, 'raiden', (m, p, c) => {
  const half = Math.PI / 2;
  const age = p.mainImpactAge;
  const hasCycle = Number.isFinite(age) && age >= 0;
  const recharge = hasCycle ? Sprites.ease((age - 1.917) / 0.978) : 0;
  // Standalone strike poses lack a timeline; a sampled zero is authoritative.
  const windup = hasCycle
    ? Math.max(p.mainWindup || 0, recharge)
    : (p.mainWindup ?? discharge3D(p));
  const flash = hasCycle ? 1 - Sprites.ease(age / 0.16) : 0;
  const charge = Math.max(Sprites.ease(windup), hasCycle ? 1 - Sprites.ease(age / 0.24) : 0);
  const open = Math.max(Sprites.ease(windup), hasCycle ? 1 - Sprites.ease(age / 0.42) : 0);
  const vent = hasCycle ? Sprites.ease(age / 0.45) * (1 - Sprites.ease((age - 1.05) / 0.87)) : 0;
  const slide = 3.2 * open - 1.7 * vent;

  // Segment endpoints are fixed to the emitters. Sampling time instead of
  // random numbers makes pausing and scrubbing reproduce the same bolt.
  function arc(x, d, h, X, D, H, power, seed) {
    if (power <= 0) return;
    const n = m.detail ? 7 : 4;
    const phase = Math.floor(p.t * 32) * 17 + seed;
    let a = x, b = d, z = h;
    for (let i = 1; i <= n; i++) {
      const t = i / n, jitter = i === n ? 0 : 0.85;
      const u = x + (X - x) * t + jitter * Math.sin(phase + i * 23);
      const v = d + (D - d) * t + jitter * Math.cos(phase + i * 9);
      const w = h + (H - h) * t + jitter * Math.sin(phase + i * 13);
      m.rod(a, b, z, u, v, w, power, i % 3 ? c.ice : c.glow);
      a = u; b = v; z = w;
    }
  }

  m.group(0, 0, 0.52 * Math.sin(p.t * 1.45 + p.seed), 0, 0.08 * m.move, 0, () => {
    // Suspended generator and six opening shutters inside the broken ring.
    m.shell(0, 9, -0.6, 15, 19, 6.4, c.dark);
    m.cyl(0, 4, 0, 11.2, 11.2, 5, c.steel);
    m.cyl(0, 4, 2.6, 9.8, 9.8, 1.2, c.black);
    m.cyl(0, 4, 3.3, 8.4, 8.4, 0.66, charge > 0.08 ? c.glow : c.deep);
    m.group(0, 4, 3.7, open * 1.6, 0, 0, () => {
      for (let i = 0; i < 6; i++) {
        m.group(0, 0, 0, i * Math.PI / 3, 0, 0, () => {
          m.wedge(0, 2.8 + open, 0.46 + open * 0.65, 3.9, 3.5, 1.9, c.white, 0, -open * 0.48);
          if (m.detail) m.box(0, 3.35 + open, 1.31 + open * 0.46, 1.9, 0.52, 0.28, c.steel);
        });
      }
    });
    m.cyl(0, 4, 3.92 + open, 2.35, 2.35, 1.5, charge > 0.3 ? c.ice : c.team);
    m.cyl(0, -4.6, 0.5, 2.8, 2.8, 7, c.dark, 0, half);
    m.cyl(0, -8.4, 0.5, 1.85, 1.85, 1.5, charge > 0.36 ? c.ice : c.steel, 0, half);
    for (const s of [-1, 1]) {
      // Split annular armour and exposed generator trunnions.
      m.cyl(s * 8, 4, 0, 4.4, 4.4, 7, c.steel, 0, 0, half);
      if (m.detail) m.cyl(s * 6.3, 4, 0, 5.1, 5.1, 0.78, c.caution, 0, 0, half);
      for (const end of [-1, 1]) {
        m.shell(s * 9.8, 4 + end * (5.2 + open), 0.2, 7.5, 13.8, 6.8,
          c.white, s * end * 0.59 + (end < 0 ? Math.PI : 0));
        if (m.detail) {
          m.box(s * 10.3, 4 + end * (5 + open), 3.24, 2.5, 4.4, 0.54, c.dark, s * end * 0.59);
        }
      }
      m.shell(s * (12.7 + 3 * vent - 1.5 * open), 3.2, 0, 5.1, 11.7, 5.6, c.team);
      if (vent > 0) {
        m.box(s * 12.6, 3.2, 0, 5.4 * vent, 5.6, 2.6, c.steel);
        for (let i = -1; i <= 1; i++) {
          m.box(s * 12.9, 3.2 + i * 1.26, 1.42, 3.2 * vent, 0.55, 0.36, c.ice);
        }
      }
      m.cyl(s * 2.1, -3.4, 0.52, 1.24, 1.24, 6.9, c.pale, 0, half);
      // Twin nacelles, louvred intakes and recessed exhausts.
      m.cyl(s * 5.5, 15.6, -1.8, 6.8, 6.8, 13.4, c.dark, 0, half);
      m.shell(s * 5.5, 15.6, 1.6, 7.8, 13.8, 8.2, c.team, 0, 0.11);
      for (const h of [-1.8, 3.2]) {
        m.cyl(s * 5.5, 21.6, h, 4.2, 4.2, 3.4, c.steel, 0, half);
        m.cyl(s * 5.5, 23.2, h, 3.5, 3.5, 0.74, c.black, 0, half);
        m.cyl(s * 5.5, 23.62, h, 2.68, 2.68, 0.32 + m.move, c.glow, 0, half);
      }
      if (m.detail) {
        m.group(s * 5.5, 14.3, 4.95, 0, 0.38, 0, () => {
          m.box(0, 0, 0, 4.7, 5.9, 1.1, c.darker);
          for (let i = -1; i <= 1; i++) {
            m.box(0, 1.43 * i, 0.65, 3.6, 0.68, 0.54, c.pale, 0, 0.28);
          }
        });
      }

      // Outer fairings flare on recoil and fold in as the conductors extend.
      // At full charge their tips meet the main weapon mounts at (+/-4.6,-21.7).
      m.group(s * 8.2, -slide, 0, 0, 0, 0, () => {
        m.box(0, -7.5, -0.5, 5.1, 22, 3.7, c.darker);
        m.shell(s * 0.15, -8.5, 1.24, 5.4, 21.6, 4.8, c.team);
        m.group(s * 2.7, -1 + slide, 0, s * (vent * 0.24 - open * 0.075), 0, 0, () => {
          m.shell(0, -8.4, 0.3, 3.66, 20.8, 5.5, c.white);
          m.box(0, -18.9, 0, 2.5, 7.04, 2.7, c.pale);
          if (m.detail) {
            for (const d of [-12, -8]) {
              m.cyl(s * 1.52, d, 0, 3.5, 3.5, 1.44, c.dark, 0, 0, half);
              m.cyl(s * 2.3, d, 0, 2.46, 2.46, 0.35, c.mid, 0, 0, half);
            }
          }
        });
        m.box(-s * 3.6, -8.6, 0, 1.82, 20.4, 2.36, c.black);
        for (let i = 0; i < 5; i++) {
          const lit = charge > (i + 1) * 0.16;
          const d = -1.9 - 3.35 * i;
          m.cyl(-s * 3.6, d, 0, 3.58, 3.58, 2.72, c.steel, 0, half);
          m.cyl(-s * 3.6, d, 0, 3.8, 3.8, 1.4, lit ? c.ice : c.deep, 0, half);
          if (m.detail) m.box(0, d, 3.7 - 0.13 * Math.abs(d + 5), 2.18, 0.6, 0.36,
            lit ? c.ice : c.deep, 0, d < -5 ? 0.11 : -0.11);
        }
        m.cyl(-s * 3.6, -17.8, 0, 3.4, 3.4, 2.1, c.pale, 0, half);
        m.cyl(-s * 3.6, -18.85, 0, 2.3, 2.3, 0.74, charge > 0.81 ? c.ice : c.dark, 0, half);
      });
      arc(0, -8.4, 0.5, s * 4.6, -18.5 - slide, 0,
        0.43 * Sprites.ease((charge - 0.54) / 0.4) + flash * 0.52, s * 3);
    }
    const tip = -18.5 - slide;
    arc(-4.6, tip, 0, 4.6, tip, 0, 0.62 * Sprites.ease((charge - 0.8) / 0.2) + flash, 9);
    if (flash > 0) {
      m.wedge(0, tip - 4 * flash, 0, 2.9 * flash, 9 * flash, 2.9 * flash, c.ice);
    }
  });
});

// Hound. Diagonal pairs support the body while the other two paws recover.
Models3D.unit(28, 'hound', (m, p, c) => {
  const phase = p.walk * 2 * Math.PI / 5.2;
  const hip = 3.25 + 0.16 * m.move * Math.cos(2 * phase);
  for (const s of [-1, 1]) {
    for (const end of [-1, 1]) {
      const offset = s * end * m.move * Math.sin(phase);
      const lift = Math.max(0, -s * end * Math.cos(phase)) * 0.86 * m.move;
      const knee = end * 1.18 + offset * 0.46;
      const toe = end * 2.7 + 0.99 * offset;
      m.rod(s * 1.5, end * 1.94, hip, s * 2.68, knee, 1.76 + lift, 1.1, c.pale);
      m.rod(s * 2.68, knee, 1.76 + lift, s * 2.72, toe, 0.41 + lift, 0.75, c.dark);
      m.box(s * 2.72, toe, 0.36 + lift, 1.26, 1.78, 0.72, c.steel);
      if (m.detail) {
        m.cyl(s * 3.16, knee, 1.76 + lift, 1.12, 1.12, 0.52, c.team, 0, 0, Math.PI / 2);
        m.cyl(s * 3.44, knee, 1.76 + lift, 0.49, 0.49, 0.16, c.mid, 0, 0, Math.PI / 2);
        m.rod(s * 3.08, knee, 1.76 + lift, s * 3.02, toe, 0.5 + lift, 0.29, c.gold);
        m.wedge(s * 2.72, toe - 0.47, 0.7 + lift, 1.26, 1.57, 0.84, c.pale, 0, 0.31);
        m.wedge(s * 2.72, (toe + knee) / 2, 1.38 + lift, 1.22, 2.19, 1.04, c.pale, 0, -end * 0.84);
      }
    }
    m.cyl(s * 2.15, 1.62, hip + 0.62, 2.65, 2.65, 1.82, c.team, 0, 0, Math.PI / 2);
    // Trailing tail plates stay visible at all LODs so Lo-LOD doesn't lose silhouette.
    m.box(s * 0.93, 3.1, hip + 1.27, 1.03, 3.27, 0.6, c.team, s * 0.21, 0.37);
    if (m.detail) {
      m.cyl(s * 3.1, 1.62, hip + 0.62, 1.6, 1.6, 0.2, c.dark, 0, 0, Math.PI / 2);
      m.cyl(s * 3.26, 1.62, hip + 0.62, 0.83, 0.83, 0.28, c.mid, 0, 0, Math.PI / 2);
      m.cyl(s * 2.65, 1.62, hip + 0.62, 2.77, 2.77, 0.21, c.deep, 0, 0, Math.PI / 2);
    }
  }
  m.box(0, 0, hip, 3.84, 5.74, 2.22, c.dark);
  m.group(0, -0.83 + m.kick * 0.63, hip + 1.15, 0, -m.kick * 0.12, 0, () => {
    m.wedge(0, 0, 0.64, 5.2, 5.53, 2.45, c.white, 0, 0.11);
    for (const s of [-1, 1]) {
      const bombShot = p.fireSkillKey === 'incendiary_bomb';
      const activeBomb = bombShot && (p.fireWeapon === 0 ? s < 0 : p.fireWeapon === 1 ? s > 0 : (p.fireIndex % 2 ? s > 0 : s < 0));
      const d = activeBomb ? m.kick * 0.52 : 0;
      m.rod(s * 1.65, 1.2, 0.7, s * 2.08, 0.6, 2.42, 0.79, c.steel);
      m.wedge(s * 2.0, 0.37 + d, 2.24, 1.69, 3.67, 1.59, c.team, 0, 0.04);
      if (m.detail) m.cyl(s * 2.0, -1.27 + d, 2.24, 0.73, 0.73, 0.52, c.dark, 0, Math.PI / 2);
      if (activeBomb && m.flash > 0) m.ball(s * 2.0, -1.7, 2.24, 1.4, 3.2 * m.flash, 1.4, c.hot);
    }
    if (m.detail) {
      m.box(0, -2.69, 0.29, 3.41, 0.69, 0.82, c.black);
      m.box(0, -3.08, 0.31, 2.52, 0.25, 0.39, c.glow);
      m.box(0, 0, 1.47, 1.32, 5.39, 0.33, c.team, 0, 0.2);
      m.box(0, 1.31, 1.87, 2.24, 2.73, 0.56, c.steel, 0, 0.2);
      for (let i = 0; i < 3; i++) m.box(0, 0.62 + i * 0.64, 2.02 + i * 0.13, 1.71, 0.34, 0.22, c.black, 0, 0.2);
    }
    const mainShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
    for (const s of [-1, 1]) {
      m.cyl(s * 0.89, -2.91, -0.38, 1.34, 1.34, 3.07, c.steel, 0, Math.PI / 2);
      if (m.detail) {
        m.cyl(s * 0.89, -4.45, -0.38, 0.99, 0.99, 0.18, c.black, 0, Math.PI / 2);
        m.cyl(s * 0.89, -3.92, -0.38, 1.45, 1.45, 0.31, c.team, 0, Math.PI / 2);
        m.wedge(s * 1.55, -1.23, 0.74, 1.6, 3.95, 1.04, c.pale, -s * 0.27, 0.22, s * 0.48);
      }
      if (mainShot && m.flash > 0 && s === (p.fireIndex % 2 ? 1 : -1)) m.ball(s * 0.89, -4.64, -0.38, 1.4, 3.1 * m.flash, 1.4, c.hot);
    }
  });
});

// Abyss. Petals pivot around the iris, with the long trailing antennae
// following the roll of the ship a little later than the wings.
Models3D.unit(29, 'abyss', (m, p, c) => {
  const pulse = discharge3D(p);
  const swell = Math.sin(p.t * 1.3 + p.seed);
  m.group(0, 0, 9.5 + 0.76 * swell, 0, 0.05 * m.move, 0.036 * swell, () => {
    m.ball(0, 0, -4.4, 42, 43, 21.6, c.dark);
    m.cyl(0, 0, -11.2, 23, 23, 9, c.steel);
    m.cone(0, 0, -15.6, 18, 18, 7, c.deep, 0, Math.PI);
    m.cyl(0, 0, -18.8, 7.96, 7.96, 1.22, c.glow);
    // Each suspended arm follows the preceding one around the belly.
    for (let i = 0; i < 6; i++) {
      const a = i * Math.PI / 3;
      const sway = 0.13 * Math.sin(p.t * 2.41 + a) + 0.36 * pulse;
      m.group(Math.sin(a) * 12.38, -Math.cos(a) * 12.38, -9.8, a, -sway, 0, () => {
        m.rod(0, 0, 0, 0, -2.4, -7.8, 3.22, c.mid);
        m.box(0, -1.8, -4.7, 4.51, 5.53, 7.0, c.dark, 0, -0.24);
        m.cyl(0, -2.4, -7.8, 5.82, 5.82, 5.13, c.team, 0, 0, Math.PI / 2);
        m.group(0, -2.4, -7.8, 0, 0.22 - sway, 0, () => {
          m.wedge(0, 0, -4.6, 5.32, 9.6, 6.2, c.team, 0, Math.PI / 2);
          m.wedge(0, 0.59, -11.0, 2.4, 5.2, 2.56, c.black, 0, 1.04);
          if (m.detail) {
            m.box(0, -2.6, -4.0, 1.31, 0.75, 5.8, c.deep, 0, 0.14);
            m.cyl(0, 0, -8.9, 3.61, 3.61, 0.93, c.glow);
            m.rod(0, -2.4, -0.8, 0, -1.7, -7.6, 1.26, c.gold);
          }
        });
      });
    }
    m.ball(0, -6, 0, 25, 36, 12, c.steel);
    m.wedge(0, -16, 2.6, 16.8, 18.6, 8.8, c.white, 0, 0.18);
    m.wedge(0, -19.2, 5.3, 5.34, 15, 5.66, c.team, 0, 0.34);
    m.box(0, -24.6, 1, 8, 2, 1.5, c.glow);
    for (const s of [-1, 1]) {
      m.box(s * 13, 6, 0, 24, 13, 4.7, c.pale, s * 0.52, 0, s * 0.14);
      m.cyl(s * 21.74, 1, -3.65, 13.87, 13.87, 8.74, c.deep, 0, 0, Math.PI / 2);
      m.cyl(s * 26.32, 1, -3.65, 11.37, 11.37, 1.71, c.team, 0, 0, Math.PI / 2);
      m.cyl(s * 27.32, 1, -3.65, 7.14, 7.14, 1.17, c.dark, 0, 0, Math.PI / 2);
      m.wedge(s * 11.39, -15, -3.75, 14.35, 17.5, 13.81, c.pale, -s * 0.44, 0.33);
      m.cyl(s * 15.82, -9.61, -10.53, 8.22, 8.22, 13.2, c.dark, s * 0.18, 1.26);
      m.cyl(s * 17.1, -15.85, -8.61, 6.34, 6.34, 1.5, c.team, s * 0.18, 1.26);
      m.box(s * 19, 0, 0, 10, 24, 4.3, c.team, s * 0.35);
      m.cyl(s * 19, -2, 1, 12.8, 12.8, 7.8, c.dark);
      m.cyl(s * 19, -2, 5, 11.7, 11.7, 1.6, c.white);
      m.cyl(s * 19, -2, 6, 9, 9, 0.7, c.black);
      m.cyl(s * 19, -2, 6.46, 5, 5, 0.71, c.glow);
      if (m.detail) {
        m.box(s * 6.42, -16.92, 3.1, 4.76, 11.23, 4.48, c.pale, -s * 0.42, 0.19);
        m.box(s * 4.47, -20.67, 4.94, 1.77, 6.17, 1.19, c.deep, -s * 0.42, 0.19);
        m.box(s * 4.88, -23.33, 1.62, 5.57, 2.55, 2.72, c.dark, -s * 0.42);
        m.box(s * 4.48, -24.54, 1.86, 4.33, 0.62, 1.04, c.glow, -s * 0.42);
        m.cyl(s * 19, -2, 2.45, 13.3, 13.3, 0.74, c.deep);
        m.box(s * 15.57, -9.6, 2.5, 8.77, 5.44, 2.06, c.pale, s * 0.35, 0.21);
        for (let i = 0; i < 3; i++) {
          m.box(s * (14.42 + i * 1.33), -9.73 + 0.48 * i, 3.51, 0.73, 3.57, 0.61, c.dark, s * 0.35, 0.21);
          m.box(s * (11.6 + i * 0.69), 13.54 + i * 2.12, 5.69 - i * 0.34, 4.63, 1.3, 0.81, c.mid, s * 0.32, -0.16);
        }
        m.group(s * 19, -2, 6.66, s * p.t * 3.6, 0, 0, () => {
          for (let i = 0; i < 6; i++) {
            const a = i * Math.PI / 3;
            m.box(Math.cos(a) * 2.8, Math.sin(a) * 2.8, 0, 3.1, 0.86, 0.66, c.mid, a);
          }
          m.cyl(0, 0, 0.44, 3, 3, 1, c.team);
        });
      }
      m.box(s * 11, 11.8, 1, 7.6, 18, 6.9, c.deep, s * 0.32);
      m.wedge(s * 11, 11.8, 4, 8.53, 16.5, 5.62, c.white, s * 0.32, -0.16);
      m.ball(s * 13.66, 20, -0.18, 5.5, 5.8 + m.move * 4.3, 4.65, c.glow);
      m.rod(s * 18, 10, 0, s * 20, 20, -3, 2.2, c.steel);
      const x = s * 22 + 2.24 * Math.sin(1.3 * p.t + p.seed - 0.8);
      m.rod(s * 20, 20, -3, x, 28, -6, 1.3, c.team);
      m.ball(x, 28, -6, 1.6, 3, 1.6, c.glow);
      const swarmActive = p.fireSkillKey === 'swarm_missiles'
        ? (p.fireWeapon === 0 ? s < 0 : p.fireWeapon === 1 ? s > 0 : s === (p.fireIndex % 2 ? 1 : -1))
        : (p.fireSkillKey == null && s === (p.fireIndex % 2 ? 1 : -1));
      if (m.flash > 0 && swarmActive) m.ball(s * 17.1, -16.5, -8.6, 4.5, 7 * m.flash, 4.5, c.ice);
    }
    m.cyl(0, 0, 0, 27.4, 27.4, 10.4, c.team);
    m.cyl(0, 0, 0, 23, 23, 12.8, c.black);
    m.cyl(0, 0, 0, 18, 18, 13.4, c.glow);
    m.ball(0, 0, 0, 15.9, 15.9, 19 + 3 * pulse, c.dark);
    m.ball(0, 0, 0, 8 + 7 * pulse, 8 + 7 * pulse, 21.5 + 5 * pulse, c.glow);
    for (let i = 0; i < 8; i++) {
      const a = i * Math.PI / 4 + p.t * 0.37;
      const r = 9.75 + 1.36 * pulse;
      m.box(r * Math.sin(a), -r * Math.cos(a), 7, 6.77, 4.44, 3.13,
        i % 2 ? c.pale : c.deep, a + 0.27 + pulse * 0.73, 0.2);
      if (m.detail) m.box(r * Math.sin(a), -r * Math.cos(a), 8.63, 4.16, 0.79, 0.62,
        i % 2 ? c.mid : c.glow, a + 0.27 + pulse * 0.73, 0.2);
    }
  });
});

// Void Eye. A floating ground unit, with shutters opening around its lens.
Models3D.unit(30, 'void_eye', (m, p, c) => {
  const open = Math.max(0, 1 - p.chargeIn / 0.5, 1 - p.fireAge / 0.44);
  const height = 4.65 + 0.32 * Math.sin(2.6 * p.t + p.seed) + 0.45 * m.kick;
  m.group(0, 0, height, 0, 0.18 * m.move - 0.15 * m.kick, 0, () => {
    m.ball(0, 0, 0, 4.8, 6, 4.27, c.dark);
    // The ventral claw swings down from a separate pivot.
    m.rod(0, 2.2, -0.4, 0, 1.96, -2.9, 1.16, c.steel);
    m.group(0, 1.96, -2.9, 0, 0.14 * open - 0.04, 0, () => {
      m.wedge(0, -2.09, 0, 2.11, 5.27, 1.94, c.team);
      m.wedge(0, -5.33, 0.51, 0.86, 2.36, 1.03, c.deep, 0, -0.62);
      if (m.detail) {
        m.box(0, -2.64, -0.55, 1.13, 2.6, 0.57, c.black, 0, -0.12);
        m.cyl(0, -4.35, -0.08, 0.81, 0.81, 1.14, c.mid, 0, 0, Math.PI / 2);
      }
    });
    m.cone(0, -0.69, 1.21, 4.19, 2.79, 6.99, c.white, 0, 1.86);
    m.ball(0, 0.84, 1.44, 4.42, 4.1, 2.74, c.white);
    if (m.detail) {
      m.box(0, -0.4, 2.21, 1.27, 5.71, 0.59, c.deep, 0, 0.44);
      m.box(0, -1.31, 1.93, 0.48, 3.32, 0.47, c.glow, 0, 0.44);
      m.cyl(0, 0.6, 2.77, 1.91, 1.91, 0.45, c.steel);
      m.cyl(0, 0.6, 3.06, 1.18, 1.18, 0.32, c.glow);
      m.cyl(0, 2.83, 2.26, 2.03, 1.63, 0.66, c.steel, 0, 1.86);
      m.ball(0, 3.16, 2.35, 1.21, 0.91, 0.88, c.glow);
    }
    m.cyl(0, -2.38, -0.75, 3.1, 3.1, 0.9, c.deep, 0, 1.18);
    m.ball(0, -2.89, -0.96, 1.56 + open, 1.52 + open, 1.56 + open, c.glow);
    if (m.flash > 0) m.ball(0, -3.91, -1.44, 1.8, 4 * m.flash, 1.8, c.ice, 0, 0.38);
    for (const s of [-1, 1]) {
      m.wedge(s * 1.6, 2.9, -0.13, 1.61, 3.6, 2.47, c.pale, Math.PI + s * 0.17, -0.36);
      m.ball(s * 1.86, 3.47, -0.83, 1.05, 1.35, 1.5, c.glow);
      m.group(s * 1.7, 1, 0, s * open * 0.28, 0, s * open * 0.44, () => {
        m.wedge(s * 1.16, -0.97, 0.2, 2.04, 3.8, 2.83, c.team, s * 0.77, 0.3);
        m.wedge(s * 1.76, -3.38, -0.12, 1.64, 3.96, 1.88, c.team, -s * 0.32, 0.43);
        if (m.detail) {
          m.cyl(s * 2.19, -2.1, 0.28, 1.66, 1.66, 1.61, c.steel);
          m.cyl(s * 2.19, -2.1, 1.18, 1.21, 1.21, 0.41, c.pale);
          m.cyl(s * 2.19, -2.1, 1.42, 0.63, 0.63, 0.11, c.glow);
          m.rod(s * 2.15, -2.1, 0.82, s * 1.29, -5.16, -0.5, 0.25, c.glow);
          m.wedge(s * 1.16, -5.06, -0.81, 0.89, 1.91, 1.06, c.team, -s * 0.72, 0.44);
        }
      });
    }
  }, 0.90);
});

// Vortex. Opposed electrodes close around the discharge (solo r=9m medium mech).
Models3D.unit(31, 'vortex', (m, p, c) => {
  const pulse = discharge3D(p);
  const step = Math.PI * p.walk / 4;
  m.group(0, 0, 0, 0, 0, 0, () => {
    for (const s of [-1, 1]) {
      for (const end of [-1, 1]) {
        const foot = 0.76 + end * 1.86 + s * end * Math.sin(step) * 0.69 * m.move;
        const lift = 0.6 * m.move * Math.max(0, -s * end * Math.cos(step));
        m.rod(s, end + 0.76, 2, s * 3.15, foot, 2.72 + lift, 0.85, c.steel);
        m.rod(s * 3.15, foot, 2.72 + lift, s * 3.53, foot, 0.4 + lift, 0.77, c.white);
        m.box(s * 3.53, foot, 0.43 + lift, 1.09, 1.45, 0.86, c.team);
        m.wedge(s * 3.46, foot, 1.74 + lift, 1.43, 2.74, 1.87, c.pale, 0, Math.PI / 2, -s * 0.19);
        if (m.detail) {
          m.ball(s * 3.15, foot, 2.72 + lift, 1.17, 1.21, 1.23, c.mid);
          m.cyl(s * 3.6, foot, 2.72 + lift, 0.81, 0.81, 0.39, c.gold, 0, 0, Math.PI / 2);
          m.cyl(s * 3.39, foot, 1.08 + lift, 1.07, 1.07, 0.6, c.dark);
        }
      }
    }
    m.group(0, 0, 2.22, 0, 0, 0, () => {
      m.cyl(0, 0.48, 0, 4.48, 4.48, 2.4, c.dark);
      m.cone(0, 0.48, 1.22, 4.8, 4.8, 1.84, c.white);
      m.cyl(0, 0.48, 2.17, 2.5, 2.5, 0.27 + pulse, c.glow);
      m.ball(0, 0.48, 2.45 + pulse * 0.5, 1.21, 1.21, 0.72, c.glow);
      if (m.detail) {
        m.cyl(0, 0.48, 2.34 + pulse * 0.5, 1.77, 1.77, 0.32, c.dark);
        m.box(0, -1.76, 0.79, 2.71, 1.26, 1.2, c.team);
        m.box(0, -2.4, 0.76, 1.99, 0.31, 0.54, c.ice);
      }
      for (const s of [-1, 1]) {
        m.wedge(s * 1.52, -0.2, 0.87, 2.72, 2.42, 1.6, c.pale, -s * 0.36, 0.39, s * 0.18);
        m.cyl(s * 1.36, 2.36, 1.24, 1.31, 1.31, 2.54, c.deep, 0, -0.31);
        for (let i = 0; i < 3; i++) {
          m.cyl(s * 1.36, 2.31 + i * 0.19, 1.12 + i * 0.51, 1.72, 1.72, 0.26, pulse > i * 0.27 ? c.glow : c.mid, 0, -0.31);
        }
        const tip = s * (1.81 - pulse * 1.13);
        m.rod(s * 1.29, -0.33, 0, s * 2.81, -2.2, 0, 1.41, c.team);
        m.rod(s * 2.81, -2.2, 0, tip, -3.95, pulse * 0.6, 0.97, c.pale);
        m.ball(tip, -3.95, pulse * 0.6, 1.18, 1.32, 1.18, c.glow);
        if (m.detail) {
          m.cyl(s * 1.36, 2.82, 2.58, 1.28, 1.28, 0.33, c.gold, 0, -0.31);
          m.cyl(s * 1.36, 2.93, 2.79, 0.7, 0.7, 0.22, c.glow, 0, -0.31);
          m.wedge(s * 2.81, -2.2, 0, 1.92, 2.54, 2.03, c.team, -s * 0.3);
          m.wedge(s * (2.81 - 0.54 * pulse), -2.97, 0.27, 1.25, 2.76, 1.71, c.deep, -s * (0.31 + pulse * 0.52));
          m.rod(s * 2.81, -2.2, 0.63, tip, -3.95, pulse * 0.6 + 0.39, 0.3, c.gold);
        }
        if (pulse > 0.46) m.rod(tip, -3.95, pulse * 0.6, 0, -4.59, Math.sin(p.t * 77), 0.39, c.ice);
      }
    });
  }, 1.98);
});

// Centurion braces the long right arm across the body. The shield hangs
// low on the opposite side from the high, forward-raked lance carrier.
Models3D.unit(32, 'centurion', (m, p, c) => {
  const phase = p.walk * Math.PI / 7;
  const stride = Math.sin(phase) * m.move;
  const brace = Math.max(m.kick, 1 - p.chargeIn / 0.25);
  const settle = 0.09 * (1 - m.move) * Math.sin(p.t * 2.24 + p.seed);
  const waist = 11.36 + settle + 0.4 * Math.cos(2 * phase) * m.move - 0.42 * brace;
  const copper = '#e3ac82';
  const half = Math.PI / 2;

  // The idle pose is staggered, one foot set back as a kickstand. Solve
  // the knee forward of the hip-to-ankle line so both shin plates hinge.
  for (const s of [-1, 1]) {
    const x = s * (3.35 + 0.68 * (1 - m.move));
    const d = s * (4.52 * (1 - m.move) + 4.18 * stride);
    const lift = 2.04 * Math.max(0, -s * Math.cos(phase)) * m.move;
    const ankle = 1.89 + lift;
    const rise = waist - ankle;
    const bend = Math.sqrt(Math.max(0, 6.1 ** 2 / (d * d + rise * rise) - 0.25));
    const kneeD = d / 2 - rise * bend;
    const kneeH = ankle + rise / 2 - d * bend;
    m.group(x, d, lift, s * (0.18 + 0.22 * (1 - m.move)), 0, 0, () => {
      m.box(0, -0.72, 0.47, 3.89, 7.55, 0.94, c.dark);
      m.wedge(0, -2.54, 0.88, 4.51, 5.34, 1.72, c.team, 0, 0.13);
      m.wedge(0, -1.79, 1.65, 3.56, 4.2, 1.87, c.white, 0, 0.27);
      m.keel(0, 2.53, 2.16, 3.83, 4.23, 2.29, c.team, Math.PI, -0.53);
      m.cyl(0, 0, 1.92, 2.11, 2.11, 4.29, c.black, 0, 0, half);
      if (m.detail) {
        m.box(0, -4.21, 0.91, 3.38, 1.91, 0.94, c.team, 0, -0.44);
        m.cyl(s * 2.1, 0, 1.92, 1.6, 1.6, 0.45, c.mid, 0, 0, half);
        m.box(0, -2.24, 2.29, 3.38, 0.67, 0.47, c.pale, 0, 0.27);
      }
    });
    m.rod(x, 0, waist, x, kneeD, kneeH, 3.33, c.steel);
    m.rod(x, kneeD, kneeH, x, d, ankle, 2.85, c.dark);
    const upper = Math.atan2(waist - kneeH, -kneeD);
    const lower = Math.atan2(kneeH - ankle, kneeD - d);
    m.wedge(x, kneeD * 0.5, (waist + kneeH) / 2, 4.81, 5.59, 4.84, c.pale, 0, upper);
    m.group(x, (d + kneeD) / 2, (ankle + kneeH) / 2, 0, lower, 0, () => {
      m.wedge(0, 0, 0.06, 5.02, 5.62, 4.24, c.white);
      if (m.detail) {
        m.keel(s * 1.43, 0.08, 1.1, 3.57, 5.75, 3.02, c.pale, 0.14 * s);
        m.wedge(s * 1.89, 1.67, 0.21, 1.36, 3.26, 2.47, c.steel, 0.14 * s);
        m.box(s * 2.39, -0.52, 1.18, 0.32, 2.06, 0.47, c.gold, s * 0.14);
        m.rod(0, -2.2, -1.32, 0, 2.45, -2.21, 0.91, c.mid);
      }
    });
    m.cyl(x, kneeD, kneeH, 3.64, 3.64, 5.15, c.dark, 0, 0, half);
    m.wedge(x, kneeD - 1.25, kneeH, 4.54, 3.82, 3.91, c.pale, 0, -0.31);
    if (m.detail) {
      m.cyl(x + s * 2.69, kneeD, kneeH, 2.54, 2.54, 0.52, c.steel, 0, 0, half);
      m.cyl(x + s * 3, kneeD, kneeH, 1.62, 1.62, 0.24, c.mid, 0, 0, half);
      m.rod(x + s * 1.46, kneeD, kneeH, x + s * 1.22, 1.42, waist, 0.71, c.mid);
      m.keel(x, kneeD - 2.24, kneeH + 0.93, 4.66, 3.93, 1.93, c.white, 0, 0.41);
    }
    m.wedge(s * 3.58, 0.14, waist - 0.47, 4.96, 6.31, 4.42, c.white, 0, 0.31, s * 0.62);
    m.keel(s * 2.63, -2.65, waist - 1.05, 4.41, 6.64, 3.39, c.pale, s * 0.19, 1.04);
  }
  m.cyl(0, 0, waist, 7.41, 6.93, 3.46, c.black);
  m.wedge(0, -2.72, waist - 1.27, 3.16, 4.46, 2.63, c.steel, 0, 1.19);

  const cs = Sprites.centurionState(p);
  const lerp = (a, b, t) => a + (b - a) * t;
  const torsoBaseYaw = cs.isMelee
    ? lerp(cs.dualDrop ? 0 : 0.16 - 0.06 * stride, 0, Sprites.ease(Math.min(1, cs.rawBlend / 0.3))) + cs.torsoYaw
    : (cs.isDual ? 0 : 0.16 - 0.06 * stride);
  const torsoPitch = 0.06 + (cs.striking
    ? (cs.move === 3 ? -cs.windup * 0.14 + cs.drive * 0.24 : cs.move === 2 ? -cs.windup * 0.12 + cs.drive * 0.14 : cs.drive * 0.12)
    : (cs.isMelee ? 0 : -0.06 * m.kick));

  m.group(0, 0.24, waist, p.turret + torsoBaseYaw, torsoPitch, -0.045, () => {
    // Tapered breastplate, sunken visor and swept crest.
    m.cone(0, 0, 4.24, 10.12, 7.31, 7.4, c.dark, 0, Math.PI);
    m.wedge(0, -2.89, 5.04, 9.79, 5.72, 6.39, c.pale, 0, 0.39);
    m.wedge(0, -4.67, 4.76, 3.86, 3.37, 3.08, c.steel, 0, 0.32, 0.79);
    m.box(0, -6.13, 4.27, 1.41, 0.51, 1.41, c.glow, 0, 0.37, 0.79);
    m.cyl(0, -1.84, 7.1, 4.41, 4.41, 2.81, c.black);
    m.wedge(0, -2.76, 8.52, 4.21, 4.91, 3.74, c.team, 0, 0.19);
    m.keel(0, -2.13, 9.82, 1.96, 6.72, 1.89, c.deep, 0, 0.37);
    m.box(0, -4.61, 7.58, 2.71, 1.36, 1.41, c.black, 0, 0.18);
    m.box(0, -5.31, 7.62, 2.14, 0.24, 0.39, c.glow, 0, 0.18);
    for (const s of [-1, 1]) {
      m.keel(s * 2.49, -2.69, 6.1, 4.86, 6.97, 4.37, c.white, -s * 0.49, 0.35, s * 0.32);
      m.rod(s * 2.7, 0, 6.17, s * 6.54, 0, 6.7, 3.17, c.steel);
      // Independently banked, split shoulder rings.
      m.group(s * 6.04, 0, 6.99 - 0.41 * s, 0.17 * s, 0.23 + 0.13 * s, s * 0.32, () => {
        m.cyl(0, 0, 0, 6.66, 6.66, 3.93, c.dark, 0, 0, half);
        m.cyl(1.9 * s, 0, 0, 7.1, 7.1, 1.6, c.team, 0, 0, half);
        m.cyl(2.73 * s, 0, 0, 4.97, 4.97, 0.68, c.deep, 0, 0, half);
        m.wedge(s * 2.57, -2.12, 0.12, 2.66, 8.83, 3.47, c.team, -s * 0.1, -0.31);
        m.keel(s * 2.39, -2.86, 1.31, 2.73, 7.23, 2.35, c.team, -s * 0.1, -0.11);
        if (m.detail) {
          m.cyl(-s * 0.37, 0, 0, 6.89, 6.89, 0.6, c.mid, 0, 0, half);
          for (const dx of [-1.47, 0.56]) {
            m.wedge(dx * s, -0.91, 2.62, 1.71, 6.16, 2.52, c.team, 0, 0.18);
            m.wedge(dx * s, -3.34, 1.16, 1.82, 3.64, 1.45, c.team, 0, 1);
          }
          m.box(s * 3.39, -2.48, 0.71, 0.57, 5.86, 0.78, c.deep, -s * 0.1, -0.31);
          m.cyl(3.1 * s, 0.29, -0.54, 2.37, 2.37, 0.58, c.mid, 0, 0, half);
          m.cyl(3.45 * s, 0.29, -0.54, 1.36, 1.36, 0.4, c.steel, 0, 0, half);
          m.box(s * 2.33, -5.86, 1.06, 1.27, 0.63, 1.13, c.mid, 0, -0.3);
          m.wedge(s * 1.17, -3.39, 0.86, 1.31, 3.25, 1.41, c.team, -s * 0.24, 0.92);
        }
      }, 0.91);
      if (m.detail) {
        m.wedge(s * 1.33, -4.17, 7.34, 1.45, 2.58, 1.42, c.pale, -s * 0.44, 0.12);
        m.rod(2.92 * s, 0.98, 1.17, 3.9 * s, 0.83, 5.48, 1.04, c.mid);
        m.wedge(s * 1.56, -2.58, 2.17, 3.51, 4.17, 2.2, c.white, -s * 0.29, 0.63);
        m.wedge(s * 2.97, 1.69, 8.31, 1.27, 5.63, 1.74, c.mid, s * 0.19, 0.43);
        m.box(s * 1.67, -4.73, 5.46, 0.69, 1.26, 3.19, c.steel, 0, 0.09, s * 0.68);
      }
    }

    const drawKiteShield3D = (bashFx = 0) => {
      m.wedge(0, 0, -2.35, 9.39, 11.82, 4.28, c.deep, 0, half);
      m.wedge(0, 0, 4.56, 9.73, 5.82, 4.56, c.team, 0, -half);
      m.box(0, 1.74, 0.54, 2.12, 1.42, 13.91, c.steel);
      if (m.detail) {
        for (const s of [-1, 1]) {
          m.wedge(s * 2.28, 1.55, -1.8, 3.38, 11.52, 1.84, c.team, 0, half, s * 0.13);
          m.box(s * 2.64, 2.23, 3.44, 2.03, 0.44, 2.62, c.pale);
        }
        m.wedge(0, 2.57, 1.32, 1.31, 9.72, 0.53, c.glow, 0, half);
      }
      if (bashFx > 0.12) {
        m.ball(0, 3.6, 0.8, 6.2 * bashFx, 2.8 * bashFx, 9.4 * bashFx, c.glow);
        m.ball(0, 4.2, 0.8, 3.6 * bashFx, 1.8 * bashFx, 5.8 * bashFx, c.hot);
      }
    };

    const drawAutocannon3D = (firing) => {
      m.cyl(0, -3.13, 0, 3.11, 3.11, 9.18, c.team, 0, half);
      m.cyl(0, -7.87, 0, 1.59, 1.59, 16.11, c.black, 0, half);
      m.cyl(0, -4.68, 0, 4.51, 4.51, 2.06, c.deep, 0, half);
      m.cyl(0, -4.68, 0, 4.61, 4.61, 1.09, firing && m.kick ? c.hot : c.gold, 0, half);
      for (const s of [-1, 1]) m.wedge(s * 1.11, -9.02, 0, 1.36, 8.66, 3.27, c.team, 0, 0, 0.17 * s);
      m.cyl(0, -13.56, 0, 2.91, 2.91, 0.84, c.pale, 0, half);
      m.cyl(0, -15.9, 0, 2.08, 2.08, 2.58, c.team, 0, half);
      m.cyl(0, -17.22, 0, 1.27, 1.27, 0.18, c.black, 0, half);
      if (m.detail) {
        m.box(0, -8.09, 0.94, 0.47, 4.57, 0.97, firing && m.kick ? c.glow : c.mid);
        m.wedge(0, -11.36, 0.4, 2.77, 2.87, 2.18, c.team);
        for (const s of [-1, 1]) {
          m.keel(s * 1.36, -8.17, 0.47, 1.51, 7.02, 2.72, c.deep, -s * 0.08, 0.13);
          m.box(s * 1.09, -15.9, 0, 0.31, 2.73, 0.41, c.deep);
        }
        for (let i = 0; i < 12; i++) {
          const angle = i * Math.PI / 6;
          m.box(2.29 * Math.sin(angle), -4.68, 2.29 * Math.cos(angle), 0.55, 1.43, 0.41, c.team, 0, 0, angle);
        }
      }
      if (firing && m.flash > 0) m.ball(0, -18.04, 0, 2.86, 8.66 * m.flash, 2.86, c.hot);
    };

    // Native `BoneTech_AZJ_*` two-section folding hydraulic pile-bunker:
    // Front armored launcher (`root01`/`root002`) with team cages, silver side
    // plates, yellow-black hazard breech and dark conical muzzle collar; rear
    // hinged dark-gunmetal cylindrical recoil chamber (`root03`/`root04`) with
    // side team actuator pod and plunging bronze rammer tail (`paoguan005`).
    const drawPileBunker3D = (unfold, piston, showFx) => {
      const ext = piston * 10.6;
      // Front armored launcher body (origin near hand grip, muzzle along -y)
      m.cyl(0, -2.6, 0, 3.1, 3.1, 11.4, c.dark, 0, half);
      for (const s of [-1, 1]) {
        m.box(s * 1.95, -2.8, 0, 1.35, 9.2, 3.7, c.team);
        m.box(s * 2.48, -2.5, 0, 0.52, 6.2, 2.0, c.pale);
        if (m.detail) {
          m.wedge(s * 1.65, -3.2, 1.85, 1.2, 8.0, 1.2, c.team);
          m.wedge(s * 1.65, -3.2, -1.85, 1.2, 8.0, 1.2, c.deep, 0, Math.PI);
          m.box(s * 2.66, -2.5, 0, 0.24, 4.6, 0.65, c.steel);
        }
      }
      // Top dorsal rib & rear breech with yellow-black hazard warning collar
      m.box(0, -2.8, 1.7, 2.0, 8.6, 0.9, c.steel);
      m.box(0, 2.6, 0, 3.75, 2.3, 3.75, c.black);
      m.box(0, 2.6, 0, 3.95, 1.25, 2.85, c.gold);
      if (m.detail) {
        for (const dy of [-0.36, 0, 0.36]) m.box(0, 2.6 + dy, 0, 4.06, 0.2, 2.95, c.black);
      }
      // Stepped conical dark-steel muzzle collar
      m.cyl(0, -8.8, 0, 3.55, 3.55, 1.4, c.steel, 0, half);
      m.cone(0, -10.3, 0, 3.25, 3.25, 1.9, c.dark, 0, half);
      // Exposed copper breech stub visible only when folded on back
      if (unfold < 0.85) {
        const stub = (1 - unfold) * 5.2;
        m.cyl(0, 3.8 + stub * 0.5, 0, 1.85, 1.85, stub + 0.6, copper, 0, half);
      }
      // Front bronze piercing stake (`paoguan003` + `paoguan006`)
      if (ext > 0.15) m.cyl(0, -10.8 - ext * 0.5, 0, 1.95, 1.95, ext + 1.0, copper, 0, half);
      m.cone(0, -12.6 - ext, 0, 2.05, 2.05, 3.6, copper, 0, half);
      if (showFx && piston > 0.12) {
        m.cone(0, -13.6 - ext, 0, 4.8 * piston, 4.8 * piston, 8.6 * piston, c.glow, 0, half);
        m.ball(0, -14.2 - ext, 0, 2.9 * piston, 6.2 * piston, 2.9 * piston, c.hot);
      }
      if (showFx && cs.cleaveFlash > 0.12) {
        m.ball(0, -13.2, 0, 5.2 * cs.cleaveFlash, 4.2 * cs.cleaveFlash, 3.4 * cs.cleaveFlash, c.glow);
      }

      // Hinged rear cylindrical hydraulic recoil chamber (`root03`/`root04`)
      // Folded (unfold=0): pitched 180° parallel above/behind front launcher.
      // Unfolded (unfold=1): collinear behind breech (+y), enclosing `paoguan005`.
      m.group(0, 3.6, 3.55 * (1 - unfold), 0, (1 - unfold) * Math.PI, 0, () => {
        m.cyl(0, 4.5, 0, 3.05, 3.05, 8.8, c.dark, 0, half);
        m.cyl(0, 10.1, 0, 3.85, 3.85, 3.0, c.steel, 0, half);
        m.cyl(0, 11.9, 0, 3.55, 3.55, 0.9, c.black, 0, half);
        // Side-mounted red armored actuator pod + mechanical hinge link
        m.box(1.95, 3.9, 0.4, 2.0, 5.0, 2.5, c.team);
        if (m.detail) {
          m.box(2.65, 3.9, 0.4, 0.72, 3.5, 1.45, c.deep);
          for (const dy of [1.8, 4.6, 7.2]) m.cyl(0, dy, 0, 3.35, 3.35, 0.48, c.black, 0, half);
          m.cyl(0, 10.1, 0, 4.02, 4.02, 0.6, c.dark, 0, half);
        }
        // Rear bronze rammer tail (`paoguan005`): protrudes at rest, plunges flush into breech on fire!
        const tailLen = Math.max(0.5, 5.6 * (1 - piston * 0.90));
        m.cyl(0, 12.1 + tailLen * 0.5, 0, 1.85, 1.85, tailLen, copper, 0, half);
        m.cyl(0, 12.1 + tailLen + 0.12, 0, 1.55, 1.55, 0.24, c.black, 0, half);
        // Folded front stub of the parallel chamber visible on back mount
        if (unfold < 0.85) {
          const frontStub = (1 - unfold) * 2.8;
          m.cyl(0, -frontStub * 0.5, 0, 1.82, 1.82, frontStub + 0.4, copper, 0, half);
        }
        // Native `fire_01` reverse exhaust blast out the rear breech on stake fire
        if (showFx && piston > 0.15) {
          m.cone(0, 14.8 + 2.4 * piston, 0, 3.1 * piston, 3.1 * piston, 6.8 * piston, c.hot, 0, -half);
          m.ball(0, 13.0, 0, 2.6 * piston, 2.6 * piston, 2.6 * piston, c.glow);
        }
      });
    };

    // Spine pack & left shoulder homing missile pod (skill 32004, aligned collinearly).
    m.box(0, 3.48, 5.41, 7.53, 3.79, 9.31, c.steel);
    m.rod(-1.36, 3.17, 7.73, -3.78, 4.06, 12.88, 2.13, c.mid);
    m.group(-3.78, 4.06, 12.88, -torsoBaseYaw, 0.12 - 0.05 * stride, 0.08, () => {
      m.cyl(0, 0, 0, 2.78, 2.78, 3.91, c.black, 0, 0, half);
      m.wedge(0, 0.16, 1.4, 3.32, 4.87, 3.04, c.team, Math.PI, 0.12);
      m.box(0, 0.16, -1.47, 2.14, 1.68, 3.69, c.pale);
      if (m.detail) {
        m.wedge(0, -1.05, 2.67, 1.1, 2.46, 0.91, c.deep);
        for (const s of [-1, 1]) {
          m.wedge(1.44 * s, -0.73, 0.26, 1.19, 3.53, 3.54, c.team, s * 0.11, -0.24);
          m.cyl(2.07 * s, 0.27, -0.48, 1.03, 1.03, 0.53, c.mid, 0, 0, half);
          m.box(0.72 * s, -1.13, -0.73, 0.67, 0.87, 1.29, c.white);
        }
      }
      if (p.fireSkillKey === 'homing_missile' && m.flash > 0) m.ball(0, -2.8, 0.4, 2.4 * m.flash, 4.6 * m.flash, 2.4 * m.flash, c.hot);
    });

    // Right shoulder hinged back pylon (stays on back even after melee deployment).
    m.rod(3.21, 2.68, 5.72, 4.71, 5.65, 13.82, 3.28, c.dark);
    m.wedge(4.47, 4.78, 11.72, 4.91, 9.81, 4.46, c.team, 0, -1.26);
    if (!cs.armHeld) {
      // Folded pile-bunker on back rack; during transformation swings outboard and hinges open 180°.
      const rx = lerp(5.62, 10.2, cs.rackSwing);
      const ry = lerp(7.42, 0.8, cs.rackSwing);
      const rz = lerp(10.59, 5.6, cs.rackSwing);
      const ryaw = lerp(-0.27, 0.55, cs.rackSwing);
      const rpitch = lerp(-0.99 + 0.043 * stride + settle * 0.12, 0.55, cs.rackSwing);
      m.group(rx, ry, rz, ryaw, rpitch, -0.06 * (1 - cs.rackSwing), () => {
        drawPileBunker3D(cs.rackUnfold, 0, false);
      });
    }

    // Left kite shield: stowed on back-left (shieldArm=0), sweeping around left
    // shoulder during transformation, then braced upright on left forearm in melee.
    if (cs.shieldArm <= 0) {
      m.group(-3.61, 5.63, 3.87, -0.34, 0.2, 0.08, () => drawKiteShield3D(0));
    } else if (!cs.armHeld && cs.shieldArm < 1) {
      const sa = cs.shieldArm;
      const sx = lerp(-3.61, -10.4, sa) - Math.sin(Math.PI * sa) * 3.4;
      const sy = lerp(5.63, -4.4, sa);
      const sz = lerp(3.87, 3.4, sa) + Math.sin(Math.PI * sa) * 3.6;
      const syaw = lerp(-0.34, Math.PI + 0.92, sa);
      m.group(sx, sy, sz, syaw, lerp(0.2, 0.08, sa), 0.08, () => drawKiteShield3D(0));
    }

    if (cs.isMelee) {
      // Stage 1 (0..0.34): autocannon(s) swung outward and dropped during gun toss.
      if (cs.showGun && cs.gunFade > 0.04) {
        const drop = cs.gunDrop;
        const sc = cs.gunFade;
        if (cs.dualDrop) {
          for (const s of [-1, 1]) {
            const gx = s * (7.6 + drop * 7.8);
            const gy = -1.56 - drop * 2.2;
            const gz = 2.37 - drop * 9.5;
            m.rod(s * 6.12, 0, 5.31, s * (7.5 + drop * 2.8), -1.67 + drop * 1.5, 2.38 - drop * 1.4, 3.4, c.dark);
            m.group(gx, gy, gz, s * drop * 1.1, 0.1 + drop * 1.05, s * drop * 0.6, () => drawAutocannon3D(false), sc);
          }
        } else {
          m.rod(6.12, 0, 5.31, 6.42 + drop * 3.2, -1.67 + drop * 1.8, 2.38 - drop * 1.2, 3.5, c.dark);
          m.group(6.39 + drop * 8.4, -1.56 - drop * 2.0, 2.37 - drop * 9.2, lerp(-0.62, 1.15, drop), 0.14 + drop * 1.1, drop * 0.5, () => drawAutocannon3D(false), sc);
          // Left support arm releases foregrip and draws back toward shield catch
          m.rod(-6.11, 0, 5.85, lerp(-6.27, -8.4, drop), lerp(-2.46, -2.0, drop), lerp(1.27, 3.2, drop), 3.2, c.dark);
        }
      }

      // Left arm & giant kite shield (upright flank guard in MeleeIdle, dynamic
      // counterweight on thrusts, and full-body forward shield bash on Move 2).
      if (cs.armHeld || cs.shieldArm >= 1) {
        let sx = -9.6, sy = -5.2, sz = 3.0, syaw = Math.PI + 0.78, spitch = 0.08;
        if (cs.striking) {
          const { move, windup, drive } = cs;
          if (move === 0 || move === 3) {
            sx = -9.6 + windup * 1.8 - drive * 3.2;
            sy = -5.2 + windup * 1.8 - drive * 0.8;
            sz = 3.0 + windup * 1.2 + drive * 3.6;
            syaw = Math.PI + 0.78 - windup * 0.2 + drive * 0.45;
          } else if (move === 1) {
            sx = -9.6 + windup * 1.8 - drive * 4.4;
            sy = -5.2 - windup * 0.6 - drive * 1.4;
            sz = 3.0 + drive * 2.8;
            syaw = Math.PI + 0.78 - windup * 0.25 + drive * 0.55;
          } else {
            // Move 2 (MeleeAttack_03): windup raises shield high-left; drive extends left arm
            // wide-left while torso twists +60° right, slamming the shield straight ahead!
            sx = -9.6 - windup * 3.4 - drive * 8.4;
            sy = -5.2 + windup * 1.4 - drive * 3.4;
            sz = 3.0 + windup * 7.6 + drive * 2.4;
            syaw = Math.PI + 0.78 + windup * 0.30 - drive * 1.78;
            spitch = 0.08 - windup * 0.42 + drive * 0.14;
          }
        }
        m.rod(-6.11, 0, 5.85, sx * 0.86, sy * 0.72, sz + 0.4, 3.2, c.dark);
        m.wedge(sx * 0.84, sy * 0.70, sz + 0.6, 3.6, 5.4, 3.4, c.white, 0.28, 0.45);
        m.group(sx, sy, sz, syaw, spitch, 0.08, () => drawKiteShield3D(cs.bashFlash));
      }

      // Right arm & unfolded heavy hydraulic pile-bunker (after hand-off at 0.58).
      // Torso-local coordinates align with native `Bone_Pivot_ctl` telemetry so that
      // twisting the torso -51°..-55° left aims the thrust straight down the centerline.
      if (cs.armHeld) {
        let wx = lerp(10.2, 9.2, cs.armSettle);
        let wy = lerp(0.8, 3.4, cs.armSettle);
        let wz = lerp(5.6, 4.8, cs.armSettle);
        let wyaw = lerp(0.55, 0.57, cs.armSettle);
        let wpitch = lerp(0.55, 0.76, cs.armSettle);
        if (cs.striking) {
          const { move, windup, drive } = cs;
          if (move === 0) {
            // Move 0 (MeleeAttack_01): pull back-right & level -> torso -51° left + local_yaw +41°
            // drives the pile-bunker straight forward across centerline!
            wx = 9.2 + windup * 3.8 + drive * 2.0;
            wy = 3.4 + windup * 5.8 - drive * 6.4;
            wz = 4.8 + windup * 2.6 + drive * 2.2;
            wyaw = 0.57 - windup * 0.96 + drive * 0.15;
            wpitch = 0.76 - windup * 0.70 - drive * 0.58;
          } else if (move === 1) {
            // Move 1 (MeleeAttack_02): drop low-back -> rising diagonal uppercut sweep!
            wx = 9.2 + windup * 2.4 + drive * 2.2;
            wy = 3.4 + windup * 4.6 - drive * 9.2;
            wz = 4.8 - windup * 3.4 + drive * 0.6;
            wyaw = 0.57 - windup * 0.48 - drive * 0.69;
            wpitch = 0.76 - windup * 0.42 - drive * 1.42;
          } else if (move === 2) {
            // Move 2 (MeleeAttack_03): counterbalance during giant shield bash!
            wx = 9.2 + windup * 0.8 - drive * 3.0;
            wy = 3.4 + windup * 2.0 - drive * 6.8;
            wz = 4.8 + windup * 0.6 + drive * 4.4;
            wyaw = 0.57 - windup * 0.64 - drive * 0.22;
            wpitch = 0.76 - windup * 0.22 - drive * 0.04;
          } else {
            // Move 3 (MeleeAttack_05/Low): high raise -> lunging downward pile-bunker slam!
            wx = 9.2 + windup * 2.8 + drive * 5.2;
            wy = 3.4 + windup * 1.4 - drive * 8.4;
            wz = 4.8 + windup * 4.6 + drive * 0.4;
            wyaw = 0.57 - windup * 0.62 - drive * 0.08;
            wpitch = 0.76 - windup * 0.42 - drive * 0.08;
          }
        }
        m.rod(6.12, 0, 5.31, wx, wy, wz + 0.4, 3.5, c.dark);
        m.wedge(lerp(6.12, wx, 0.65), lerp(0, wy, 0.65), lerp(5.31, wz, 0.65), 3.4, 5.2, 3.4, c.white, wyaw * 0.5, wpitch * 0.4);
        m.group(wx, wy, wz, wyaw, wpitch, 0, () => {
          drawPileBunker3D(1, cs.piston, cs.striking);
        });
      } else if (!cs.showGun) {
        // Right arm reaches up toward the unfolding back rack between gun drop & catch
        const reach = Sprites.ease(Math.min(1, Math.max(0, (cs.rawBlend - 0.30) / 0.28)));
        m.rod(6.12, 0, 5.31, lerp(9.4, 10.2, reach), lerp(-0.8, 0.8, reach), lerp(3.4, 5.6, reach), 3.4, c.dark);
        m.wedge(lerp(8.2, 9.0, reach), lerp(-0.4, 0.5, reach), lerp(4.2, 5.5, reach), 3.4, 5.0, 3.2, c.white, 0.4, 0.3);
      }
    } else if (cs.isDual) {
      // DUAL-WIELD MODE (32001 right + 32003 left): twin forward-pointing heavy autocannons.
      const rightFiring = p.fireSkillKey == null || p.fireSkillKey === 'main';
      const leftFiring = p.fireSkillKey === 'dual_wield';
      const rightRecoil = rightFiring ? 1.54 * m.kick : 0;
      const leftRecoil = leftFiring ? 1.54 * m.kick : 0;
      for (const [s, rec, firing] of [[-1, leftRecoil, leftFiring], [1, rightRecoil, rightFiring]]) {
        m.rod(s * 6.12, 0, 5.31, s * 7.5, -1.67 + rec, 2.38, 3.73, c.dark);
        m.group(s * 7.6, -1.56 + rec, 2.37, 0, 0.1 - 0.077 * brace, 0, () => drawAutocannon3D(firing));
      }
    } else {
      // DEFAULT RANGED MODE: off hand closes round the front grip as the gun arm aims collinearly (0° net yaw).
      const gunShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
      const recoil = gunShot ? 1.54 * m.kick : 0;
      const hold = 0.22 * stride + 0.2 * brace;
      m.rod(-6.11, 0, 5.85, -5.8, -2.8, 1.5, 3.31, c.dark);
      m.wedge(-5.95, -2.0, 3.4, 3.82, 5.68, 3.77, c.pale, 0, 1.14);
      m.rod(-5.8, -2.8, 1.5, 5.1, -8.4 + recoil, 2.0 + hold, 2.03, c.dark);
      m.wedge(-0.3, -5.6 + recoil * 0.5, 1.9 + hold, 3.1, 10.2, 3.2, c.white, 1.07, -0.04);
      m.box(4.8, -8.2 + recoil, 2.05 + hold, 2.9, 2.7, 2.6, c.pale, 0.75);
      if (m.detail) {
        m.wedge(-0.5, -6.3 + recoil * 0.5, 1.92 + hold, 0.91, 6.4, 1.67, c.team, 1.07, -0.04);
        for (let i = 0; i < 3; i++) m.box(4.3 + i * 0.72, -9.3 + recoil, 1.95 + hold, 0.65, 1.53, 1.96, c.steel, 0.22);
      }
      m.rod(6.12, 0, 5.31, 6.42, -1.67 + recoil, 2.38, 3.73, c.dark);
      m.group(6.39, -1.56 + recoil, 2.37, -torsoBaseYaw, 0.04 * (1 - brace), 0, () => drawAutocannon3D(gunShot));
    }
  });
});

// Spider Mine. Four short strokes a cycle, with a compact low disc drum.
Models3D.unit(1002, 'spider_mine', (m, p, c) => {
  const phase = p.walk * Math.PI;
  const armed = Math.max(discharge3D(p), m.kick);
  const hip = 1.12 + Math.cos(2 * phase) * 0.12 * m.move + armed * 0.24;
  for (const s of [-1, 1]) {
    for (const end of [-1, 1]) {
      const d = end * 1.66 + Math.sin(phase) * end * s * m.move * 0.46;
      const lift = Math.max(0, -Math.cos(phase) * end * s) * 0.55 * m.move;
      m.rod(s * 0.42, end * 0.42, hip, s * 1.38, d * 0.83, 1.68 + lift, 0.42, c.steel);
      m.rod(s * 1.38, d * 0.83, 1.68 + lift, s * 1.94, d, 0.32 + lift, 0.38, c.deep);
      m.wedge(s * 1.73, d, 0.95 + lift, 0.78, 1.85, 0.62, c.white, s * end * 0.53, 1.15 / end);
      m.box(s * 1.93, d, 0.18 + lift, 0.64, 0.93, 0.36, c.dark, s * end * 0.53);
      if (m.detail) {
        m.ball(s * 1.38, d * 0.83, 1.68 + lift, 0.54, 0.54, 0.54, c.gold);
        m.box(s * 1.66, d, 1.54 + lift, 0.51, 0.55, 0.27, c.ice, s * end * 0.53);
      }
    }
  }
  const lid = hip + 1.72 + 0.30 * armed;
  m.cyl(0, 0, hip + 0.2, 2.0, 2.0, 0.62, c.dark);
  m.cyl(0, 0, hip + 0.68, 2.48, 2.48, 0.52, c.team);
  m.cyl(0, 0, hip + 1.2, 2.28, 2.28, 0.58, c.white);
  m.cyl(0, 0, hip + 1.56, 2.05, 2.05, 0.2 + 0.52 * armed, armed > 0.25 ? c.hot : c.black);
  m.cyl(0, 0, lid, 2.52, 2.52, 0.28, c.team);
  if (m.detail) {
    m.box(0, -1.12, hip + 0.72, 0.96, 0.41, 0.45, c.black);
    m.box(0, -1.35, hip + 0.72, 0.58, 0.14, 0.22, armed > 0.25 ? c.hot : c.glow);
    m.cyl(0, 0, lid + 0.14, 1.48, 1.48, 0.15, c.deep);
    m.box(0, 0, lid + 0.24, 0.24, 1.4, 0.16, c.team);
  }
});

// Mountain. The four pairs of pods cant up from a single traversing
// shoulder, with standalone arc cannons (3..6) aiming via weaponRotations.
Models3D.unit(2002, 'mountain', (m, p, c) => {
  const phase = Math.PI * p.walk / 8;
  const hip = 28.0 + 0.75 * m.move * Math.cos(2 * phase);
  for (const s of [-1, 1]) {
    const step = s * Math.sin(phase) * m.move;
    const lift = Math.max(0, -s * Math.cos(phase)) * 2.68 * m.move;
    const d = step * 3.75;
    const knee = -2 + d * 0.61;
    m.box(s * 12, d + 3, 1.52 + lift, 11.3, 13, 3.04, c.dark);
    for (const toe of [-1, 1]) {
      m.wedge(s * 12 + 3.53 * toe, d - 3.81, 2.16 + lift, 5.4, 13.8, 4.2, c.pale, 0.1 * toe, 0.19);
    }
    m.rod(s * 9.92, 4.28, hip, s * 12, knee, 15.2 + lift, 9.45, c.dark);
    m.rod(s * 12, knee, 15.2 + lift, s * 12, d + 3, 4 + lift, 8.6, c.mid);
    m.wedge(s * 12, 3 + d * 0.45, 22.0 + lift, 12.68, 15.34, 14.4, c.pale, 0, -1.94);
    m.wedge(s * 12, 0.52 + d * 0.86, 8.6 + lift, 12.38, 13.65, 12.8, c.white, 0, 1.94);
    m.wedge(s * 12, knee - 5.07, 13.2 + lift, 10.02, 10.53, 6.66, c.team, 0, -1.18);
    m.cyl(s * 12, knee, 15.2 + lift, 9.43, 9.43, 13.1, c.steel, 0, 0, Math.PI / 2);
    if (m.detail) {
      m.cyl(s * 18.81, knee, 15.2 + lift, 6.27, 6.27, 0.94, c.mid, 0, 0, Math.PI / 2);
      m.cyl(s * 19.36, knee, 15.2 + lift, 3.48, 3.48, 0.53, c.gold, 0, 0, Math.PI / 2);
      m.rod(s * 17, d + 2.7, 4.5 + lift, s * 18, knee, 14.8 + lift, 1.48, c.dark);
      m.box(s * 12, knee - 6.93, 13.6 + lift, 6, 1.45, 1.41, c.deep, 0, -0.21);
    }
  }
  m.box(0, 0, hip, 24, 15.68, 7.2, c.steel);
  m.cyl(0, 0, hip + 3.5, 22, 22, 3.6, c.black);
  m.group(0, 0, hip + 10.0, p.turret, 0, 0, () => {
    m.box(0, 2, 1, 56, 13.9, 10.4, c.dark);
    m.box(0, 4, 0, 22, 19, 15.6, c.pale);
    m.box(0, -3.5, 1.2, 14.1, 13.6, 16.4, c.steel);
    m.cyl(0, -10.4, 0, 11, 11, 2, c.black, 0, Math.PI / 2);
    m.cyl(0, -11.56, 0, 9.5, 9.5, 1, c.glow, 0, Math.PI / 2);
    m.cyl(0, -12.18, 0, 7.2, 7.2, 1, c.dark, 0, Math.PI / 2);
    m.wedge(0, -3.87, 9.4, 13.87, 16.7, 10.2, c.white, 0, 0.22);
    m.box(0, -11.92, 7.2, 7.9, 2.38, 1.48, c.black);
    m.box(0, -13.08, 7.25, 5.94, 0.49, 0.71, c.hot);
    m.box(0, 0, 12.6, 3.13, 13.5, 3.06, c.team, 0, 0.34);
    if (m.detail) {
      m.cyl(0, -12.73, 0, 4.8, 4.8, 0.68, c.mid, 0, Math.PI / 2);
      m.cyl(0, -13.05, 0, 2.83, 2.83, 0.71, c.hot, 0, Math.PI / 2);
      m.box(0, 13.34, 0, 18.43, 2.26, 11.72, c.steel);
      for (let k = 0; k < 4; k++) m.box(0, 14.52, -3.36 + k * 2.19, 15, 1.03, 0.87, c.black);
    }
    for (const s of [-1, 1]) {
      m.box(s * 13, 7.2, -3.7, 9.71, 12.6, 9.05, c.team);
      if (m.detail) {
        for (let i = 0; i < 4; i++) m.box(s * 4.07, 6 + i * 1.7, 7.9, 5.56, 0.91, 0.71, c.steel);
        m.rod(s * 5.37, 5.7, 7.8, s * 5.37, 7.62, 18.2, 0.47, c.gold);
        m.box(s * 5.37, 7.62, 18.2, 1, 1, 1, c.hot);
        m.box(s * 13.45, 13.55, -3.5, 6.16, 1.42, 5.42, c.deep);
        m.box(s * 13.45, 14.23, -3.5, 4.61, 0.77, 1.31, c.glow);
      }
      m.wedge(s * 17.43, -0.47, 5.4, 18.46, 21.6, 10.0, c.pale, 0, 0.11, s * 0.24);
      m.cyl(s * 24.4, 2.56, -2.42, 12.41, 12.41, 8.46, c.steel, 0, 0, Math.PI / 2);
      for (let i = 0; i < 4; i++) {
        const side = i === 3;
        const x = s * [10.38, 16.38, 22.36, 28.31][i];
        const height = [13.8, 9.6, 12.4, -5.13][i];
        const length = [20.5, 12.5, 18.0, 24.5][i];
        const wIdx = side ? (s < 0 ? 3 : 6) : i === 0 ? (s < 0 ? 4 : 5) : i === 1 ? (s < 0 ? 0 : 1) : 2;
        const standalone = wIdx >= 3 && wIdx <= 6;
        const wRot = standalone && p.weaponRotations?.has(wIdx)
          ? (p.weaponRotations.get(wIdx) - (p.turret || 0))
          : 0;
        const active = p.fireWeapon != null
          ? p.fireWeapon === wIdx
          : (p.fireSkillKey == null ? p.fireIndex % 8 === (2 * i + (s > 0 ? 1 : 0)) : false);
        const recoil = active ? m.kick : 0;
        m.group(x, 2.25, height, wRot, -0.04 - 0.1 * recoil, 0, () => {
          const kickD = 3.65 * recoil;
          m.wedge(0, 3 + kickD, 0, side ? 10.2 : 6.37, 18.22, side ? 13.1 : 8.62, i === 1 ? c.mid : c.team);
          m.box(0, 3.93 + kickD, 0, 4.43, 19.23, 5.27, c.dark);
          m.rod(0, kickD, 0, 0, -length + kickD, 0, side ? 5.45 : 3.04, c.pale);
          m.wedge(0, 0.43 + kickD, 2.47, 4.21, 15.84, 3.92, c.steel, 0, 0.1);
          m.wedge(0, -length + 1.36 + kickD, 0, side ? 7.4 : 4.3, 5.34, side ? 7.8 : 4.78, c.team);
          m.cyl(0, -length - 1.3 + kickD, 0, side ? 3.11 : 1.84, side ? 3.11 : 1.84, 0.66, c.black, 0, Math.PI / 2);
          if (m.detail) {
            for (let k = 0; k < 3; k++) {
              m.box(0, 3.15 + k * 1.72 + kickD, 4.87 + 0.21 * k, 2.36, 0.84, 0.65, c.black);
              if (side) m.cyl(0, -8 - k * 3.15 + kickD, 0, 6.72, 6.72, 1.33, c.team, 0, Math.PI / 2);
            }
            m.box(0, -2.91 + kickD, 3.55, 1.51, 5.43, 0.82, c.glow, 0, 0.21);
          }
          if (active && m.flash > 0) m.ball(0, -length - 1.66 + kickD, 0, 5.43, m.flash * 18.6, 5.43, c.hot);
        });
      }
    }
  });
});
