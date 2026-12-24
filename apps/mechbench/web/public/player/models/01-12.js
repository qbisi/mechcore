'use strict';

// Opposed steps driven by distance, with the knee folding over the raised foot.
// Return the waist height so the upper body rides on the stance leg.
function bipedLegs(m, p, c, span, waist, stride, colour, wheels = false) {
  const phase = p.walk * 2 * Math.PI / stride;
  const lift = Math.sin(phase) * m.move;
  const hip = waist * (1 - Math.abs(lift) * 0.055);
  for (const side of [-1, 1]) {
    const x = side * span;
    const step = side * m.move * Math.cos(phase) * stride * 0.21;
    const h = waist * Math.max(0, side * lift) * 0.18;
    const knee = step * 0.5 - waist * 0.2;
    if (wheels) {
      m.cyl(x, step, h + 2.5, 5, 5, 3.1, c.black, 0, p.walk / 2.5, Math.PI / 2);
      m.cyl(x + side * 1.5, step, h + 2.5, 3.8, 3.8, 0.65, c.mid, 0, 0, Math.PI / 2);
      m.wedge(x + side * 1.9, step, h + 2.5, 0.57, 3.3, 1.4, c.gold, 0, p.walk / 2.5);
      m.wedge(x, step, h + 4.6, 4.3, 7.4, 3.2, c.white, 0, 0.14);
    } else {
      m.wedge(x, step, h + waist * 0.11, span, waist * 0.65, waist * 0.22, colour, 0, 0.095);
    }
    m.rod(x * 0.75, 0, hip, x, knee, hip * 0.57 + h, span * 0.8, c.steel);
    m.rod(x, knee, hip * 0.57 + h, x, step, waist * 0.18 + h, span * 0.68, c.dark);
    if (m.detail) {
      m.wedge(x, knee, hip * 0.56 + h, span * 1.04, span, waist * 0.42, c.pale, 0, -0.15);
      m.cyl(x * 1.47, knee, hip * 0.56 + h, span * 0.52, span * 0.52, span * 0.2,
        c.black, 0, 0, Math.PI / 2);
      m.cyl(x * 1.58, knee, hip * 0.56 + h, span * 0.28, span * 0.28, span * 0.06,
        c.gold, 0, 0, Math.PI / 2);
      m.rod(x * 1.29, knee, hip * 0.56 + h, x * 1.29, step, waist * 0.16 + h, span * 0.14, c.pale);
      if (!wheels) {
        m.box(x, step, h + waist * 0.05, span * 1.1, waist * 0.68, waist * 0.1, c.black);
        m.wedge(x, step - waist * 0.2, h + waist * 0.19, span * 0.93, waist * 0.33,
          waist * 0.18, c.mid, 0, 0.18);
      }
    }
  }
  return hip;
}

Models3D.unit(1, 'fortress', (m, p, c) => {
  const hip = bipedLegs(m, p, c, 5, 14, 15, c.team);
  m.cyl(0, 0, hip, 12, 10, 4, c.dark);
  m.group(0, 0, hip, p.turret, -0.055 * m.kick, 0, () => {
    m.box(0, 0, 5, 17, 10, 9, c.steel);
    m.wedge(0, -4.4, 6, 13, 5.7, 9.8, c.white, 0, 0.16);
    m.wedge(0, -2, 10, 6, 7, 6, c.deep);
    m.box(0, -5.1, 11, 4.2, 1, 1.3, c.glow);
    m.box(0, -7, 6, 5.6, 1.1, 3, c.team, 0, 0.16);
    if (m.detail) {
      m.box(0, -1.6, 12.6, 4, 5.8, 0.87, c.pale);
      m.box(0, -7.63, 6, 3.7, 0.4, 0.67, c.light, 0, 0.16);
      m.box(0, 5, 5, 8, 2.5, 8, c.black);
      for (let i = 0; i < 5; i++) m.box(0, 6.3, 2 + i * 1.5, 6.4, 0.7, 0.82, c.mid, 0, 0.3);
    }
    for (const side of [-1, 1]) {
      // The blade guards swing with the lower arms under the high cannon yokes.
      m.group(11 * side, 0, 6, -side * 0.11, 0.16 * side * Math.sin(p.walk * 0.42) * m.move, 0, () => {
        m.wedge(0, 0, 0, 8.1, 12, 9, c.white);
        m.rod(0, 1, -2, 0, -3, -7, 5.5, c.dark);
        m.wedge(0, -5, -5, 7.7, 7, 8.5, c.team, 0, 0.35);
        m.wedge(4 * side, -2, -3, 3.7, 11, 12, c.pale, 0, 0.42);
        m.wedge(4 * side, -9, -5.5, 2.4, 14, 4.5, c.white, 0, 0.2);
        if (m.detail) {
          m.wedge(5.3 * side, -2, -3, 0.81, 8, 7, c.team, 0, 0.42);
          m.box(5.86 * side, -1, -2.6, 0.6, 1.2, 6.7, c.deep, 0, 0.42);
          m.wedge(4 * side, -9, -4.46, 2.47, 13.5, 0.91, c.steel, 0, 0.27);
          m.box(0, -6.1, 0.9, 4.1, 0.7, 1.4, c.deep);
          m.box(0, -6.47, 0.9, 3.1, 0.15, 0.56, c.glow);
          for (const y of [-2, 0, 2]) m.box(0, y, 3.24 + 0.2 * y, 4, 1, 0.5, c.steel, 0, 0.2);
        }
      });
      const x = 6.2 * side;
      m.rod(x, 2, 9, x, 2, 15, 4.3, c.dark);
      m.cyl(x, 2, 12, 6.1, 6.1, 5.8, c.steel, 0, 0, Math.PI / 2);
      m.wedge(x, 3, 15, 5.7, 14, 5.2, c.team);
      m.wedge(x, -1, 16.8, 3.5, 4, 0.6, c.white, 0, 0.1);
      const mainShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
      const active = mainShot && (p.fireWeapon === 0 ? side < 0 : p.fireWeapon === 3 ? side > 0 : true);
      const kick = mainShot ? m.kick * (active ? 1 : 0.25) : 0;
      m.group(x, 2.3 * kick, 15, 0, 0, 0, () => {
        m.rod(0, 0, 0, 0, -16, 0, 2.7, c.dark);
        m.wedge(0, -9.4, 0, 4.5, 7.5, 4.4, c.team);
        m.wedge(0, -15, 0, 3.3, 4.3, 3.2, c.team);
        m.box(0, -16.7, 0, 1.8, 0.9, 1.7, c.black);
        if (m.detail) {
          m.box(0, -17.15, 0, 1.3, 0.2, 0.6, c.glow);
          m.box(0, -12.4, 0, 3.2, 1, 3, c.gold);
          m.box(0, -8.7, 1.7, 1.45, 4.6, 0.4, c.deep, 0, 0.16);
          for (let i = 0; i < 4; i++) m.box(0, 1 + i * 1.4, 1.65 + i * 0.15, 3.5, 0.65, 0.4, c.deep);
        }
        if (active && m.flash) m.ball(0, -17.2, 0, 4, 12 * m.flash, 4, c.hot);
      });
    }
  });
});

Models3D.unit(2, 'marksman', (m, p, c) => {
  const hip = bipedLegs(m, p, c, 1.92, 9, 6, c.dark);
  const charge = Math.max(0, 1 - p.chargeIn / 0.5);
  m.group(0, 0, hip, p.turret, -0.11 * m.kick, 0, () => {
    m.cyl(0, 0, 0, 4, 4, 2, c.black);
    m.wedge(0, -0.5, 2.5, 6, 7, 5.6, c.white, 0, 0.14);
    m.box(0, -2.7, 2.7, 3.4, 1.4, 2.6, c.team);
    m.box(0, -1, 5, 2.7, 3, 2, c.steel);
    m.box(0, -2.6, 5, 2, 0.7, 0.65, c.glow);
    m.wedge(-3.5, 0, 3, 4.4, 6.2, 4.2, c.team, 0.24, 0, -0.23);
    m.rod(-3.5, 0, 2, -3.7, -2, -0.7, 1.7, c.dark);
    m.cyl(-3.7, -2, -0.7, 2.1, 2.1, 2.6, c.pale);
    if (m.detail) {
      for (let i = 0; i < 3; i++) m.cyl(-1.3 + i * 1.3, 3, 3.2, 1.2, 1.2, 5.4, c.mid);
      m.box(-3.5, -2.9, 3.1, 1.8, 0.45, 1.5, c.deep);
      m.box(-3.5, 0, 4.55, 0.6, 4.7, 0.45, c.pale);
      m.cyl(-3.5, -3.21, 3.1, 0.81, 0.81, 0.3, c.glow, 0, Math.PI / 2);
      m.rod(-3.1, 1.7, 4.4, -3.1, 2.6, 7.7, 0.12, c.steel);
      m.box(0, -1.1, 6.1, 1.7, 2.6, 0.47, c.pale);
      m.box(0, -3.46, 2.7, 2, 0.28, 0.63, c.deep);
      m.box(-3.7, -2, -1.79, 1.7, 1.75, 1.44, c.steel);
    }
    // Carry upright at rest, lowering to aim before the charge peaks.
    const aim = Math.max(Sprites.ease(1 - p.chargeIn / .65), Sprites.ease(1 - p.fireAge / .8));
    m.group(3.35, 1.6 * m.kick, 4, 0, -1.2 + 1.135 * aim, 0, () => {
      m.wedge(0, 0, 0, 3.4, 8.4, 3, c.dark);
      m.box(0, 0.6, 1, 3.5, 6, 2.8, c.team);
      m.box(0, -1, 2.5, 1.5, 3.4, 0.9, c.pale);
      for (const side of [-1, 1]) {
        const z = side * (1.09 - 0.23 * charge);
        m.box(0, -8.25, z, 1.01, 10.8, 0.74, c.steel);
        m.wedge(0, -12.3, z, 1.08, 9.6, 1.12, c.white, 0, side * 0.054);
        m.wedge(0, -16.5, z * 0.7, 0.72, 2.5, 0.7, c.pale, 0, side * 0.22);
      }
      m.box(0, -6, 0, 0.56, 6.2, 0.56, c.glow);
      if (m.detail) {
        for (let i = 0; i < 6; i++) m.box(0, -3 + i * 0.9, -0.3, 3.65, 0.42, 1.6,
          charge * 6 > 5 - i ? c.glow : c.steel);
        m.box(0, -3.66, 1.19, 3.1, 1.35, 1.3, c.mid);
        m.box(0, -4.36, 1.25, 1.8, 0.21, 0.53, c.glow);
        m.box(0, 3.3, 1.3, 3.25, 1.13, 2.5, c.white);
        for (const side of [-1, 1]) {
          m.box(0, -8.7, side * 1.1, 1.12, 0.72, 1.31, c.team);
          m.box(0, -9.8, side * 1.1, 1.08, 0.33, 1.16, c.gold);
        }
      }
      if (m.flash || charge) m.ball(0, -16.4, 0, 1.8, 9 * m.flash + charge, 1.8, c.glow);
    });
  });
});

Models3D.unit(3, 'vulcan', (m, p, c) => {
  const hip = bipedLegs(m, p, c, 4.6, 10, 13, c.steel);
  const flare = m.flare(0.25);
  m.group(0, 0, hip, p.turret, 0, 0, () => {
    m.box(0, 0, 3, 16, 10, 10, c.dark);
    m.wedge(0, -4, 5, 15, 7.6, 11, c.white, 0, 0.12);
    m.box(0, -3, 10, 5, 5, 4, c.team);
    m.box(0, -6, 10, 3.8, 1.6, 1.2, c.hot);
    m.cyl(0, 5.6, 6, 4.6, 4.6, 10, c.dark);
    m.cyl(0, 5.6, 11.1, 3, 3, 0.78, c.glow);
    for (const side of [-1, 1]) {
      const x = 7.8 * side;
      m.cyl(x, 9, 7.5, 7.4, 7.4, 17, '#d16f23');
      m.cone(x, 9, 17.6, 7.4, 7.4, 3.4, '#ff963a');
      m.cyl(x, 9, 19.4, 3.25, 3.25, 1.2, c.steel);
      m.wedge(10 * side, 0, 7, 10.5, 12, 8.5, c.team, 0, 0, 0.22 * side);
      m.rod(10 * side, 0, 6, 11.4 * side, 0, -1, 5.4, c.steel);
      if (m.detail) {
        for (const z of [1, 8, 15]) m.cyl(x, 9, z, 7.72, 7.72, 1.2, c.dark);
        m.rod(x, 9, 19.8, 2 * side, 5.6, 11, 1.4, c.black);
        m.rod(11.5 * side, 9, 1, 11.5 * side, 9, 15, 1.54, c.mid);
        m.box(10 * side, -5.5, 7, 6.1, 0.6, 2.8, c.deep);
        m.box(10 * side, -5.86, 7, 3.8, 0.28, 1, c.gold);
        m.wedge(10 * side, 0, 10, 3.7, 9, 1, c.white, 0, 0.19, 0.22 * side);
        m.wedge(14.1 * side, 0, 6.3, 1, 7, 4.7, c.steel, 0, 0, 0.22 * side);
        for (let i = 0; i < 3; i++) m.box(side * (1.4 + 1.5 * i), -7, 5,
          0.75, 1.4, 3.2, c.steel, 0, 0.25);
      }
      m.group(11.4 * side, 0, -1, 0, 0.15 * m.move - 0.05 * flare, 0, () => {
        m.rod(0, 2, 0, 0, -16.6, 0, 4.2, c.dark);
        m.cyl(0, -5, 0, 7.1, 7.1, 11, c.steel, 0, Math.PI / 2);
        m.cyl(0, -10, 0, 7.7, 7.7, 2.6, c.dark, 0, Math.PI / 2);
        m.wedge(0, -12, -3.47, 3.4, 17.9, 1.93, c.mid, 0, -0.12);
        m.rod(0, -14, 0, 0, -18, 0, 3.3, flare ? c.hot : c.gold);
        if (m.detail) {
          m.rod(2.9 * side, -11.7, 0, 2.9 * side, -16.3, 0, 1.1, c.pale);
          m.cone(2.9 * side, -17.2, 0, 1.35, 1.35, 2.6, c.steel, 0, Math.PI / 2);
          for (let i = 0; i < 4; i++) {
            m.box(0, -3.66 - 1.33 * i, 3.4, 3.5, 0.72, 0.5, c.white);
            m.box(3.4 * side, -3.66 - 1.33 * i, 0, 0.46, 0.7, 2.4, c.pale);
          }
        }
        for (const jaw of [-1, 1]) {
          m.wedge(0, -14, jaw * (2.4 + flare), 5.9, 7, 2.5, c.team, 0, jaw * (0.11 - flare * 0.3));
        }
        if (flare) m.cone(0, -19, 0, 3, 3, 6 * flare, c.hot, 0, Math.PI / 2);
      });
    }
  });
});

Models3D.unit(4, 'melting_point', (m, p, c) => {
  const power = p.strike >= 0 ? Math.sin(Math.PI * p.strike) : 0;
  const step = p.walk * Math.PI / 6;
  for (const x of [-1, 1]) for (const d of [-1, 1]) {
    const swing = m.move * x * d;
    const foot = 11.3 * d + Math.sin(step) * swing * 3;
    const lift = Math.max(0, Math.cos(step) * swing) * 2.5;
    m.rod(5 * x, 5 * d, 9, 12 * x, d * 10, 10 + lift, 4, c.mid);
    m.rod(12 * x, d * 10, 10 + lift, 12 * x, foot, 3 + lift, 4.6, c.steel);
    m.cone(12 * x, foot, 3 + lift, 9, 10, 6, c.team);
    m.wedge(12 * x, d * 10, 10 + lift, 6.8, 9.5, 6, c.pale, -x * d * 0.81, d * 0.28);
    if (m.detail) {
      m.cyl(12 * x, foot, 0.9 + lift, 8.4, 9.6, 1.8, c.dark);
      m.cyl(12 * x, d * 10, 12 + lift, 3, 3, 1.6, c.steel);
      m.cyl(12 * x, d * 10, 12.92 + lift, 1.54, 1.54, 0.42, c.glow);
      m.rod(5 * x, 5 * d, 12, 12 * x, 10 * d, 12 + lift, 1.1, c.gold);
      m.rod(14 * x, d * 10, 10 + lift, 14 * x, foot, 4 + lift, 0.88, c.mid);
      m.cyl(15 * x, d * 10, 10 + lift, 3, 3, 1.1, c.dark, 0, 0, Math.PI / 2);
      m.cyl(12 * x, foot, 4 + lift, 6.7, 7.6, 1.1, c.deep);
    }
  }
  m.cyl(0, 0, 9, 19, 19, 6, c.dark);
  m.group(0, 0, 12, p.turret, 0, 0, () => {
    m.cyl(0, 0, 1, 17, 17, 4, c.steel);
    m.cone(0, 0, 3.4, 13.6, 13.6, 5, c.deep);
    m.cyl(0, 0, 4.7, 9, 9, 1.6, c.black);
    m.cyl(0, 0, 5, 7, 7, 1.6, c.gold);
    if (m.detail) {
      for (let i = 0; i < 12; i++) {
        const a = i * Math.PI / 6;
        m.wedge(Math.sin(a) * 9.14, -Math.cos(a) * 9.14, -0.94, 3.55, 2.41,
          5.42, i % 3 === 0 ? c.white : c.mid, a, -0.27);
      }
    }
    for (const side of [-1, 1]) {
      m.rod(side * 5, 3.5, 2, side * 9.1, 0, 11, 2.7, c.white);
      m.wedge(side * 7.1, 1.5, 6.9, 5, 11, 3.8, c.pale, side * 0.68, -1.05);
      m.cyl(side * 5.3, 5, 5, 3.4, 3.4, 6, c.team);
      if (m.detail) {
        m.cyl(side * 5.3, 5, 8.4, 2.4, 2.4, 1.7, c.gold);
        m.cyl(side * 8.8, 0, 11, 5, 5, 2.5, c.team, 0, 0, Math.PI / 2);
        m.cyl(side * 10.1, 0, 11, 3.7, 3.7, 0.6, c.gold, 0, 0, Math.PI / 2);
        m.cyl(side * 10.5, 0, 11, 2.5, 2.5, 0.49, c.dark, 0, 0, Math.PI / 2);
      }
    }
    // A gimballed open lens, with the inner segments closing on the beam.
    m.group(0, 0, 11, 0, 1.48 - power * 0.15, 0, () => {
      for (let i = 0; i < 12; i++) {
        const a = i * Math.PI / 6;
        const x = Math.sin(a), d = -Math.cos(a);
        m.box(x * 8, d * 8, 0, 4.52, 2.66, 3.81, i % 3 ? c.steel : c.white, a);
        m.box(x * 7.74, d * 7.74, 2.1, 4.18, 1.76, 0.9, c.gold, a);
        if (m.detail) {
          const b = a + p.t * 0.72;
          const r = 6.45 - power;
          m.box(Math.sin(b) * r, -Math.cos(b) * r, 0.82, 3.01, 1.5, 1.4,
            power > 0.1 || i % 3 === 0 ? c.glow : c.mid, b);
          if (i % 3 === 0) m.wedge(x * 9.36, d * 9.36, 0, 3.4, 4.5, 4.9, c.team, a);
        }
      }
      if (power > 0.01) m.ball(0, 0, 0, power * 5, power * 5, power * 6, c.glow);
    });
  });
});

Models3D.unit(5, 'rhino', (m, p, c) => {
  const hip = bipedLegs(m, p, c, 3.8, 9.8, 10, c.deep, true);
  const striking = p.strike >= 0;
  const hand = p.strikeIndex % 2 ? 1 : -1;
  // The wind-up ends just before contact at 0.28 / 0.72 of the swing.
  const windup = striking ? Math.sin(Math.PI * Math.min(1, p.strike / 0.31)) : 0;
  const cut = striking ? Sprites.ease((p.strike - 0.22) / 0.19) *
    (1 - Sprites.ease((p.strike - 0.46) / 0.54)) : 0;
  const spread = p.spin < 0 ? 0 : Math.sin(Math.PI * p.spin);
  const twist = p.spin < 0 ? hand * (windup * 0.58 - cut * 0.88) : Sprites.ease(p.spin) * 2 * Math.PI;
  m.group(0, -cut * 2, hip, twist + p.turret, cut * 0.18, 0, () => {
    m.box(0, 0, 2.8, 13, 8, 7, c.dark);
    m.wedge(0, -3.3, 4, 13, 8.4, 8.5, c.white, 0, 0.26);
    m.wedge(0, -1.45, 7.2, 3.6, 11, 7, c.steel, 0, 0.3);
    m.wedge(0, -0.6, 10.5, 1.61, 10.6, 3.74, c.team, 0, 0.45);
    m.box(0, -5.5, 7.2, 3, 1.3, 0.9, c.glow);
    m.cone(0, -6.1, 4.9, 2.5, 2.1, 5, c.mid, 0, 1.16);
    for (const side of [-1, 1]) {
      const swing = side === hand ? cut : 0;
      const back = side === hand ? windup : 0;
      // The free arm counterbalances the forward lean, keeping the blade clear.
      const brace = side === hand ? 0 : cut;
      m.wedge(3.8 * side, 3.8, 5, 4.6, 5.9, 10.9, c.pale, 0, 0.3);
      m.wedge(7 * side, 0, 5.5, 7.4, 9, 8.2, c.white, 0, 0.24, side * 0.33);
      m.wedge(7.8 * side, 0.45, 8.8, 3.4, 8.6, 2.2, c.team, 0, 0.44, side * 0.33);
      if (m.detail) {
        m.box(7 * side, -4.2, 5.5, 3.7, 0.62, 4, c.deep, 0, 0, side * 0.33);
        m.box(7 * side, -4.55, 5.5, 3, 0.27, 1.2, c.pale, 0, 0, side * 0.33);
        m.box(3.15 * side, -6.2, 3.1, 2.5, 0.75, 1.2, c.dark, 0, 0.26);
        m.cyl(3.8 * side, 3, 9, 2.8, 2.8, 1.8, c.steel);
        m.cyl(3.8 * side, 3, 9.85, 1.67, 1.67, 0.56, c.hot);
      }
      m.group(7.4 * side, 0, 4, side * (0.24 + spread * 1.3 - swing * 0.54),
        0.6 - swing * 0.5 - spread * 0.6 - back * 2.65 - brace * 0.2, 0, () => {
        m.rod(0, 0, 0, 0, -5.4, 0, 4.6, c.steel);
        m.wedge(0, -5.3, 0, 5.33, 6.4, 5.45, c.team);
        m.group(0, -6, 0, 0, -0.52 * (1 - p.stance) - 0.08 + back * 0.21, 0, () => {
          m.box(0, -5.4, 0, 1.8, 10.8, 3.8, c.black);
          m.box(0, -5.4, 0, 2, 10.4, 2.5, c.team);
          m.box(0, -6, 0, 2.2, 7, 0.65, c.glow);
          if (m.detail) {
            m.cyl(0, 0, 0, 3.6, 3.6, 5, c.dark, 0, 0, Math.PI / 2);
            m.cyl(0, 0, 0, 2.3, 2.3, 5.4, c.mid, 0, 0, Math.PI / 2);
            for (let i = 0; i < 6; i++) {
              m.box(0, -2.4 - i * 1.13, -1.86, 1.7, 0.66, 0.88, c.mid, 0, 0.44);
            }
          }
          m.group(0, -10, 0, 0, p.t * 5 + 15 * Math.max(p.strike, p.spin, 0), 0, () => {
            m.cyl(0, 0, 0, 4.4, 4.4, 1.8, c.steel, 0, 0, Math.PI / 2);
            m.cyl(0, 0, 0, 2.2, 2.2, 2.6, c.gold, 0, 0, Math.PI / 2);
            if (m.detail) {
              for (let i = 0; i < 9; i++) {
                const a = i * Math.PI * 2 / 9;
                m.box(0, 2.2 * Math.cos(a), 2.2 * Math.sin(a), 1.6, 1.2, 0.65,
                  swing || spread ? c.hot : c.pale, 0, a + 0.46);
              }
            }
          });
        });
      });
    }
  });
});

Models3D.unit(6, 'wasp', (m, p, c) => {
  const hover = Math.sin(p.t * 4 + p.seed) * 0.15;
  m.group(0, 0, hover, p.turret, 0.16 * m.move - m.kick * 0.18, 0, () => {
    m.wedge(0, -0.6, 0, 2.34, 5.6, 1.85, c.white, 0, 0.16);
    m.wedge(0, -1.43, 0.55, 1.23, 3.1, 1.12, c.dark, 0, 0.28);
    m.wedge(0, -1.54, 0.86, 0.78, 2.67, 0.65, c.light, 0, 0.33);
    // Hinged abdomen carries the stinger under the fuselage.
    m.group(0, 1.3, -0.3, 0, 0.13 * m.move - m.kick * 0.44, 0, () => {
      m.rod(0, 0, 0, 0, 1.85, -0.62, 1.11, c.steel);
      m.wedge(0, 1.73, -0.91, 1.85, 2.46, 1.51, c.team, Math.PI, -0.28);
      m.cyl(0, 2.4, -1.16, 0.95, 0.95, 1.81, c.deep, 0, 0, Math.PI / 2);
      m.wedge(0, 1.22, -2.66, 0.65, 4.3, 0.71, c.team, 0, 0.93);
      m.ball(0, -0.1, -4.31, 0.41, 0.49, 0.45, c.glow);
    });
    if (m.flash) m.ball(0, -3.6, -0.53, 0.7, 3 * m.flash, 0.7, c.hot);
    for (const side of [-1, 1]) {
      m.box(1.6 * side, 0.3, 0, 3.5, 1.4, 0.48, c.steel, side * 0.18);
      if (m.detail) {
        m.box(1.37 * side, 0.66, 0.13, 1.05, 2.3, 1.1, c.white);
        m.cyl(1.37 * side, 1.68, 0.13, 0.84, 0.84, 0.54, c.dark, 0, Math.PI / 2);
        m.cyl(1.37 * side, 1.96, 0.13, 0.64, 0.64, 0.12, c.glow, 0, Math.PI / 2);
        m.rod(0.37 * side, -1.22, -0.5, 0.37 * side, -3.3 + m.kick * 0.24, -0.56, 0.21, c.mid);
        m.box(0.43 * side, 1.91, 0.58, 0.21, 1.55, 1.2, c.team, 0, 0.6, 0.44 * side);
      }
      m.group(2.75 * side, 0.5, 0, 0, m.move * 0.44, 0, () => {
        m.wedge(0, 0, 0, 1.86, 4.3, 1.59, c.team);
        m.wedge(0, -0.12, 0.56, 1.71, 4.35, 1.25, c.white, Math.PI, -0.12);
        m.cyl(0, 0.4, -0.82, 1.36, 1.8, 0.45, c.glow);
        if (m.detail) {
          m.wedge(0, 1.6, 0.87, 0.27, 2.34, 1.28, c.steel, Math.PI, -0.77, -side * 0.4);
          m.box(0, -2.16, 0, 1, 0.18, 0.53, c.dark);
          m.box(0, -2.27, 0, 0.74, 0.12, 0.22, c.glow);
          m.wedge(0.96 * side, 0.36, 0, 0.95, 1.84, 0.36, c.pale, 2.05 * side);
          m.cone(0, 0.4, -1.2, 1.1, 1.55, 1.5 + hover * 3, c.glow, 0, Math.PI);
        }
      });
    }
  });
});

Models3D.unit(7, 'mustang', (m, p, c) => {
  m.wedge(0, 0, 1.05, 4.4, 7.2, 1.54, c.steel);
  m.wedge(0, -1.8, 1.51, 3.2, 4.95, 1.47, c.white, 0, 0.27);
  for (const side of [-1, 1]) for (const end of [-1, 1]) {
    const r = end > 0 ? 1.22 : 0.93;
    const x = side * 2.2, d = end * 2.55;
    m.cyl(x, d, r, 2 * r, 2 * r, 1.4, c.black, 0, p.walk / r, Math.PI / 2);
    m.wedge(x, d, 2 * r - 0.1, 1.56, 3.92, 0.76, end > 0 ? c.white : c.team, 0, -end * 0.34);
    if (end < 0) m.wedge(x, -3.81, 0.93, 1.42, 3.18, 0.46, c.deep, 0, 0.35);
    if (m.detail) {
      m.cyl(x + side * 0.68, d, r, r * 1.3, r * 1.3, 0.22, c.mid, 0, 0, Math.PI / 2);
      m.box(x + side * 0.81, d, r, 0.12, r, 0.3, c.deep, 0, p.walk / r);
      m.box(x, d + end, r * 2 - 0.22, 0.96, 0.45, 0.22, end > 0 ? c.team : c.pale, 0, -end * 0.34);
      m.box(x, end * 4, r * 2 - 0.61, 0.68, 0.48, 0.49, end > 0 ? c.hot : c.ice);
    }
  }
  m.group(0, 0, 2.29, p.turret, 0, 0, () => {
    m.wedge(0, 0.5, 0, 3.19, 5.8, 1.84, c.team);
    m.wedge(0, 0.2, 0.7, 1.86, 3, 1.15, c.dark, 0, 0.24);
    m.wedge(0, -1.6, 0.5, 2.2, 1.6, 1.2, c.white);
    const tip = -5.4 + m.kick * 0.8;
    m.wedge(0, tip + 2, 0, 1.58, 4, 1, c.white);
    m.box(0, tip, 0, 0.9, 0.6, 0.8, c.glow);
    if (m.detail) {
      m.box(0, -2.32, 0.6, 1.52, 0.48, 0.6, c.dark);
      m.box(0, -2.58, 0.6, 1.11, 0.12, 0.28, c.glow);
      for (let i = 0; i < 3; i++) m.box(0, 1.78 + 0.43 * i, 0.91, 1.74, 0.21, 0.25, c.steel);
      for (const side of [-1, 1]) {
        m.wedge(1.23 * side, 0.44, 0.48, 0.48, 3.2, 0.69, c.pale, -side * 0.11);
        m.rod(0.72 * side, -2, 0, 0.72 * side, tip + 0.62, 0, 0.27, c.mid);
      }
    }
    if (m.flash) m.ball(0, tip - 0.6, 0, 0.9, m.flash * 3, 0.9, c.hot);
  });
});

Models3D.unit(8, 'steel_ball', (m, p, c) => {
  m.group(0, 0, 4.4, 0, p.walk / 4.4, 0, () => {
    m.ball(0, 0, 0, 7, 8.8, 8.8, c.dark);
    for (let i = 0; i < (m.detail ? 10 : 4); i++) {
      const a = i * Math.PI / (m.detail ? 5 : 2);
      m.box(0, Math.sin(a) * 4.09, -Math.cos(a) * 4.09, 2.9, 1.75, 0.48, c.steel, 0, a);
    }
  });
  const beam = p.strike >= 0 ? Math.sin(Math.PI * p.strike) : 0;
  m.group(0, 0, 4.4, p.turret, 0, 0, () => {
    for (const side of [-1, 1]) {
      m.wedge(2.7 * side, 0, 1.2, 1.68, 9.6, 5.7, c.white, 0, -0.17);
      m.cyl(3.3 * side, 0, -0.6, 4.4, 4.4, 1.1, c.steel, 0, 0, Math.PI / 2);
      m.cyl(4.1 * side, 0, 0, 4.71, 4.71, 2.3, c.team, 0, 0, Math.PI / 2);
      m.wedge(3.1 * side, 3, 0.4, 2.75, 4.2, 3.25, c.deep, side * 0.51, 0.33);
      m.wedge(2.17 * side, 6.53, 1.1, 0.78, 6.55, 0.67, c.pale, Math.PI - side * 0.12, -0.14);
      for (const jaw of [-1, 1]) {
        m.wedge(4.1 * side, -4, jaw * (0.95 + beam * 0.45), 1.47, 5.9, 1.31,
          c.pale, 0, -jaw * beam * 0.14);
      }
      m.ball(4.1 * side, -4 - beam, 0, 1.3, 4 + beam * 3, 1.35, c.glow);
      if (m.detail) {
        m.box(5.25 * side, 0.4, 0, 0.23, 3, 1.6, c.deep);
        m.box(5.4 * side, 0.4, 0, 0.14, 2.7, 0.42, c.glow);
        m.wedge(2.72 * side, -1.1, 3.21, 0.66, 4.4, 0.31, c.team);
        m.wedge(3.41 * side, 2.27, 2.44, 0.61, 4.65, 2.12, c.team, Math.PI, -0.74);
        for (let i = 0; i < 4; i++) {
          m.box(5.31 * side, -0.82 + i * 0.53, 0, 0.36, 0.28, 2.36, c.deep);
        }
      }
    }
  });
});

Models3D.unit(9, 'fang', (m, p, c) => {
  // Spread, staggered feet. The ankles stay behind the knees in a crouch.
  const phase = p.walk * Math.PI / 1.66;
  const step = Math.cos(phase) * m.move;
  const hip = 2.79 - Math.abs(Math.sin(phase)) * m.move * 0.16 - 0.08 * m.kick;
  for (const s of [-1, 1]) {
    const foot = s * (0.34 + 0.72 * step);
    const lift = Math.max(0, Math.sin(phase) * s) * m.move * 0.54;
    const knee = -0.46 + foot * 0.52;
    const ankle = foot + 0.33;
    m.rod(0.52 * s, 0, hip, 0.97 * s, knee, 1.75 + lift, 0.46, c.dark);
    m.rod(0.97 * s, knee, 1.75 + lift, 1.2 * s, ankle, 0.39 + lift, 0.46, c.dark);
    m.wedge(1.2 * s, foot - 0.19, 0.24 + lift, 0.88, 1.49, 0.62, c.dark, s * 0.17, 0.12);
    if (m.detail) {
      m.wedge(0.86 * s, knee, 2.18 + lift, 0.68, 1.03, 0.72, c.steel, s * 0.26, 0.94);
      m.wedge(0.98 * s, knee - 0.27, 1.68 + lift, 0.45, 0.64, 0.39, c.pale, 0, 1.12);
      m.keel(1.04 * s, knee - 0.14, 2.33 + lift, 0.52, 1.3, 0.4, c.mid, s * 0.32, 0.93);
      m.rod(1.13 * s, knee + 0.19, 1.77 + lift, 1.33 * s, ankle, 0.53 + lift, 0.12, c.mid);
      m.cyl(1.2 * s, ankle, 0.42 + lift, 0.61, 0.61, 0.85, c.steel, 0, 0, Math.PI / 2);
      m.cyl(1.64 * s, ankle, 0.42 + lift, 0.39, 0.39, 0.13, c.mid, 0, 0, Math.PI / 2);
      for (const toe of [-1, 1]) {
        m.wedge(1.31 * s + 0.21 * toe, foot - 0.52, 0.24 + lift,
          0.4, 1.12, 0.59, c.steel, s * 0.17, 0.18);
      }
    }
  }
  m.group(0, 0, hip, p.turret, -0.08 * m.kick, -step * 0.041, () => {
    // Forward-sloping glass between two high shoulders, no separate head.
    m.wedge(0, 0.05, 0.84, 1.86, 1.77, 2.04, c.dark, 0, 0.56);
    m.wedge(0, -0.76, 0.89, 0.84, 1.17, 0.87, c.glass, 0, 1.08);
    for (const s of [-1, 1]) {
      m.rod(s * 0.34, 0.19, 1.27, s * 1.96, 0.26, 1.2, 0.53, c.black);
      m.keel(s * 1.22, 0.23, 1.76, 1.25, 1.57, 1.33, c.white, s * 0.19, -1.32, -s * 0.26);
      if (m.detail) {
        m.keel(s * 0.52, -0.54, 0.95, 0.92, 1.61, 1.17, c.white, -s * 0.27, 0.83, s * 0.45);
        m.wedge(s * 0.38, -0.1, 1.66, 0.44, 1.11, 0.45, c.mid, -s * 0.22, 0.38);
        m.wedge(s * 0.65, 0.12, -0.12, 0.52, 0.7, 0.75, c.team, s * 0.17, 1.1);
        m.cyl(s * 1.54, 0.18, 1.25, 0.67, 0.67, 0.53, c.steel, 0, 0, Math.PI / 2);
        m.wedge(s * 0.49, -0.48, 0.09, 0.53, 1.01, 0.59, c.mid, -s * 0.35, 1.18);
        m.cyl(s * 0.58, 0.94, 0.62, 0.49, 0.49, 0.79, c.black, 0, Math.PI / 2);
        m.cyl(s * 0.58, 1.36, 0.62, 0.29, 0.29, 0.11, c.glow, 0, Math.PI / 2);
      }
    }
    if (m.detail) {
      m.keel(0, -1.02, 1.04, 0.79, 1.28, 0.53, '#a8efff', 0, 1.04);
      m.keel(0, -0.72, 0.22, 0.95, 1.14, 0.79, c.mid, 0, 1.48);
      m.wedge(0, 0.13, 1.82, 0.61, 1.19, 0.48, c.pale, 0, 0.44);
      m.rod(-0.38, 0.44, 1.72, -0.49, 0.56, 2.94, 0.054, c.pale);
      m.box(0, 1.06, 1.19, 0.9, 0.58, 1.15, c.deep);
    }
    // The counterweight hangs aft and low, outboard of the left shoulder.
    m.group(-1.94, 0.43, 1.02, 0.28, -step * 0.17, 0.41, () => {
      m.wedge(0, 0, 0, 0.87, 1.38, 0.92, c.pale, 0.45, -0.58);
      m.wedge(-0.65, 0.45, -0.86, 1.64, 2.21, 1.7, c.pale, 0, 1.17);
      m.keel(-0.87, -0.12, -0.85, 1.62, 2.51, 1.24, c.team, 0, 1.23);
      if (m.detail) {
        m.keel(-0.02, -0.17, 0.1, 1.01, 1.39, 1.07, c.white, 0.45, -0.93);
        m.box(-0.65, 0.47, 0.43, 1.71, 1.54, 0.31, c.steel, 0, -0.21);
        m.keel(-0.46, -0.36, -0.83, 1.14, 1.94, 0.89, c.white, 0, 1.4, -0.53);
        m.wedge(-0.57, 0.61, -1.52, 0.82, 0.75, 1.12, c.dark, 0, 0.52);
        m.keel(-1.16, 0.17, -1.15, 1.44, 1.6, 1.03, c.white, 0.1, 1.62, -1.31);
        for (let i = 0; i < 3; i++) m.box(-0.73, 0.36 * i, 0.71 - 0.076 * i, 1.06, 0.17, 0.1, c.black);
      }
    });
    // Brace the right elbow, then slide the upper housing back on release.
    const raise = 0.46 - 0.49 * m.move + 0.086 * m.kick;
    m.group(1.84, 0, 1.05, -0.02, -raise, 0, () => {
      m.box(0, -1.38, 0, 0.72, 3.12, 0.68, c.dark);
      m.wedge(0, -1.47 + m.kick * 0.43, 0.37, 0.86, 3.26, 0.36, c.team);
      m.wedge(0, -1.84, -0.34, 0.82, 2.64, 0.28, c.team);
      m.cyl(0, -3.05, 0, 0.52, 0.52, 0.41, c.steel, 0, Math.PI / 2);
      if (m.flash) m.ball(0, -3.39, 0, 0.54, m.flash * 1.77, 0.54, c.hot);
      if (m.detail) {
        m.cyl(0, -3.28, 0, 0.33, 0.33, 0.081, c.black, 0, Math.PI / 2);
        m.box(0, -2.74, 0, 0.81, 0.21, 0.94, c.deep);
        m.wedge(0, -0.79, -0.54, 0.86, 1.05, 0.74, c.steel, 0, 0.14);
        m.keel(0.53, -0.76, 0.08, 0.68, 1.17, 0.65, c.team, 0.15, 0.11, 1.29);
        for (const side of [-1, 1]) {
          m.keel(0.34 * side, -1.9, 0.27, 0.26, 1.83, 0.48, c.team, -0.05 * side, 0.12);
          m.wedge(0.34 * side, -2.36, -0.23, 0.19, 1.53, 0.32, c.deep, 0, -0.07);
        }
        for (let i = 0; i < 3; i++) {
          m.box(0, -0.42 - i * 0.46, 0.54, 0.74, 0.18, 0.24, c.deep);
          m.box(0, -0.42 - i * 0.46, 0, 0.79, 0.12, 0.45, c.mid);
        }
      }
    });
  });
});

Models3D.unit(10, 'crawler', (m, p, c) => {
  const drive = p.walk * Math.PI / 0.8;
  const lunge = p.strike < 0 ? 0 : Math.sin(Math.PI * Sprites.ease(p.strike * 1.25));
  for (const x of [-1, 1]) for (const d of [-1, 1]) {
    const phase = x * d * m.move;
    const step = phase * Math.sin(drive) * 0.64;
    const lift = Math.max(0, phase * Math.cos(drive)) * 0.6;
    const knee = d + step * 0.56 - lunge * 0.38;
    m.rod(x * 0.8, d * 0.5 - lunge, 1, x * 1.83, knee, 1.6 + lift, 0.43, c.team);
    m.rod(x * 1.83, knee, 1.6 + lift, x * 2.06, d * 1.95 + step, 0.13 + lift, 0.33, c.mid);
    if (m.detail) {
      m.cyl(x * 1.83, knee, 1.6 + lift, 0.62, 0.62, 0.55, c.steel, 0, 0, Math.PI / 2);
      m.wedge(x * 1.97, d * 1.49 + step * 0.8 - lunge * 0.22, 0.91 + lift, 0.78, 1.81, 0.66,
        c.white, -x * d * 0.22, -d * 0.97);
      m.box(x * 2.06, d * 1.95 + step, 0.15 + lift, 0.63, 0.83, 0.3, c.dark);
    }
  }
  m.group(0, -lunge, 1.45, p.turret, -0.14 + 0.16 * lunge, 0, () => {
    m.wedge(0, 0, 0, 2.66, 3.3, 1.35, c.dark, Math.PI);
    for (const side of [-1, 1]) {
      m.wedge(0.79 * side, 0.21, 0.42, 1.55, 3.52, 1.67, c.white, Math.PI + side * 0.18, 0.13, -0.39 * side);
      m.wedge(0.48 * side, 0.08, 0.92, 0.51, 2.73, 0.53, c.team, Math.PI, 0.2, -0.54 * side);
      if (m.detail) {
        m.ball(0.75 * side, -1.1, 0.89, 0.49, 0.76, 0.51, c.deep);
        m.ball(0.75 * side, -1.36, 0.9, 0.26, 0.4, 0.33, c.glow);
        m.wedge(0.58 * side, 1.29, 0.39, 0.87, 1.46, 0.9, c.pale, Math.PI, 0.14);
      }
    }
    if (m.detail) {
      m.box(0, 0, 1.04, 0.47, 2.8, 0.48, c.dark, 0, -0.18);
      for (let i = 0; i < 4; i++) {
        m.box(0, 0.4 * i, 1.28 - i * 0.072, 0.45, 0.19, 0.14, c.mid, 0, -0.18);
      }
    }
    m.box(0, -1.38, 0.58, 1.18, 0.47, 0.37, c.glow);
    m.group(0, -1.4, 0.11, 0, Math.PI / 2, 0, () => {
      m.cone(0, 0, 0.93, 1.26, 1.26, 1.87, c.steel);
      m.cone(0, 0, 1.94, 0.49, 0.49, 0.43, c.team);
      if (m.detail) {
        for (let i = 0; i < 6; i++) {
          const a = i * 0.67 + p.t * 8 + 12 * lunge;
          const diameter = 1.45 - i * 0.17;
          m.cyl(0, 0, 0.08 + i * 0.32, diameter, diameter, 0.09, c.pale, a, 0.088);
        }
      }
    });
  });
});

Models3D.unit(11, 'overlord', (m, p, c) => {
  const hover = Math.sin(p.t * 1.7 + p.seed) * 0.48;
  // The deck climbs aft. A deep, narrow bow hangs below its centreline,
  // leaving clear space between the rear nacelles and the outer lift ring.
  m.group(0, 0, hover, p.turret, .062 * m.move, .017 * Math.sin(p.t * 1.6 + p.seed), () => {
    m.wedge(0, 5, -.5, 14, 31, 7, c.black);
    m.box(0, 14, 3, 13, 17, 6, c.dark, 0, .12);
    m.wedge(0, 16, 6, 6.5, 12, 4, c.steel);
    m.keel(0, 14, 8.4, 5.5, 9, 3.5, c.team, Math.PI);
    m.wedge(0, -15, -.6, 12.7, 20, 6.3, c.dark, 0, .1);
    m.keel(0, -15.2, 2, 17.1, 20.3, 4.6, c.steel, 0, .07);
    m.keel(0, -15.6, 3.4, 4, 20, 3.6, c.dark, 0, .09);
    m.keel(0, -18, -6.5, 12, 19, 7, c.team, 0, .12);
    m.wedge(0, -23, -3.2, 4, 4, 8.4, c.black, 0, -.21);
    m.wedge(0, -6, 3.5, 2.7, 9.7, 1.5, c.light);
    m.cyl(0, -.4, 3.7, 4.3, 4.3, 2.3, c.deep);
    m.cyl(0, -.4, 5, 3.2, 3.2, .6, c.black);
    m.cone(0, -.4, 5.6, 1.8, 1.8, .85 + hover * .4, c.glow);
    for (const side of [-1, 1]) {
      // A segmented crescent, open at the bow. The four vectoring pods
      // tip as the ship accelerates.
      const count = m.detail ? 13 : 7;
      for (let i = 0; i < count; i++) {
        const a = -1.01 + (i + .5) * 2.11 / count;
        const x = side * 14.4 * Math.cos(a);
        const d = 4.5 + 14.4 * Math.sin(a);
        m.box(x, d, -4, 2.5, 33 / count, 2.35, i % 3 === 0 ? c.mid : c.pale, side * a);
        if (m.detail) m.box(x * .86, d - 2 * Math.sin(a), -4, 1.3, 2.3, 1.1, c.deep, side * a);
      }
      for (const end of [-1, 1]) {
        const x = side * 11.9, d = 4.5 + end * 9.2;
        m.rod(side * 5, d, -1, x, d, -4, 2.2, c.dark);
        m.group(x, d, -4.4, side * end * .65, -.25 * m.move, side * .21, () => {
          m.wedge(0, 0, 0, 4.4, 4.8, 7.3, c.team, Math.PI, .11);
          m.box(0, 0, 3.3, 3.8, 3.6, 1.1, c.deep);
          m.box(0, 0, 4, 3, 2.1, .5, c.black);
          m.cyl(0, 0, -3.6, 2.8, 2.8, 1.2, c.glow);
          if (m.detail) for (const s of [-1,1]) m.box(s * 1.85, 0, .3, .45, 2.1, 6, c.mid);
        });
      }
      // Swept bow cheeks, bridge windows, midships radiators.
      m.keel(side * 4.1, -13.5, 2.9, 7, 14.9, 3.6, c.mid, -side * .21, .06, side * .4);
      m.wedge(side * 3.15, -4.7, 2.3, 2, 11.2, 3.4, c.pale, -side * .09);
      m.keel(side * 6.4, -16, -.1, 4.5, 7, 1.8, c.mid, side * 1.1);
      m.wedge(side * 7, -2.1, .6, 7.7, 8, 5.2, c.team, -side * .39, -.1, side * .2);
      m.keel(side * 7, -4.6, 2.1, 6.8, 8.6, 2.9, c.white, Math.PI - side * .3);
      // An elevated pair of engine banks, each with an upper sail, a
      // shorter outboard housing and an outrigger.
      m.wedge(side * 8.7, 15.9, 4.3, 8.1, 15.2, 8.3, c.dark, 0, .1);
      m.wedge(side * 9, 17, 9.2, 4.3, 16.7, 5.8, c.steel, 0, .15);
      m.box(side * 9, 16.9, 12.2, 3.9, 14.7, 2.9, c.pale, 0, .06);
      m.wedge(side * 9, 18.6, 13.6, 4.7, 11, 1.2, c.white, Math.PI, -.04);
      m.wedge(side * 13.8, 16.3, 4.1, 5.4, 14.6, 5.5, c.white, 0, .09);
      m.box(side * 14.1, 16.2, 6.6, 3.1, 7.3, 1.5, c.dark);
      m.keel(side * 16.2, 21, 5.4, 5.1, 9.4, 1.6, c.white, Math.PI - side * .16);
      m.keel(side * 18.4, 15.4, 3, 6.1, 8.6, 1.7, c.pale, side * 1.92);
      for (const x of [8.8,13.6]) {
        m.rod(side * x, 21, 4.7, side * x, 25, 4.7, 4.3, c.steel);
        m.rod(side * x, 24, 4.7, side * x, 25.6 + m.move, 4.7, 2.8, c.ice);
      }
      const mainShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
      const active = mainShot && (p.fireWeapon === 2 ? side < 0 : p.fireWeapon === 3 ? side > 0 : side === (p.fireIndex % 2 ? 1 : -1));
      const kick = mainShot ? (active ? m.kick : m.kick * .28) : 0;
      m.group(side * 3.6, -19.2 + kick * 1.5, -10.8, 0, 0, 0, () => {
        m.wedge(0, 1, 1.2, 3.4, 6.8, 4.4, c.steel);
        m.box(0, -.4, 0, 2.2, 8.4, 1.9, c.pale);
        m.rod(0, -3, 0, 0, -9.7, 0, 1.2, c.white);
        m.rod(0, -7.2, 0, 0, -10.8, 0, 1.82, c.team);
        m.rod(0, -10.8, 0, 0, -11.2, 0, 1.24, c.dark);
        if (active && m.flash) m.ball(0, -12, 0, 2.4, 8 * m.flash, 2.4, c.hot);
      });
      if (m.detail) {
        m.box(side * 8.9, 16.9, 14.2, .8, 10, .5, c.dark, 0, .06);
        m.rod(side * 9, 20, 14.2, side * 9, 20.3, 16.3, .15, c.pale);
        m.box(side * 5.6, 16.3, 7.8, .8, 12.2, .8, c.mid);
        m.box(side * 9, 9.57, 11.9, 2.3, .6, 1.3, c.black);
        m.box(side * 9, 9.23, 12, 1.9, .19, .52, c.ice);
        m.rod(side * 6.6, .7, 2, side * 6.6, .7, 3.4, 3, c.steel);
        m.cyl(side * 6.6, .7, 3.6, 2.2, 2.2, .46, c.mid);
        for (let j=0; j<4; j++) {
          m.box(side * (7+j*.78), -1.5, 3, .33, 3.1, .52, c.deep, -.3*side, 0, side*.2);
          m.box(side * 1.48, -14.9+j*1.35, 4.59, 1.35, .66, .75, c.black);
          m.box(side * 13.9, 14+j*1.4, 7.46, 2.8, .72, .46, c.mid);
        }
      }
    }
  });
});

Models3D.unit(12, 'stormcaller', (m, p, c) => {
  // Four separately canted track pods around a narrow, raised carriage.
  m.keel(0, -0.81, 2.14, 3.64, 5.83, 1.87, c.steel, 0, 0.13);
  m.cyl(0, 0.61, 2.79, 3.52, 3.52, 1.61, c.dark);
  for (const s of [-1, 1]) {
    for (const end of [-1, 1]) {
      const front = end === -1;
      const length = front ? 5.36 : 4.35;
      const x = s * 2.62, d = end * (front ? 2.55 : 2.39);
      m.rod(s * 0.85, 0.5, 2.08, x, d * 0.47, 1.41, 1.45, c.mid);
      m.group(x, d, 0, (front ? 0 : Math.PI) + s * 0.29, 0, 0, () => {
        m.box(0, 0, 0.41, 1.35, length, 0.82, c.black);
        m.wedge(0, 0.02, 1.1, 1.79, length - 0.17, 1.52, c.steel, 0, 0.22);
        m.wedge(0, length * 0.26, 1.43, 1.88, 2.47, 1.49, c.pale, Math.PI, -0.11);
        if (m.detail) {
          m.keel(0, -0.81, 1.17, 1.42, length * 0.68, 0.92, c.dark, 0, 0.27);
          m.wedge(0, 1.13, 2.08, 1.34, 1.86, 0.48, c.white, Math.PI, 0.05);
          for (let i = 0; i < 4; i++) {
            const u = ((i + end * p.walk * 2) % 4 + 4) % 4;
            m.box(0, -length / 2 - 0.04 * Math.sin(u * Math.PI / 4),
              0.11 + 0.16 * u, 1.22, 0.11, 0.09, c.mid);
          }
        }
      });
    }
  }
  const brace = Math.max(Sprites.ease(1 - p.chargeIn / 0.9), Sprites.ease(1 - p.fireAge / 0.8));
  const sway = m.move * Math.sin(p.walk * Math.PI / 2.4);
  m.group(0, 0.47, 3.92 + sway * 0.11, p.turret, sway * 0.032, 0, () => {
    // The cab stays level between the two inclined banks. Its long canopy
    // falls away to the nose, leaving the rails visible above and below it.
    m.box(0, 0.21, 0.41, 4.12, 3.28, 2.21, c.dark);
    m.wedge(0, -1.03, 1.38, 2.95, 5.37, 2.93, c.white, 0, 0.18);
    m.keel(0, -2.02, 1.12, 2.83, 4.71, 1.42, c.pale, 0, 0.23);
    m.ball(0, -2.38, 2.09, 1.28, 2.68, 1.32, c.steel, 0, 0.41);
    m.ball(0, -2.48, 2.22, 1.07, 2.54, 1.23, '#9adce0', 0, 0.41);
    for (const s of [-1, 1]) {
      m.wedge(s * 1.38, -0.11, 1.18, 1.41, 4.73, 1.92, c.mid, s * 0.17, 0.16);
      m.wedge(s * 0.98, 0.94, 2.36, 0.67, 2.51, 1.47, c.pale, Math.PI, -0.08);
      if (m.detail) {
        m.wedge(s * 0.94, -2.21, 1.49, 0.41, 2.92, 0.78, c.white, -s * 0.18, 0.12);
        m.box(s * 0.19, 0.28, 2.88, 0.19, 1.61, 0.27, c.dark, 0, 0.32);
        m.box(s * 1.03, 2.04, 1.29, 0.79, 0.72, 1.57, c.black);
        m.box(s * 1.03, 2.43, 1.37, 0.49, 0.1, 0.38, c.glow);
      }
      // Each bank carries its two rails one above the other. The launch
      // angle is already steep at rest and rises slightly during a salvo.
      m.group(s * 3.09, 0.83, 0.62, 0, -0.49 - brace * 0.12, 0, () => {
        m.box(0, 0.66, 0.68, 1.73, 3.13, 3.81, c.steel);
        m.wedge(0, 1.49, 0.72, 2.19, 3.17, 4.65, c.white, Math.PI);
        m.wedge(s * 0.96, -0.34, 0.67, 0.96, 4.18, 3.75, c.white);
        m.wedge(0, -2.37, 0.72, 1.82, 3.84, 1.56, c.mid);
        m.cyl(0, 0.21, 0.58, 1.68, 1.68, 2.31, c.dark, 0, 0, Math.PI / 2);
        if (m.detail) {
          m.keel(s * 1.37, 0.28, 0.66, 3.67, 4.34, 0.69, c.white, 0, 0, s * Math.PI / 2);
          m.wedge(s * 1.59, 0.46, 0.66, 0.78, 3.54, 0.27, c.pale, 0, 0, s * Math.PI / 2);
          m.keel(0, 2.35, 0.77, 2.34, 2.32, 3.47, c.mid, Math.PI);
        }
        for (const upper of [false, true]) {
          const slot = (upper ? 2 : 0) + (s > 0 ? 1 : 0);
          const activeSide = p.fireWeapon === 0 ? -1 : p.fireWeapon === 1 ? 1 : (p.fireIndex % 2 ? 1 : -1);
          const active = s === activeSide && ((Math.floor(p.fireIndex / 2) % 2) === (upper ? 1 : 0));
          const loaded = p.fireAge > 0.85 || slot > p.fireIndex % 4;
          const h = upper ? 2.24 : -0.9;
          const back = active ? m.kick * 0.42 : 0;
          m.box(0, -1.48 + back, h, 1.37, 6.93, 1.44, c.dark);
          m.wedge(0, -3.46 + back, h, 1.74, 4.48, 2.07, c.team, Math.PI);
          m.wedge(0, -5.65 + back, h, 1.68, 0.91, 1.76, c.team);
          m.wedge(-s * 0.64, -2.83 + back, h, 0.83, 5.72, 1.71, c.deep, 0, 0.04);
          m.wedge(s * 0.66, -0.32 + back, h, 0.89, 4.57, 1.56, c.pale);
          m.rod(s * 0.66, -1.68 + back, h, s * 0.66, -4.04 + back, h, 0.67, c.black);
          if (loaded) {
            m.box(s * 0.66, -5.42, h, 0.67, 4.37, 0.67, c.white, 0, 0, Math.PI / 4);
            m.cone(s * 0.66, -8.01, h, 0.78, 0.78, 1.04, c.white, 0, Math.PI / 2);
            if (m.detail) m.wedge(s * 0.66, -6.61, h + 0.42, 0.16, 1.91, 0.07, c.gold);
          }
          if (m.detail) {
            m.keel(-s * 0.12, -3.46 + back, h + 0.67, 1.41, 4.21, 0.51, c.team, Math.PI);
            m.wedge(0, 0.44 + back, h + 0.64, 0.71, 3.69, 0.42, c.mid);
            m.cyl(s * 0.66, -2.91 + back, h, 0.86, 0.86, 0.49, c.steel, 0, Math.PI / 2);
            m.box(0, 2.07, h, 1.16, 0.57, 1.32, c.team);
          }
          if (active && m.flash) m.ball(s * 0.66, -5.31, h, 1.45 * m.flash, 4.2 * m.flash, 1.45 * m.flash, c.hot);
        }
      });
    }
  });
});
