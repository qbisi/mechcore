// Horizontal cooling louvers bracketed by narrow running lights.
function rearGrille3D(m, c, x, d, h, w, height) {
  m.box(x, d, h, w, height * 0.27, height, c.dark);
  for (const s of [-1, 1]) {
    m.box(x + s * w * 0.4, d + height * 0.13, h, w * 0.067, height * 0.12, height * 0.69, c.glow);
  }
  for (let i = -1; i <= 1; i++) {
    m.box(x, d + height * 0.15, h + i * height * 0.24, w * 0.62, height * 0.13, height * 0.112, c.mid, 0, -0.24);
  }
}

// A split armoured fender over each track. Drive sprockets and exposed
// tread shoes turn with distance travelled, including after a seek.
function trackPod3D(m, p, c, x, d, width, depth, cover) {
  const r = width * 0.39;
  const side = Math.sign(x);
  const run = depth - 2 * r;
  const phase = p.walk / r;
  m.box(x, d, r, width, depth, 2 * r, c.black);
  m.wedge(x, d, 2 * r, width * 1.12, depth * 0.93, 1.33 * r, cover, 0, 0.09);
  m.cyl(x + side * 0.47 * width, d - run / 2, r, 1.7 * r, 1.7 * r, width * 0.22,
    c.steel, 0, phase, Math.PI / 2);
  if (!m.detail) return;
  m.wedge(x + side * width * 0.58, d, r * 1.52, width * 0.26, depth * 0.75,
    1.52 * r, c.pale, 0, 0.16);
  m.wedge(x + side * width * 0.67, d, r * 1.63, width * 0.15, depth * 0.52,
    0.89 * r, c.mid, 0, 0.16);
  const wheels = Math.max(2, 1 + Math.floor(run / (1.77 * r)));
  for (let i = 0; i < wheels; i++) {
    const y = d + run * (i / (wheels - 1) - 0.5);
    if (i) m.cyl(x + side * 0.47 * width, y, r, 1.7 * r, 1.7 * r, width * 0.22,
      c.steel, 0, phase, Math.PI / 2);
    m.cyl(x + side * 0.59 * width, y, r, 1.1 * r, 1.1 * r, width * 0.07, c.dark, 0, 0, Math.PI / 2);
    m.box(x + side * 0.63 * width, y, r, width * 0.06, r * 0.95, r * 0.31, c.mid, 0, phase);
  }
  for (let i = 0; i < 5; i++) {
    const u = ((i + (phase * 5 / Math.PI)) % 5 + 5) % 5;
    const angle = 0.08 + (u / 5) * (Math.PI * 0.78);
    m.box(x, d - run / 2 - Math.sin(angle) * r * 0.92,
      Math.max(r * 0.25, r + Math.cos(angle) * r * 0.92),
      width * 0.93, r * 0.40, r * 0.16, c.dark, 0, angle);
  }
  m.box(x, d + depth * 0.22, 2.57 * r, width * 0.65, 0.22 * depth, 0.48 * r, c.dark);
  m.box(x, d - depth * 0.08, 2.46 * r, width * 0.74, 0.02 * depth, 0.16 * r, c.mid);
  m.box(x, d - depth * 0.436, 1.96 * r, width * 0.61, 0.08 * depth, 0.43 * r, c.deep);
  m.box(x, d - depth * 0.481, 1.96 * r, width * 0.38, 0.02 * depth, 0.21 * r, c.ice);
  for (let i = 0; i < 3; i++) {
    m.box(x, d + depth * (0.16 + 0.06 * i), 2.85 * r, width * 0.56, 0.03 * depth, 0.1 * r, c.mid);
  }
}

Models3D.unit(13, 'sledgehammer', (m, p, c) => {
  for (const s of [-1, 1]) {
    trackPod3D(m, p, c, s * 2.58, -1.72, 1.74, 4.91, c.pale);
    trackPod3D(m, p, c, s * 2.58, 3.05, 1.74, 4.36, c.pale);
    m.wedge(s * 2.58, -2.15, 1.62, 1.56, 3.6, 0.46, c.team, 0, 0.11);
    m.wedge(s * 2.58, 3.1, 1.62, 1.48, 2.8, 0.42, c.team, 0, -0.08);
  }
  m.box(0, 0.4, 1.6, 4.5, 8.1, 1.9, c.dark);
  m.wedge(0, -1.7, 2.1, 4.4, 5.4, 1.6, c.white, 0, 0.19);
  m.box(0, -2.5, 2.54, 2.6, 3.0, 0.18, c.team, 0, 0.24);
  if (m.detail) rearGrille3D(m, c, 0, 4.43, 1.55, 3.62, 1.06);
  m.group(0, 0, 2.7, p.turret, 0, 0, () => {
    m.cyl(0, 0.45, 0, 4.1, 4.1, 0.82, c.steel);
    m.box(0, 0.6, 0.86, 4.55, 3.85, 1.8, c.dark);
    m.wedge(0, 0.25, 1.36, 3.9, 3.35, 1.1, c.white);
    m.box(0, 0.35, 1.94, 2.4, 2.5, 0.22, c.team);
    for (const s of [-1, 1]) {
      m.wedge(s * 1.83, 0.04, 1.12, 1.25, 4.76, 1.6, c.team, s * 0.13, 0.08);
      m.wedge(s * 1.71, 3.01, 1.33, 1.05, 3.48, 0.83, c.pale, s * 0.13, 0.23);
      if (m.detail) m.wedge(s * 2.04, 3.06, 1.58, 0.36, 3.47, 0.41, c.team, s * 0.13, 0.23);
    }
    m.cyl(-0.87, 0.94, 1.94, 1.45, 1.45, 0.31, c.dark);
    const back = m.kick * 0.94;
    m.cyl(0, -4.1 + back, 0.96, 0.62, 0.62, 6.2, c.steel, 0, Math.PI / 2);
    m.wedge(0, -2.0 + back, 0.96, 1.68, 3.5, 1.66, c.team);
    m.wedge(0, -6.24 + back, 0.96, 1.38, 3.12, 1.07, c.team);
    if (m.flash) m.ball(0, -7.85 + back, 0.96, 1.85 * m.flash, 3.6 * m.flash, 1.85 * m.flash, c.hot);
    if (m.detail) {
      m.box(0.92, -1.23, 1.83, 0.96, 0.91, 0.54, c.deep);
      m.box(0.92, -1.69, 1.83, 0.73, 0.14, 0.35, c.glow);
      m.cyl(-0.87, 0.94, 2.13, 1.05, 1.05, 0.16, c.mid);
      for (const s of [-1, 1]) {
        m.box(s * 2.29, 0.91, 1.01, 0.14, 2.3, 0.85, c.deep);
        for (let i = 0; i < 3; i++) {
          m.box(s * 2.38, 0.45 + i * 0.52, 1.01, 0.07, 0.25, 0.61, c.light, 0, 0.31);
          m.box(s * 0.41, -7.49 + i * 0.37 + back, 0.96, 0.09, 0.15, 0.54, c.black);
        }
      }
      m.box(0, -2.39 + back, 1.52, 1.25, 0.26, 0.11, c.gold);
      m.box(0, 2.55, 0.91, 3.43, 0.26, 0.72, c.deep);
      m.box(0, 2.69, 0.91, 1.78, 0.09, 0.34, c.light);
      m.cyl(0, -7.76 + back, 0.96, 0.54, 0.54, 0.12, c.black, 0, Math.PI / 2);
      m.rod(1.6, 1.85, 1.4, 1.6, 3.25, 2.18, 0.08, c.gold);
    }
  });
});

Models3D.unit(14, 'hacker', (m, p, c) => {
  const linked = p.attacking || p.strike >= 0;
  const pulse = (1 + Math.sin(p.t * (linked ? 13 : 4))) * 0.5;
  const hip = 14.8 + 0.32 * m.move * Math.sin(p.walk * 1.7);
  // A tripod with armour cantilevered over each lower leg.
  for (let i = 0; i < 3; i++) {
    const phase = i * 2 * Math.PI / 3;
    const a = Math.PI + phase;
    const x = Math.sin(a), d = -Math.cos(a);
    const step = phase + p.walk * 0.72;
    const foot = d * 10 + 2.14 * m.move * Math.sin(step);
    const lift = Math.max(0, -Math.cos(step) - 0.28) * m.move * 3;
    const knee = 9.6 + lift * 0.6;
    m.rod(x * 2, d * 2, hip, x * 7.6, d * 7.6, knee, 1.43, c.steel);
    m.wedge(x * 5.2, d * 5.2, hip - 1.9, 3.13, 6.78, 2.62, c.team, a, 0.69);
    m.ball(x * 7.6, d * 7.6, knee, 2.9, 2.9, 2.9, c.dark);
    m.rod(x * 7.6, d * 7.6, knee, x * 10, foot, lift + 0.19, 0.84, c.steel);
    m.wedge(x * 9, (d * 7.6 + foot) / 2, (knee + lift) / 2 + 0.72,
      2.79, 8.8 - lift * 0.35, 2.47, c.white, a, 1.33);
    if (m.detail) {
      m.rod(x * 3, d * 3, hip - 1, x * 6.8, d * 6.8, knee - 1.5, 0.74, c.mid);
      m.wedge(x * 9.64, (d * 7.6 + foot) / 2, knee - 1.8, 1.41, 3.87, 1.46, c.deep, a, 1.34);
    }
  }
  m.group(0, 0, hip, p.turret, 0.06 * m.move, 0, () => {
    m.cyl(0, 0, 0, 8.7, 8.7, 2.03, c.dark);
    m.cone(0, 0, 0.86, 9.23, 9.23, 2.31, c.white);
    m.cyl(0, 0, 1.92, 5.21, 5.21, 0.68, c.team);
    m.ball(0, 0, 2.16, 3.52, 3.52, 0.7 + pulse * (linked ? 2.2 : 0.47), c.glow);
    if (m.detail) for (let i = 0; i < 8; i++) {
      const a = i * Math.PI / 4;
      m.wedge(3.88 * Math.sin(a), -3.88 * Math.cos(a), 1.14, 1.36, 3.1, 0.78,
        i % 2 ? c.team : c.pale, a, 0.62);
    }
    // Five control cables converge on the link: two outer lower spiked cables
    // (0, 3), two upper inner pincer claws (1, 2), and a fifth central dorsal claw (4).
    for (const s of [-1, 1]) for (const high of [false, true]) {
      let x = s * 2, d = 1.7, h = -0.4;
      const sway = 0.55 * Math.sin(1.8 * p.t + s + Number(high));
      const count = m.detail ? 12 : 6;
      for (let i = 1; i <= count; i++) {
        const u = i / count, arc = Math.sin(Math.PI * u);
        const nx = s * (2 + (high ? 2.4 : 6.8) * u + 2.8 * arc) + sway * u;
        const nd = 1.7 + 7.2 * arc - u * (linked ? 10.6 : 8.4);
        const nh = -0.4 + (high ? 9.6 : -1.2) * u + arc * (high ? 4.4 : 6.2) - (linked ? u * 1.2 : 0);
        m.rod(x, d, h, nx, nd, nh, 0.66, c.steel);
        if (m.detail) {
          const ringColor = linked && i % 4 === 0 ? c.glow : (i % 3 === 0 ? c.team : c.mid);
          m.ball(nx, nd, nh, 0.72, 0.72, 0.72, ringColor);
        }
        x = nx; d = nd; h = nh;
      }
      m.cyl(x, d, h, 1.61, 1.61, 1.51, c.white, 0, Math.PI / 2);
      m.cyl(x, d - 0.7, h, 1.95, 1.95, 0.44, c.glow, 0, Math.PI / 2);
      if (high) {
        for (const j of [-1, 1]) {
          const gap = j * (linked ? 1.4 : 0.72);
          m.rod(x, d, h, x, d - 1.24, h + gap, 0.48, c.mid);
          m.wedge(x, d - 2.0, h + gap, 0.53, 1.92, 0.6, c.white, 0, j * 0.21);
        }
      } else m.cone(x, d - 1.81, h, 1.67, 1.67, 2.17, c.steel, 0, Math.PI / 2);
      if (linked) m.ball(x, d - 2.9, h, 0.8 + pulse, 2, 0.8 + pulse, c.ice);
    }
    // Fifth middle control claw arching from the rear dorsal spine over the core.
    {
      let x = 0, d = 2.6, h = 1.6;
      const sway = 0.30 * Math.sin(1.8 * p.t + 0.5);
      const count = m.detail ? 10 : 6;
      m.box(0, 2.8, 1.4, 2.4, 1.4, 1.6, c.steel);
      for (let i = 1; i <= count; i++) {
        const u = i / count, arc = Math.sin(Math.PI * u);
        const nx = sway * arc;
        const nd = 2.6 + 2.8 * arc - u * (linked ? 11.2 : 9.0);
        const nh = 1.6 + 3.8 * u + 3.6 * arc - (linked ? u * 0.9 : 0);
        m.rod(x, d, h, nx, nd, nh, 0.72, c.steel);
        if (m.detail) {
          const ringColor = linked && i % 4 === 0 ? c.glow : (i % 3 === 0 ? c.pale : c.mid);
          m.ball(nx, nd, nh, 0.78, 0.78, 0.78, ringColor);
        }
        x = nx; d = nd; h = nh;
      }
      m.cyl(x, d, h, 1.85, 1.85, 1.65, c.white, 0, Math.PI / 2);
      m.cyl(x, d - 0.76, h, 2.15, 2.15, 0.48, c.glow, 0, Math.PI / 2);
      const spread = linked ? 1.45 : 0.78;
      for (const [jx, jh] of [[-1, 0], [1, 0], [0, -1], [0, 1]]) {
        m.rod(x, d, h, x + jx * spread, d - 1.32, h + jh * spread, 0.48, c.mid);
        m.wedge(x + jx * spread, d - 2.08, h + jh * spread, 0.56, 1.98, 0.58, c.white, jx * -0.22, jh * 0.22);
      }
      m.cone(x, d - 1.5, h, 0.8, 0.8, 1.4, c.steel, 0, Math.PI / 2);
      if (linked) m.ball(x, d - 2.85, h, 0.95 + pulse, 2.1, 0.95 + pulse, c.ice);
    }
  });
});

Models3D.unit(15, 'arclight', (m, p, c) => {
  const phase = p.walk * Math.PI / 3;
  const charge = Math.max(0, 1 - p.chargeIn / 0.7);
  for (const s of [-1, 1]) {
    const d = s * Math.sin(phase) * m.move * 1.65;
    const lift = Math.max(0, -s * Math.cos(phase)) * m.move * 1.4;
    m.wedge(s * 2.8, d - 0.28, lift + 1.82, 2.67, 6.1, 2.65, c.white, 0, 0.19);
    m.box(s * 2.8, d + 0.15, lift + 0.48, 2.1, 5.75, 0.96, c.deep);
    const knee = d * 0.5 - 2.26;
    m.rod(s * 2.8, d + 1.1, lift + 1.8, s * 2.7, knee, lift + 5.85, 1.73, c.dark);
    m.rod(s * 2.7, knee, lift + 5.85, s * 2.44, 1.73, 11.28, 2.39, c.team);
    m.wedge(s * 2.75, knee + 1.78, 8.6 + lift / 2, 3.24, 6.8, 2.92, c.white, 0, 0.92);
    m.cyl(s * 2.72, knee, lift + 5.85, 2.61, 2.61, 2.8, c.mid, 0, 0, Math.PI / 2);
    if (m.detail) {
      m.rod(s * 3.47, d + 1.17, lift + 1.8, s * 3.47, knee, lift + 5.85, 0.29, c.pale);
      m.box(s * 2.8, d + 3.2, lift + 1.72, 1.92, 2.61, 2.73, c.team, 0, -0.37);
      for (const end of [-1, 1]) {
        m.box(s * 2.8, d + 3.68 + end * 0.46, lift + 3.02 - end * 0.18, 1.67, 0.29, 0.17, c.white, 0, -0.37);
      }
    }
  }
  m.group(0, 0, 11.44 + 0.28 * m.move * Math.cos(2 * phase), p.turret, -m.kick * 0.08, 0, () => {
    m.box(0, 0, 0.7, 10.16, 7.9, 3.92, c.dark);
    for (const s of [-1, 1]) {
      m.wedge(s * 3.4, -0.68, 1.83, 4.81, 10.1, 3.59, c.white, s * 0.18, 0.12);
      m.wedge(s * 2.48, 3.5, 3.13, 1.51, 4.4, 1.58, c.deep, Math.PI, -0.29);
      m.rod(s * 4.13, 1.52, 0, s * 7.85, 1.39, -1.46, 1.17, c.steel);
      // Two slanted splints hanging outside each knee.
      m.group(s * (7.55 + charge * 0.59), 0, -1.87, s * 0.1, 0.38, s * 0.09, () => {
        m.wedge(0, -0.2, 1.18, 1.68, 9.7, 2.14, c.team);
        m.wedge(0, 0, -1.26, 1.41, 9.4, 2.08, c.pale, Math.PI);
        for (const y of [-1.23, 1.23]) m.box(0, y, 0, 1.43, 0.51, 2.72, c.steel);
        if (m.detail) {
          m.wedge(s * 0.51, -0.48, 1.12, 0.72, 7.4, 0.98, c.deep);
          m.wedge(s * 0.35, -0.71, -1.32, 0.81, 7.6, 1.36, c.team, Math.PI);
        }
      });
      if (m.detail) {
        m.box(s * 4.27, -5.26, 1.63, 1.76, 0.86, 0.78, c.dark, s * 0.18);
        m.box(s * 4.34, -5.69, 1.66, 1.32, 0.17, 0.4, c.glow, s * 0.18);
        rearGrille3D(m, c, s * 2.62, 4.16, 2.01, 2.96, 2.42);
      }
    }
    const d = -5.5 + m.kick * 1.16;
    m.box(0, -0.6, 2.74, 3.3, 7.1, 3.3, c.steel);
    if (m.detail) {
      for (let i = 0; i < 6; i++) {
        m.box(0, -3.0 + i * 0.9, 4.41, 2.49, 0.47, 0.23, charge * 6 >= 6 - i ? c.glow : c.dark);
      }
      m.ball(-3.54, -2.09, 3.24, 2.23, 4.59, 1.85, c.steel);
      m.ball(-3.54, -2.2, 3.41, 1.83, 4.32, 1.57, c.light);
      m.cyl(3.39, -2, 3.26, 1.81, 1.81, 4.1, c.mid, 0, Math.PI / 2);
      m.cyl(3.39, -3.46, 3.26, 1.98, 1.98, 0.42, c.team, 0, Math.PI / 2);
    }
    m.cyl(0, d + 1.2, 2.55, 3.85, 3.85, 4.2, c.team, 0, Math.PI / 2);
    m.cyl(0, d - 1, 2.55, 3.12, 3.12, 0.73, c.black, 0, Math.PI / 2);
    const aperture = 1.05 + charge * 1.65 + m.flash * 3.1;
    m.ball(0, d - 1.31, 2.55, aperture, 0.52 + m.flash * 4, aperture, c.glow);
  });
});

Models3D.unit(16, 'phoenix', (m, p, c) => {
  const bank = Math.sin(p.walk * 0.17) * m.move;
  m.group(0, 0, 0.3 * Math.sin(p.t * 2.7), 0, 0.08 * m.move - m.kick * 0.13, bank * 0.19, () => {
    m.wedge(0, -2.4, 0, 3.4, 7.3, 2.8, c.white, 0, 0.1);
    m.box(0, 0.71, 0, 4.3, 4.2, 1.82, c.team);
    m.ball(0, -1.8, 1.05, 1.85, 4.0, 1.42, c.dark);
    m.ball(0, -2.1, 1.24, 1.5, 3.3, 1.2, c.ice);
    if (m.detail) {
      m.box(0, -4.67, 0.65, 0.37, 2.31, 0.21, c.team, 0, 0.13);
      m.box(0, -1.95, 1.86, 0.19, 2.14, 0.16, c.steel);
      m.cone(0, -6.4, 0, 1.37, 1.15, 1.04, c.team, 0, Math.PI / 2);
    }
    for (const s of [-1, 1]) {
      m.box(s * 2.47, -0.42, 0.38, 4.14, 1.6, 1.41, c.steel);
      m.wedge(s * 3.61, -0.56, 0.27, 1.96, 3.37, 2.25, c.white);
      // Twin vanes hinge open vertically and trail further back at speed.
      for (const wing of [-1, 1]) {
        const open = 0.62 + 0.28 * m.kick - 0.18 * m.move;
        m.group(s * 3.75, -0.37, 0.44, s * (0.3 + 0.18 * m.move), 0, -s * wing * open, () => {
          m.wedge(s * 3.11, 0, 0, 1.87, 6.44, 0.65, c.team, s * Math.PI / 2);
          m.box(s * 6.23, 0, 0, 0.44, 1.63, 0.51, c.deep);
          if (m.detail) {
            m.box(s * 5.58, 0, 0, 0.19, 0.98, 0.44, c.light);
            m.wedge(s * 0.71, 0, 0, 2.11, 2.59, 0.83, c.mid, s * Math.PI / 2);
          }
        });
      }
      m.wedge(s * 2.41, 2.6, 0.71, 1.39, 6.8, 1.29, c.white, Math.PI, -0.07);
      for (const stabilizer of [-1, 1]) {
        m.wedge(s * (2.48 + stabilizer * 0.67), 5.05, 1.62, 0.96, 2.7, 1.56, c.pale,
          -s * stabilizer * 0.59, 0.72, s * stabilizer * 0.19);
        m.box(s * (2.48 + stabilizer * 1.21), 5.75, 2.48, 0.73, 0.77, 0.5, c.team);
      }
      m.cyl(s * 1.16, 2.5, -0.1, 1.55, 1.55, 3.3, c.steel, 0, Math.PI / 2);
      m.cone(s * 1.16, 4.35 + 0.4 * m.move, -0.1, 1.16, 1.16, 1.18 + m.move, c.glow, 0, -Math.PI / 2);
      m.cyl(s * 3.61, -3.41 + 0.55 * m.kick, 0.27, 0.61, 0.61, 5.84, c.dark, 0, Math.PI / 2);
      if (m.detail) {
        m.cyl(s * 3.61, -6.29 + 0.55 * m.kick, 0.27, 0.53, 0.53, 0.19, c.ice, 0, Math.PI / 2);
        m.wedge(s * 2.37, -0.51, 1.77, 0.49, 2.47, 0.95, c.team, 0, -1.04);
        m.cyl(s * 1.16, 3.56, -0.1, 1.77, 1.77, 0.46, c.deep, 0, Math.PI / 2);
      }
      if (m.flash) m.ball(s * 3.61, -6.35, 0.27, 1, 4 * m.flash, 1, c.ice);
    }
  });
});

Models3D.unit(17, 'war_factory', (m, p, c) => {
  m.box(0, 0, 7.5, 43, 49, 9, c.dark);
  m.wedge(0, -1, 12.6, 39, 53, 11, c.steel);
  m.wedge(0, -22, 12, 25, 27, 9, c.white, 0, 0.18);
  m.wedge(0, -23.5, 16.4, 15, 18, 2.4, c.team, 0, 0.18);
  m.wedge(0, -26, 6.84, 18, 20, 5, c.steel);
  m.box(0, -35.74, 7.41, 7.93, 0.77, 1.15, c.ice);
  if (m.detail) for (let i = -2; i <= 2; i++) m.wedge(i * 1.68, -35.34, 8.73, 1.18, 3.52, 1.33, c.mid, 0, 1.24);
  m.box(0, 23, 11.4, 28, 20, 11, c.dark);
  m.box(0, 23, 17.0, 26, 16, 1.4, c.team);
  if (m.detail) rearGrille3D(m, c, 0, 33, 11.4, 22, 7.9);
  for (const s of [-1, 1]) {
    for (const end of [-1, 1]) {
      trackPod3D(m, p, c, s * 18, end * 26, 8.62, 18.6, c.pale);
      trackPod3D(m, p, c, s * 26, end * 7.9, 9.43, 14.62, c.dark);
      m.wedge(s * 18, end * 22, 10, 9.7, 18.52, 7.35, c.white, end > 0 ? Math.PI : 0, 0.23);
      m.wedge(s * 18, end * 20, 12.74, 5.4, 17.2, 2.8, c.team, end > 0 ? Math.PI : 0, 0.23);
    }
    m.wedge(s * 25.7, 0, 12.4, 13.6, 30, 11, c.white);
    m.wedge(s * 27.7, 0, 14, 10.9, 23, 12, c.team, Math.PI);
    m.box(s * 25.0, 5.5, 16.0, 11.2, 28, 1.6, c.team);
    // Two independent twin-barrel main cannon turrets per side pod (0/1 left, 2/3 right).
    for (const [sub, d, z] of [[0, -0.5, 16.5], [1, 13.7, 18.6]]) {
      const idx = (s < 0 ? 0 : 2) + sub;
      const wRot = p.weaponRotations?.get(idx) ?? 0;
      const firing = p.fireWeapon != null ? p.fireWeapon === idx : (p.fireIndex % 4) === idx;
      const kick = firing ? m.kick * 2.4 : 0;
      m.group(s * 25.0, d, z, wRot, 0, 0, () => {
        m.cyl(0, 0, 0, 8.2, 8.2, 2.6, c.dark);
        m.wedge(0, 0.4, 2.1, 7.2, 8.2, 3.8, c.team);
        m.box(0, 1.4, 3.6, 3.8, 3.8, 1.2, c.steel);
        m.group(0, kick, 2.0, 0, 0, 0, () => {
          for (const bx of [-1.5, 1.5]) {
            m.rod(bx, -1.5, 0, bx, -11.4, 0, 1.35, c.dark);
            m.wedge(bx, -5.8, 0.35, 1.7, 6.4, 1.8, c.white);
            m.box(bx, -11.1, 0, 1.6, 1.5, 1.6, c.black);
            if (firing && m.flash) m.ball(bx, -12.4, 0, 2.6 * m.flash, 6.2 * m.flash, 2.6 * m.flash, c.hot);
          }
        });
      });
    }
    m.wedge(s * 9.5, -13.5, 16.74, 9.21, 17.12, 6.8, c.team, s * 0.43, 0.28);
    m.wedge(s * 9.5, 11.5, 18.5, 9.1, 14.73, 6.81, c.team, Math.PI - s * 0.43, 0.28);
    m.cyl(s * 8, 23, 17, 14, 14, 3.4, c.steel);
    m.cyl(s * 8, 23, 18.8, 12, 12, 0.9, c.black);
    m.cyl(s * 8, 23, 19.8, 4, 4, 1.9, c.team);
    for (let i = 0; i < 6; i++) {
      const a = Math.PI * i / 3 + s * (4.2 * p.t + p.walk * 0.14);
      m.box(s * 8 + 3.45 * Math.cos(a), 23 + 3.45 * Math.sin(a), 19.5,
        4.6, 1.63, 0.77, c.pale, a + 0.31, 0.21);
    }
    if (m.detail) {
      for (let i = 0; i < 6; i++) {
        m.box(s * 31.4, -6.5 + i * 2.35, 13, 1.2, 0.95, 7.29, c.deep, 0, 0.26, s * 0.31);
        m.box(s * 5.4, -31 + i * 1.3, 13.28 + i * 0.32, 2.32, 0.58, 0.74, c.steel);
      }
      m.wedge(s * 26.81, -11.54, 13.07, 10.44, 10.12, 5.91, c.pale, s * 0.32, 0.23);
      m.wedge(s * 18, -27.46, 10.91, 3.91, 14.23, 2.64, c.mid, 0, 0.21);
      m.box(s * 27, 0, 19.64, 7.4, 4.85, 0.49, c.deep);
      m.wedge(s * 13.4, -5, 18.2, 6.84, 21.62, 6.7, c.white, s * 0.69, 0.17);
      m.wedge(s * 13.4, 5, 18.2, 6.84, 21.62, 6.7, c.white, Math.PI - s * 0.69, 0.17);
      // Four small corner missile-interceptor mounts (Bone_TurretA_01..04).
      for (const id of [-13.6, 24.8]) {
        m.cyl(s * 11.6, id, 20.0, 2.8, 2.8, 1.8, c.dark);
        m.cyl(s * 11.6, id, 21.2, 1.9, 1.9, 1.1, c.team);
      }
    }
    m.rod(s * 16, 15, 18, s * 16, 15, 23.6, 0.65, c.dark);
    m.cyl(s * 16, 15, 23.8, 1.35, 1.35, 1.0, c.hot);
  }
  // Stowed transverse production gantry arm across the forward deck (native prefab).
  m.cyl(-7.5, -8.5, 19.4, 10.4, 10.4, 2.8, c.dark);
  m.cone(-7.5, -8.5, 21.2, 7.8, 7.8, 2.2, c.team);
  m.box(1.5, -8.5, 21.8, 26.0, 4.8, 2.8, c.dark);
  m.box(2.5, -8.5, 23.0, 21.0, 3.2, 1.6, c.steel);
  m.box(10.8, -8.5, 22.8, 5.8, 3.8, 2.2, c.team);
  if (m.detail) m.box(-8.0, -8.5, 23.6, 3.6, 2.2, 1.2, c.gold);
});

Models3D.unit(18, 'wraith', (m, p, c) => {
  // The outer band spins independently of the eight aiming ventral turrets.
  const flyTransition = p.flyBlend > 0.02 && p.flyBlend < 0.98 ? Math.sin(p.flyBlend * Math.PI) : 0;
  m.group(0, 0, 0.39 * Math.sin(p.t * 1.9), 0, m.move * 0.11, 0, () => {
    m.cyl(0, 0, -0.13, 19.5, 19.5, 1.65, c.dark);
    m.cyl(0, 0, 0, 11, 11, 4, c.deep);
    m.cone(0, 0, 2, 10.8, 10.8, 3.7, c.team);
    m.ball(0, 0, 3.1, 4.8, 4.8, 3.1 + m.flash * 2, c.glow);
    m.ball(0, 0, -1.5, 7 + flyTransition * 1.4, 7 + flyTransition * 1.4, 4.1 + flyTransition * 2.8, c.glow);
    if (m.detail) {
      for (let i = 0; i < 12; i++) {
        const a = Math.PI * i / 6 - p.t * 0.21;
        const x = Math.sin(a), d = -Math.cos(a);
        m.box(x * 4.22, d * 4.22, 3.17, 1.29, 2.76, 1.18, c.deep, a, 0.54);
        m.box(x * 4.22, d * 4.22, 3.77, 0.43, 1.62, 0.18, i % 3 ? c.team : c.glow, a, 0.54);
      }
    }
    for (let i = 0; i < 16; i++) {
      const a = i * Math.PI / 8 + p.t * 0.56;
      const x = Math.sin(a), d = -Math.cos(a);
      m.box(x * 10.9, d * 10.9, 0, 4.82, 3.76, 3.6, i % 4 ? c.white : c.steel, a);
      m.wedge(x * 12.71, d * 12.71, 0, 1.19, 5.16, 2.44, c.team, a + 1.39, 0, 0.18);
      if (i % 4 === 0) m.box(x * 7, d * 7, 0, 2.65, 6.2, 2.55, c.dark, a);
      else m.wedge(x * 10.99, d * 10.99, 2, 4.78, 3.81, 1.96, c.white, a, 0.34);
      if (m.detail) {
        if (i % 4) {
          m.cyl(x * 7.34, d * 7.34, 1.46, 1.55, 1.55, 1.45, c.gold);
          m.box(x * 11, d * 11, 2.8, 2.47, 0.4, 0.41, c.pale, a, 0.34);
          m.wedge(x * 13.01, d * 13.01, 0.73, 0.53, 3.47, 1.56, c.deep, a, -1.37);
        } else {
          m.box(x * 8.85, d * 8.85, 1.41, 3.13, 4.81, 1.24, c.dark, a);
          m.cyl(x * 10.1, d * 10.1, 2, 2.25, 2.25, 0.74, c.team);
          m.cyl(x * 10.1, d * 10.1, 2.45, 1.26, 1.26, 0.29, c.glow);
        }
      }
    }
    for (let i = 0; i < 8; i++) {
      const a = (i - 3.5) * Math.PI / 6;
      const x = Math.sin(a), d = -Math.cos(a);
      const active = (p.fireWeapon ?? p.fireSlot ?? p.fireIndex % 8) === i;
      const wRot = p.weaponRotations?.get(i) ?? a;
      m.group(6.4 * x, 6.4 * d, -1.6, wRot, 0, 0, () => {
        m.box(0, -0.5, 0, 1.78, 5.2, 1.9, c.dark);
        m.ball(0, -2.6, -0.35, 1.55, 1.55, 1.55 + (active ? m.flash * 4 : 0), c.glow);
      });
    }
  });
});

// Walk in alternating diagonals (four legs) or tripods (six). Feet lift
// only on the forward stroke. Both rods meet at the same moving knee.
function walkerFeet3D(m, p, c, span, reach, legs, plate) {
  const phase = p.walk * Math.PI / 4;
  for (const s of [-1, 1]) {
    for (let i = 0; i < legs / 2; i++) {
      const row = i * 4 / (legs - 2) - 1;
      const step = s * (i % 2 ? -1 : 1) * m.move;
      const lift = Math.max(0, -step * Math.cos(phase)) * 1.8;
      const x = s * span * (row ? 0.87 : 1);
      const d = row * reach + step * Math.sin(phase) * 1.9;
      const knee = 6.9 + lift * 0.58;
      const elbowX = x * 0.48, elbowD = d * 0.49;
      const elbowH = 3.6 + lift * 0.45;
      const kneeX = x * 0.77, kneeD = d * 0.79;
      m.rod(s * 2.8, row * 2.5, 5.71, elbowX, elbowD, elbowH, 2.04, c.steel);
      m.rod(elbowX, elbowD, elbowH, kneeX, kneeD, knee, 2.17, c.dark);
      m.rod(kneeX, kneeD, knee, x, d, lift + 0.92, 2.08, c.dark);
      m.box(kneeX, kneeD, knee, 3.72, 3.19, 2.38, plate, s * row * 0.51, 0, -s * 0.17);
      // A tapered shin follows the knee. Only the narrow claw contacts the ground.
      const yaw = Math.atan2(x - kneeX, kneeD - d);
      const pitch = Math.atan2(knee - lift - 0.9, Math.hypot(x - kneeX, d - kneeD));
      m.group((x + kneeX) / 2, (d + kneeD) / 2, (knee + lift + 1.0) / 2, yaw, pitch, 0, () => {
        m.wedge(0, 0, 0.43, 3.89, 6.7, 3.39, c.pale);
        m.wedge(0, -0.36, 1.24, 2.46, 6.1, 2.11, c.white);
        m.wedge(0, 2.14, 1.99, 2.86, 2.59, 1.34, c.team);
        if (m.detail) {
          m.box(0, -0.17, 2.05, 1.24, 2.97, 0.42, c.black, 0, 0.091);
          m.box(0, -0.16, 2.28, 0.42, 2.34, 0.15, c.light, 0, 0.091);
          m.rod(1.19, 2.4, -0.72, 1.19, -2.17, -0.72, 0.52, c.mid);
          m.rod(1.19, 2.4, -0.72, 1.19, 0.47, -0.72, 0.77, c.deep);
        }
      });
      m.wedge(x, d, 1.51 + lift, 2.61, 2.82, 2.97, c.dark, yaw, 1.22);
      if (m.detail) {
        m.cyl(elbowX, elbowD, elbowH, 2.48, 2.48, 2.57, c.mid, yaw, 0, Math.PI / 2);
        m.cyl(elbowX, elbowD, elbowH, 1.12, 1.12, 2.81, c.gold, yaw, 0, Math.PI / 2);
      }
    }
  }
  m.cyl(0, 0, 4.55, 9.6, 10.4, 3.7, c.dark);
}

Models3D.unit(19, 'scorpion', (m, p, c) => {
  const siege = Math.max(0, Math.min(1, p.attackMode || 0));
  walkerFeet3D(m, p, c, 11.1 + siege * 1.1, 9.6 + siege * 0.6, 6, c.white);
  const hullDrop = -0.75 * siege;
  m.wedge(0, 0.94, 6.44 + hullDrop, 9.37, 16.67, 4.73, c.steel);
  for (const s of [-1, 1]) {
    m.wedge(s * 3.78, 0.16, 7.68 + hullDrop, 4.5, 13.82, 3.19, c.white, -s * 0.29, 0.06, s * 0.29);
    if (siege > 0.02) {
      m.box(s * 5.6, 1.2, 4.8 + hullDrop, 1.4 * siege, 7.2, 2.2, c.team, -s * 0.18);
    }
  }
  m.wedge(0, -4.61, 5.7 + hullDrop, 6.1, 3.6, 2.69, c.team);
  m.box(0, -6.48, 5.6 + hullDrop, 4.48, 0.27, 0.86, siege > 0.3 ? c.ice : c.glow);
  if (m.detail) rearGrille3D(m, c, 0, 8.73, 5.7 + hullDrop, 6.8, 2.77);
  m.group(0, 0, 8.39 + hullDrop, p.turret, 0.32 * siege, 0, () => {
    m.cyl(0, 0, 0, 8.9, 8.9, 2.9, c.steel);
    const back = 2.32 * m.kick;
    m.box(0, 2 + back, 3.4, 4, 16, 4.1, c.dark, 0, 0.09);
    for (const s of [-1, 1]) {
      m.wedge(s * 2.28, 2.83 + back, 3.7, 2.77, 12.48, 5.59, c.team, -s * 0.14, 0.13);
      m.wedge(s * 1.53, -5.48 + back, 2.86, 1.86, 10.8, 3.22, c.team, 0, 0.09);
      m.box(s * 0.81, -6.71 + back, 2.66, 0.28, 8.74, 1.16, c.glow, 0, 0.09);
      if (m.detail) {
        for (let i = 0; i < 4; i++) {
          m.box(s * 2, -3.75 + back - i * 1.55, 3 - i * 0.14, 1, 0.5, 3.52, c.pale, 0, 0.09);
          m.box(s * 2.32, 2.34 + back + 1.13 * i, 5.49 + i * 0.31, 1.7, 0.56, 0.52, c.deep, -s * 0.17, 0.24);
        }
        m.box(s * 2.22, 6.61 + back, 6.89, 1.68, 0.61, 0.29, c.gold, -s * 0.17, 0.13);
        m.box(s * 3.36, 4.5 + back, 3.67, 0.72, 5.2, 1.57, c.deep, -s * 0.17, 0.13);
        m.box(s * 3.79, 4.5 + back, 3.67, 0.22, 3.64, 0.62, c.light, -s * 0.17, 0.13);
      }
    }
    if (m.detail) {
      m.box(0, -2.15 + back, 5.06, 1.55, 7.35, 0.28, c.black, 0, 0.09);
      m.box(0, -2.15 + back, 5.21, 0.51, 6.08, 0.19, c.glow, 0, 0.09);
    }
    if (m.flash) m.ball(0, -11.4 + back, 2.3, 3.8 * m.flash, 8.9 * m.flash, 3.8 * m.flash, c.glow);
  });
});

Models3D.unit(20, 'fire_badger', (m, p, c) => {
  const charging = p.mode === 'suicide_charge' || Boolean(p.invincible);
  const chargeGlow = charging ? (0.75 + 0.25 * Math.sin(p.t * 22)) : 0;
  m.box(0, -0.48, 2.44, 8.7, 13.68, 3.37, c.dark);
  m.wedge(0, -4.9, 3.82, 8.12, 5.4, 1.75, charging ? '#ffd15c' : c.team, 0, 0.22);
  m.cyl(0, 5.92, 5.28, 3.54, 3.54, 9.7, charging ? '#ffae34' : '#ef712b', 0, 0, Math.PI / 2);
  if (charging) {
    const jet = 4.5 + 2.2 * chargeGlow;
    for (const s of [-1, 1]) {
      m.cone(s * 3.1, 7.4 + jet / 2, 3.4, 2.1, 2.1, jet, c.hot, 0, -Math.PI / 2);
      m.cone(s * 3.1, 7.0 + jet * 0.35, 3.4, 1.1, 1.1, jet * 0.65, '#fff3b0', 0, -Math.PI / 2);
    }
  }
  for (const s of [-1, 1]) {
    trackPod3D(m, p, c, s * 4.5, -5.2, 3.65, 7.2, c.white);
    trackPod3D(m, p, c, s * 4.3, 3.3, 3.46, 6.75, c.pale);
    m.cyl(s * 4.61, 5.92, 5.28, 3.88, 3.88, 1.21, c.deep, 0, 0, Math.PI / 2);
    m.cyl(s * 1.53, 5.92, 5.28, 3.79, 3.79, 0.8, c.dark, 0, 0, Math.PI / 2);
    m.rod(s * 1.7, 1, 5.1, s * 4.5, 2.92, 5.34, 0.62, c.black);
    m.rod(s * 4.5, 2.92, 5.34, s * 4.5, 5.92, 5.28, 0.62, c.black);
    for (const x of [3.65, 5.28]) {
      m.wedge(s * x, -8.67, 1.81, 1.23, 4.91, 1.89, c.white, 0, 0.57);
      m.box(s * x, -8.25, 2.68, 1.39, 0.83, 0.41, c.team, 0, 0.57);
    }
    if (m.detail) {
      for (let i = 0; i < 6; i++) {
        const a = i * Math.PI / 6;
        m.rod(s * 0.09, 5.92 + 1.77 * Math.cos(a), 5.28 + 1.77 * Math.sin(a),
          s * 4.3, 5.92 + 1.77 * Math.cos(a), 5.28 + 1.77 * Math.sin(a), 0.19, '#933818');
      }
      m.cyl(s * 5.22, 5.92, 5.28, 2.3, 2.3, 0.19, c.gold, 0, 0, Math.PI / 2);
      m.cyl(s * 5.38, 5.92, 5.28, 1.38, 1.38, 0.19, c.black, 0, 0, Math.PI / 2);
      m.box(s * 1.95, -5.42, 4.61, 1.62, 3.84, 0.51, c.deep, 0, 0.22);
      for (let i = 0; i < 3; i++) m.box(s * 1.95, -6.45 + i * 1.06, 4.72 + 0.24 * i, 1.32, 0.49, 0.22, c.gold, s * 0.24, 0.22);
    }
  }
  const flame = m.flare(0.3);
  m.group(0, 0, 5.3, p.turret, -m.kick * 0.057, 0, () => {
    m.cyl(0, 0, 0, 6.91, 6.91, 2.64, c.team);
    m.wedge(0, 0, 1.3, 4.29, 5.41, 3.35, c.deep);
    m.wedge(0, 1.87, 3.11, 1.53, 2.77, 0.73, c.team, Math.PI, -0.63);
    m.cyl(0, -4.4 + 0.1, 1.27, 2.32, 2.32, 5.6, c.mid, 0, Math.PI / 2);
    m.cyl(0, -3.55, 1.27, 2.77, 2.77, 0.78, c.gold, 0, Math.PI / 2);
    m.cyl(0, -7.65, 1.27, 1.72, 1.72, 2.85, flame ? '#f7cbff' : '#bb70fc', 0, Math.PI / 2);
    m.cone(0, -9.54, 1.27, 2.93, 2.93, 2.05, c.white, 0, Math.PI / 2);
    if (m.detail) {
      m.cyl(0, -10.58, 1.27, 1.44, 1.44, 0.29, c.black, 0, Math.PI / 2);
      m.cyl(0, -10.75, 1.27, 0.76, 0.76, 0.17, c.hot, 0, Math.PI / 2);
      for (let i = 0; i < 3; i++) m.box(0, -1.11 + i * 0.84, 2.74, 2.44, 0.38, 0.21, c.team);
    }
    for (const s of [-1, 1]) {
      m.wedge(s * 1.53, -9.41, 1.27, 0.65, 2.87, 1.06, c.dark, s * 0.25);
      m.wedge(s * 2.11, -3.12, 0.54, 1.61, 6.35, 1.54, c.team, -s * 0.17);
      m.rod(s * 2.09, -4.61, 0.63, s * 1.66, -6.57, 0.12, 0.36, c.gold);
      m.rod(s * 1.66, -6.57, 0.12, s * 0.67, -9.21, 0.59, 0.36, c.gold);
      if (m.detail) {
        m.rod(s * 0.67, -6.39, 1.96, s * 0.67, -8.98, 1.96, 0.25, c.steel);
        m.cyl(s * 1.94, -0.9, 1.6, 1.18, 1.18, 3.5, '#c088ef', 0, Math.PI / 2);
      }
    }
    if (flame) {
      const jet = flame * (4.2 + 1.25 * Math.sin(p.t * 78));
      m.cone(0, -10.6 - jet / 2, 1.27, 2.38 * flame, 2.38 * flame, jet, c.hot, 0, Math.PI / 2);
    }
  });
});

Models3D.unit(21, 'sabertooth', (m, p, c) => {
  const siege = p.mode === 'siege' ? 1 : (p.mode === 'siege_unpack' ? Math.max(0, Math.min(1, p.modeBlend || 0)) : 0);
  if (siege > 0.02) {
    // Field Entrenchment earthwork spades / anchor plates deployed around tracks.
    for (const s of [-1, 1]) {
      m.wedge(s * (8.8 + 1.4 * siege), -7.4, 1.4 * siege, 3.4 * siege, 7.8, 2.8 * siege, c.steel, s * 0.22, 0.25);
      m.box(s * (9.2 + 1.2 * siege), 6.2, 1.3 * siege, 3.0 * siege, 6.2, 2.6 * siege, c.dark, -s * 0.18);
    }
    m.wedge(0, -13.2 - 1.2 * siege, 1.6 * siege, 13.6 * siege, 3.4, 3.1 * siege, c.steel, 0, 0.42);
  }
  m.box(0, 0, 3 - 0.55 * siege, 10.2, 18.7, 3.5, c.dark);
  m.box(0, 0, 4.9, 5.38, 19.45, 2.43, c.white);
  m.box(0, -1.0, 6.18, 4.0, 12.2, 0.32, c.team);
  m.wedge(0, -9.11, 4.35, 7.18, 6.51, 3.51, c.white, 0, 0.22);
  m.box(0, 6.04, 6.11, 2.29, 6.5, 0.74, c.steel);
  if (m.detail) {
    for (let i = 0; i < 4; i++) m.box(0, 4.41 + 1.04 * i, 6.49, 2.2, 0.46, 0.37, c.black);
    m.box(0, -8.61, 6.17, 2.6, 3.25, 0.32, c.team);
    m.box(0, -9.36, 6.38, 2.32, 0.47, 0.27, c.pale);
  }
  for (const s of [-1, 1]) {
    trackPod3D(m, p, c, s * 5.92, -8.1, 4.16, 9.25, c.white);
    trackPod3D(m, p, c, s * 5.44, 8.15, 3.86, 8.7, c.pale);
    m.wedge(s * 5.91, -9.34, 4.06, 4.13, 6.76, 1.37, c.team, 0, 0.24);
    m.wedge(s * 6.16, 0.31, 3.51, 7.11, 7.33, 4.83, c.white, 0, -0.19);
    m.cyl(s * 8.34, 0.92, 5.54, 2.7, 2.7, 2.19, c.team);
    m.cyl(s * 8.34, 0.92, 6.62, 1.57, 1.57, 0.61, c.deep);
    // Outrigger and rotating secondary armament turret (Tech_Cannon_L03/R03, weapons 4/5).
    m.box(s * 9.3, 1.1, 3.2, 2.6, 1.4, 1.2, c.pale);
    const sideWeapon = s < 0 ? 4 : 5;
    const sideRot = p.weaponRotations?.get(sideWeapon) ?? 0;
    const sideFiring = p.fireSkillKey === 'secondary_armament' && p.fireWeapon === sideWeapon;
    const sideKick = sideFiring ? m.kick * 0.9 : 0;
    m.group(s * 10.4, 1.1, 3.2, sideRot, 0, 0, () => {
      m.cyl(0, 0, 0, 2.5, 2.5, 2.1, c.dark);
      m.cyl(0, 0, 1.15, 2.2, 2.2, 0.8, c.team);
      m.box(0, 0.9, 0.2, 1.4, 1.6, 1.4, c.steel);
      m.box(0, -2.1 + sideKick, 0.25, 1.1, 4.4, 1.1, c.team);
      m.cyl(0, -4.3 + sideKick, 0.25, 0.65, 0.65, 0.7, c.black, 0, Math.PI / 2);
      if (sideFiring && m.flash) m.ball(0, -4.8 + sideKick, 0.25, 1.6 * m.flash, 4.2 * m.flash, 1.6 * m.flash, c.hot);
    });
    m.box(s * 2.99, 6, 5.19, 1.01, 6.85, 1.94, c.team);
    if (m.detail) {
      for (let i = 0; i < 4; i++) {
        m.box(s * (4.43 + 0.84 * i), 0.24, 5.26, 0.39, 5.97, 0.36, c.mid);
      }
      m.box(s * 5.9, -12.59, 3.34, 1.51, 0.27, 0.34, c.glow);
    }
  }
  m.group(0, -1, 6.7, p.turret, 0, 0, () => {
    m.cyl(0, 0, 0, 8.1, 8.1, 1.78, c.dark);
    m.box(0, 0, 1.73, 4.4, 6.86, 3.12, c.pale);
    m.wedge(0, -3.8, 1.95, 3.69, 3.54, 2.36, c.pale);
    m.ball(0, -5.41, 2, 1.94, 0.99, 1.35, c.glow);
    if (m.detail) {
      m.cyl(0, 0.42, 3.43, 2.92, 2.92, 0.49, c.steel);
      m.cyl(0, 0.42, 3.77, 2.18, 2.18, 0.29, c.pale);
      m.box(0, 0.42, 3.99, 1.27, 0.37, 0.22, c.team);
    }
    for (const s of [-1, 1]) {
      const mainShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
      const active = mainShot && (p.fireWeapon === 0 ? s < 0 : p.fireWeapon === 2 ? s > 0 : p.fireIndex % 2 === (s > 0 ? 1 : 0));
      const d = mainShot ? m.kick * (active ? 2.12 : 0.12) : 0;
      const x = s * 2.91;
      m.wedge(x, d - 0.97, 2.3, 2.39, 8.74, 3.01, c.team, Math.PI);
      m.box(x, d - 0.89, 3.36, 0.67, 7.68, 0.28, c.deep, 0, -0.1);
      m.cyl(x, d - 6.52, 2.34, 1.29, 1.29, 4.63, c.ice, 0, Math.PI / 2);
      m.box(x, d - 10.48, 2.34, 1.93, 4.04, 2.13, c.team);
      m.cyl(x, d - 12.41, 2.34, 1.45, 1.45, 0.7, c.dark, 0, Math.PI / 2);
      if (m.detail) for (let i = 0; i < 5; i++) {
        m.box(x, d - 11.57 + 0.59 * i, 3.41, 1.25, 0.26, 0.16, c.black);
      }
      m.wedge(x, 4.1, 2.69, 2.99, 6.18, 3.81, c.dark, Math.PI, 0.24);
      m.rod(x, 4.2, 2.87, x, 4.2, 5.17, 1.2, c.mid);
      if (s < 0) m.ball(x, 4.2, 5.61, 2.1, 2.1, 2.1, c.white);
      else {
        m.box(x, 4.2, 5.37, 1.74, 2.01, 2.74, c.pale, 0, -0.21);
        m.box(x, 3.22, 5.37, 1.33, 0.79, 2.04, c.dark, 0, -0.21);
        if (m.detail) for (let j = -1; j <= 1; j++) m.ball(x, 2.86 + 0.14 * j, 5.37 + 0.62 * j, 0.45, 0.45, 0.45, c.gold);
        if (p.fireSkillKey === 'anti_air_missile' && m.flash) m.ball(x, 2.5, 5.37, 2.0 * m.flash, 4.6 * m.flash, 2.0 * m.flash, c.hot);
      }
      if (active && m.flash) m.ball(x, d - 13, 2.34, 3 * m.flash, 6.4 * m.flash, 3 * m.flash, c.hot);
    }
  });
});

Models3D.unit(22, 'typhoon', (m, p, c) => {
  const siege = p.mode === 'siege' ? 1 : (p.mode === 'siege_unpack' ? Math.max(0, Math.min(1, p.modeBlend || 0)) : 0);
  walkerFeet3D(m, p, c, 9.94 + 1.6 * siege, 8.23 + 0.9 * siege, 4, c.team);
  if (siege > 0.02) {
    for (const s of [-1, 1]) {
      m.wedge(s * (8.6 + 1.4 * siege), -2.4, 2.4 * siege, 2.8 * siege, 9.4, 4.6 * siege, c.steel, s * 0.28);
    }
    m.wedge(0, -8.8 - 1.0 * siege, 2.2 * siege, 11.2 * siege, 2.8, 4.2 * siege, c.team, 0, 0.35);
  }
  m.cyl(0, 0, 7.74 - 1.3 * siege, 6.64, 6.64, 4.76, c.steel);
  m.group(0, 0, 11.46 - 1.3 * siege, p.turret, 0, 0, () => {
    m.wedge(0, 0.92, 0, 10.74, 6.8, 5.8, c.white);
    m.wedge(0, -2.19, 0, 7.69, 3.7, 4.73, c.team);
    m.ball(0, -3.87, 0.63, 4.3, 3.6, 4.2, c.steel);
    m.ball(0, -4.24, 1.17, 3.6, 3.36, 3.36, c.white);
    m.box(0, -5.87, 1.24, 3.44, 0.44, 0.44, c.dark);
    m.box(0, -6.11, 1.24, 2.29, 0.29, 0.26, c.glow);
    if (m.detail) {
      m.box(0, 0.93, 2.98, 3.81, 5.21, 0.48, c.team);
      m.box(0, 0.93, 3.24, 2.91, 3.67, 0.32, c.dark);
      for (let i = 0; i < 4; i++) m.box(0, -0.13 + i * 0.79, 3.49, 2.65, 0.36, 0.24, c.mid);
    }
    for (const s of [-1, 1]) {
      m.rod(0, 0, 0, s * 7.41, 0, 0, 2.6, c.steel);
      for (const offset of [-1, 1]) {
        m.wedge(s * 7.08, 0.68 + offset * 1.56, 0, 2.83, 9.59, 2.91, c.white, 0, 1.57, s * 0.07);
        m.box(s * 7.08, 0.68 + offset * 1.56, 1.98, 2.83, 3.07, 1.21, c.team);
      }
      m.wedge(s * 2.18, 2.68, 4.18, 1.62, 5.47, 1.34, c.gold, -s * 1.31);
      m.rod(s * 2.1, 2.34, 1.45, s * 2.1, 2.68, 4.2, 0.74, c.dark);
      m.rod(s * 2.1, 2.34, 2.14, s * 2.1, 4.72, 4.95, 0.18, c.mid);
      if (m.detail) {
        m.box(s * 7.24, -2.43, 1.93, 1.62, 0.31, 0.57, c.glow);
        m.wedge(s * 3.57, 1.31, 2.38, 2.36, 4.38, 0.94, c.pale, 0, 0.19);
        m.box(s * 4.14, -2.19, 1.63, 2.64, 3.23, 1.52, c.deep);
        for (let i = 0; i < 3; i++) m.box(s * 8.24, -0.84, 0.28 + i * 0.7, 0.53, 2.5, 0.27, c.deep);
      }
      const mainShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
      const active = mainShot && (p.fireWeapon === 0 ? s < 0 : p.fireWeapon === 2 ? s > 0 : true);
      const spin = mainShot && p.fireAge < 0.55 ? s * p.t * 37 : 0;
      m.group(s * 4.16, active ? m.kick * 0.44 : 0, 0, 0, 0, spin, () => {
        m.cyl(0, -3.46, 0, 3.2, 3.2, 3.23, c.dark, 0, Math.PI / 2);
        for (let i = 0; i < 5; i++) {
          const a = i * 2 * Math.PI / 5;
          const x = Math.sin(a) * 0.84, h = Math.cos(a) * 0.84;
          m.rod(x, -4.62, h, x, -10.16, h, 0.64, c.steel);
          if (m.detail) m.rod(x, -10.06, h, x, -10.28, h, 0.38, c.black);
        }
        m.cyl(0, -8.85, 0, 2.72, 2.72, 1.21, c.pale, 0, Math.PI / 2);
        if (active && m.flash) m.ball(0, -10.53, 0.84, 1.6 * m.flash, 6 * m.flash, 1.6 * m.flash, c.hot);
      });
    }
    m.cyl(6.42, -1.27, 4.84, 1.07, 1.07, 4.73, c.pale, 0, Math.PI / 2);
    m.cone(6.42, -4.34, 4.84, 1.07, 1.07, 1.47, c.team, 0, Math.PI / 2);
    if (p.fireSkillKey === 'air_defense_mark' && m.flash) m.ball(6.42, -5.2, 4.84, 1.8 * m.flash, 4.8 * m.flash, 1.8 * m.flash, c.hot);
    if (m.detail) rearGrille3D(m, c, 0, 4.33, -0.05, 8.4, 3.7);
  });
});

Models3D.unit(24, 'tarantula', (m, p, c) => {
  walkerFeet3D(m, p, c, 11.1, 8.59, 4, c.pale);
  m.group(0, 0, 8.5, p.turret, -m.kick * 0.051, 0, () => {
    m.cyl(0, 0, -0.69, 13.45, 11.79, 2.92, c.steel);
    m.cone(0, 0, 1.27, 14.93, 12.33, 3.06, c.white);
    m.box(0, 4.08, 0.57, 3.45, 12.8, 2.9, c.pale);
    m.wedge(0, -2.6, 2.52, 3.47, 7.61, 2.84, c.team);
    m.box(0, -6.62, 2.08, 2.64, 4.17, 2.17, c.steel);
    m.box(0, -8.71, 2.33, 1.91, 0.26, 0.72, c.glow);
    for (const s of [-1, 1]) {
      const x = s * 4.89;
      m.box(x, 7.42, 0.51, 4.85, 10.1, 3.04, c.steel);
      m.box(x, 9.45, 2.47, 5.1, 8.21, 3.96, c.deep, 0, -0.15);
      for (let i = 0; i < 3; i++) m.wedge(x, 6.71 + i * 2.57, 2.94 - i * 0.36, 5.81, 2.66, 5.54, c.team, 0, -0.15);
      m.box(s * 3.13, 9.17, 4.72, 1.11, 7.29, 0.68, c.white, 0, -0.15);
      m.wedge(s * 2.81, -3.91, 0.52, 2.41, 6.74, 2.85, c.pale);
      m.wedge(s * 2.81, -9.68 + m.kick * 1.58, 0.52, 1.67, 8.49, 1.62, c.team);
      m.cyl(s * 2.81, -13.7 + m.kick * 1.58, 0.52, 1.28, 1.28, 1.57, c.dark, 0, Math.PI / 2);
      if (m.flash) m.ball(s * 2.81, -14.69 + m.kick * 1.58, 0.52, 2 * m.flash, 5.4 * m.flash, 2 * m.flash, c.hot);
      if (m.detail) {
        for (let i = 0; i < 3; i++) {
          m.box(s * 5.38, 7.53 + i * 2.05, 5.1 - i * 0.31, 3.47, 0.51, 0.3, c.deep, 0, -0.15);
          m.cyl(s * (3.49 + 1.4 * i), 5.31, 3.39, 1.13, 1.13, 0.67, c.black, 0, Math.PI / 2 - 0.15);
        }
        m.box(s * 3.9, -1.12, 2.13, 3.25, 3.87, 0.61, c.pale, s * 0.52);
        m.cyl(s * 4.08, -1.21, 2.49, 1.92, 1.92, 0.38, c.steel);
        m.cyl(s * 4.08, -1.21, 2.75, 1.34, 1.34, 0.26, c.team);
        m.box(s * 4.38, 2.22, 1.91, 2.31, 1.61, 0.91, c.dark, -s * 0.31);
        m.box(s * 4.38, 2.22, 2.42, 1.66, 0.39, 0.23, c.glow, -s * 0.31);
        m.box(s * 7.49, 9.34, 2.39, 0.37, 5.48, 2.59, c.deep, 0, -0.15);
        m.box(s * 7.72, 9.34, 2.39, 0.15, 3.89, 1.16, c.light, 0, -0.15);
        rearGrille3D(m, c, x, 13.51, 1.84, 4.25, 2.91);
        m.ball(s * 1.91, -1.31, 2.56, 0.81, 0.81, 0.81, c.glow);
      }
    }
    if (m.detail) for (let i = 0; i < 5; i++) m.box(0, -4.6 + i * 0.9, 3.38 + i * 0.1, 2.01, 0.44, 0.28, i === 0 ? c.gold : c.deep);
  });
});
