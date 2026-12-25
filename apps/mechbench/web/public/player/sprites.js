// Top-down sprites, drawn after the game's own models.
//
// Every sprite is drawn in metres around the object's centre with its front
// toward -y, so the page turns it by the recorded facing and scales it by the
// zoom. The shapes and proportions follow each model as its prefab assembles
// it in its attack pose, seen from straight above: the parts a unit moves in
// a fight (legs, turret, barrels, arms) are drawn apart so the page
// can move them. The colours follow the models' textures: white armour over
// gunmetal, the team colour where the texture masks it, and each unit's own
// emissive colour.
//
// `snapshot.js` (`SnapshotContext`) can record the canvas calls made here as
// SVG for battle snapshots and sprite tests. A sprite draws only with the calls
// it records, and turns, moves and scales its parts uniformly.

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
  // Each unit's emissive colour, read off its model's emission texture.
  const GLOW = {
    marksman: '#5ff2ff', arclight: '#b3f2ff', rhino: '#ffa236', crawler: '#ffb648',
    sledgehammer: '#55e8f4', wasp: '#ffd84e', phoenix: '#00eaff', fang: '#e7d512',
    hound: '#ffba19',
    void_eye: '#bc55ff',
    vortex: '#76f9fe',
    mustang: '#12878d',
    steel_ball: '#ffd114',
    stormcaller: '#65f9ff',
    hacker: '#1cfefc',
    fire_badger: '#b18926',
    sabertooth: '#ffff7b',
    tarantula: '#9eff22',
    phantom_ray: '#5a91a7',
    wraith: '#caff98',
    scorpion: '#c8ffef',
    typhoon: '#00b9fa',
    farseer: '#c1b936',
    centurion: '#ff9513',
    fortress: '#ffe525',
    vulcan: '#9dcdc7',
    melting_point: '#ffe116',
    overlord: '#fec21b',
    war_factory: '#b9ca6e',
    sandworm: '#32677e',
    raiden: '#00c2ff',
    abyss: '#f975ff',
    mountain: '#fb9a39',
    larva: '#32677e',
    spider_mine: '#81d01c',
    sentry_missile: '#ff8809',
  };
  // The model's footprint in metres, width by length, which frames an icon.
  const SIZE = {
    marksman: [12, 19], arclight: [17.6, 12.8], rhino: [27.0, 27.2], crawler: [4.2, 5.2],
    sledgehammer: [7.8, 13.1], wasp: [8.6, 7.4], phoenix: [18.2, 13.4], fang: [5.0, 4.0],
    hound: [7.2, 10.2],
    void_eye: [8.6, 8.7],
    vortex: [16.9, 16.3],
    mustang: [5.8, 9.0],
    steel_ball: [10.6, 16],
    stormcaller: [9.4, 11.5],
    hacker: [20.6, 20.2],
    fire_badger: [14.4, 18.8],
    sabertooth: [23.4, 26.4],
    tarantula: [22.4, 28.8],
    phantom_ray: [15.2, 18.2],
    wraith: [27.0, 27.0],
    scorpion: [25.4, 22.2],
    typhoon: [20.4, 20.0],
    farseer: [16.2, 23.0],
    centurion: [20.6, 33.0],
    fortress: [34.8, 28.4],
    vulcan: [30.8, 33.6],
    melting_point: [33.8, 31.6],
    overlord: [44.6, 57.6],
    war_factory: [66.2, 71.6],
    sandworm: [21.6, 38.6],
    raiden: [30.6, 47.2],
    abyss: [55.8, 56.2],
    mountain: [66.4, 40.0],
    larva: [11.3, 20.1],
    spider_mine: [4.8, 4.6],
    sentry_missile: [3.2, 16.0],
    energy_tower: [22, 22], research_center: [22, 22],
    interceptor: [8, 9.8],
    anti_armor_turret: [24, 24], rapid_fire_turret: [14, 20], defensive_wall: [10, 10],
  };

  // Local muzzle mounts in model metres (forward is -y, right is +x), keyed by
  // authoritative (unit/building kind, skill_key, weapon_index) with slot and
  // fireIndex fallbacks. Each mount carries its rotation frame (`turret`,
  // `body`, or `weapon`), optional body-frame turret `pivot`, and barrel `tip`.
  // One recorded release can feed more than one visible nozzle (e.g. Vulcan).
  const VULCAN_NOZZLES = [[-11.28, -18.01], [11.28, -18.01]];
  const MELTING_POINT_LEGS = [[-9, -9], [9, -9], [-9, 9], [9, 9]];
  // Ordered by native `Mech_Default_14_1` weapon_index:
  // 0: weaponMain1 (left outer), 1: weaponMain2 (left inner claw),
  // 2: weaponMain3 (right inner claw), 3: weaponMain4 (right outer),
  // 4: MainWeapon (5th center control claw).
  const HACKER_CLAW_TIPS = [
    { tip: [-9.26, -11.70], height: 12.0 },
    { tip: [-4.40, -11.70], height: 22.8 },
    { tip: [4.40, -11.70], height: 22.8 },
    { tip: [9.26, -11.70], height: 12.0 },
    { tip: [0, -11.46], height: 19.3 },
  ];
  const RAIDEN_COILS = [
    { tip: [-4.6, -21.7], height: 0.0 },
    { tip: [4.6, -21.7], height: 0.0 },
    { tip: [0, -8.4], height: 0.5 },
    { tip: [-10.6, -10.0], height: 0.0 },
    { tip: [10.6, -10.0], height: 0.0 },
  ];
  const WAR_FACTORY_TURRETS = [[-25.0, -0.5], [-25.0, 13.7], [25.0, -0.5], [25.0, 13.7]];
  const WRAITH_TURRETS = Array.from({length: 8}, (_, k) => {
    const angle = (k - 3.5) * Math.PI / 6;
    return [Math.sin(angle) * 6.4, -Math.cos(angle) * 6.4];
  });
  const mnt = (frame, tip, pivot = [0, 0], height = undefined, pivotFrame = undefined) => {
    const out = { frame, pivot, tip };
    if (height != null) out.height = height;
    if (pivotFrame != null) out.pivotFrame = pivotFrame;
    return out;
  };
  const alt = (pair, fireIndex) => pair[(fireIndex || 0) % pair.length];

  function weaponMuzzles(kind, skillKey, weapon, slot, fireIndex = 0, mode = 'default') {
    switch (kind) {
      case 'marksman':
        return [mnt('turret', [3.28, -17.21], [0, 0], 14.75)];
      case 'arclight':
        return [mnt('turret', [0, -6.81], [0, 0], 14.00)];
      case 'sledgehammer':
        return [mnt('turret', [0, -7.85], [0, 0], 3.66)];
      case 'mustang':
        return [mnt('turret', [0, -4.58], [0, 0.54], 2.14)];
      case 'fire_badger':
        return [mnt('turret', [0, -10.60], [0, 0], 6.57)];
      case 'sabertooth':
        if (skillKey === 'secondary_armament') {
          return [mnt('weapon', [0, -4.65], weapon === 4 ? [-10.4, 1.1] : [10.4, 1.1], 3.45)];
        }
        if (skillKey === 'anti_air_missile') {
          return [mnt('turret', [2.91, 2.50], [0, -1.0], 12.07)];
        }
        return [mnt('turret',
          weapon === 0 ? [-2.91, -12.70] : weapon === 2 ? [2.91, -12.70] : alt([[-2.91, -12.70], [2.91, -12.70]], fireIndex),
          [0, -1.0], 9.04,
        )];
      case 'tarantula':
        return [mnt('turret', alt([[-2.81, -14.50], [2.81, -14.50]], fireIndex), [0, 0], 8.92)];
      case 'scorpion':
        return [mnt('turret', [0, -11.40], [0, 0], 10.69)];
      case 'typhoon':
        if (skillKey === 'air_defense_mark') return [mnt('turret', [6.42, -5.20], [0, 0], 16.30)];
        return [mnt('turret',
          weapon === 0 ? [-4.16, -10.28] : weapon === 2 ? [4.16, -10.28] : alt([[-4.16, -10.28], [4.16, -10.28]], fireIndex),
          [0, 0], 12.30,
        )];
      case 'farseer':
        return [mnt('turret', alt([[-2.94, -3.10], [2.94, -3.10]], fireIndex), [0, -4.4], 10.30)];
      case 'vulcan':
        if (skillKey === 'incendiary_bomb' || skillKey === 'sticky_oil_bomb' || weapon === 2 || weapon === 3) {
          return [mnt('turret', weapon === 3 ? [6.33, -5.94] : weapon === 2 ? [-6.33, -5.94] : alt([[-6.33, -5.94], [6.33, -5.94]], fireIndex), [0, 0], 22.17)];
        }
        return VULCAN_NOZZLES.map((tip) => mnt('turret', tip, [0, 0], 9.70));
      case 'wraith': {
        const idx = weapon != null && weapon >= 0 && weapon < WRAITH_TURRETS.length
          ? weapon
          : (slot != null && slot >= 0 && slot < WRAITH_TURRETS.length ? slot : (fireIndex || 0) % WRAITH_TURRETS.length);
        return [mnt('weapon', [0, -2.60], WRAITH_TURRETS[idx], -1.95)];
      }
      case 'war_factory': {
        const idx = weapon != null && weapon >= 0 && weapon < WAR_FACTORY_TURRETS.length
          ? weapon
          : (slot != null && slot >= 0 && slot < WAR_FACTORY_TURRETS.length ? slot : (fireIndex || 0) % WAR_FACTORY_TURRETS.length);
        const h = idx % 2 === 0 ? 18.50 : 20.60;
        return [mnt('weapon', [0, -11.40], WAR_FACTORY_TURRETS[idx], h)];
      }
      case 'mountain':
        if (skillKey === 'gun_launched_missile') {
          return [mnt('turret',
            weapon === 1 ? [16.38, -11.55] : weapon === 0 ? [-16.38, -11.55] : alt([[-16.38, -11.55], [16.38, -11.55]], fireIndex),
            [0, 0], 47.60,
          )];
        }
        if (skillKey === 'smoke_bomb') {
          return [mnt('turret', alt([[-22.36, -17.05], [22.36, -17.05]], fireIndex), [0, 0], 50.40)];
        }
        if (weapon === 3) return [mnt('weapon', [0, -25.80], [-28.31, 2.25], 32.87, 'turret')];
        if (weapon === 4) return [mnt('weapon', [0, -21.80], [-10.38, 2.25], 51.80, 'turret')];
        if (weapon === 5) return [mnt('weapon', [0, -21.80], [10.38, 2.25], 51.80, 'turret')];
        if (weapon === 6) return [mnt('weapon', [0, -25.80], [28.31, 2.25], 32.87, 'turret')];
        return [mnt('weapon',
          [0, (fireIndex || 0) % 4 === 0 || (fireIndex || 0) % 4 === 3 ? -25.80 : -21.80],
          alt([[-28.31, 2.25], [-10.38, 2.25], [10.38, 2.25], [28.31, 2.25]], fireIndex),
          (fireIndex || 0) % 4 === 0 || (fireIndex || 0) % 4 === 3 ? 32.87 : 51.80,
          'turret',
        )];
      case 'fang':
        return [mnt('body', [1.57, -2.50], [0, 0], 3.91)];
      case 'hound':
        if (skillKey === 'incendiary_bomb') {
          return [mnt('body',
            weapon === 1 ? [2.00, -2.50] : weapon === 0 ? [-2.00, -2.50] : alt([[-2.00, -2.50], [2.00, -2.50]], fireIndex),
            [0, 0], 6.64,
          )];
        }
        return [mnt('body', alt([[-0.89, -5.45], [0.89, -5.45]], fireIndex), [0, 0], 4.02)];
      case 'wasp':
        return [mnt('body', [0, -3.10], [0, 0], -0.50)];
      case 'phoenix':
        return [mnt('body', alt([[-3.61, -6.35], [3.61, -6.35]], fireIndex), [0, 0], 0.27)];
      case 'void_eye':
        return [mnt('body', [0, -3.50], [0, 0], 3.70)];
      case 'vortex':
        return [mnt('body', alt([[-3.58, -7.82], [3.58, -7.82]], fireIndex), [0, 0], 4.40)];
      case 'steel_ball':
        return [mnt('body',
          weapon === 0 ? [-3.91, -5.52] : weapon === 1 ? [3.91, -5.52] : alt([[-3.91, -5.52], [3.91, -5.52]], fireIndex),
          [0, 0], 4.29,
        )];
      case 'stormcaller':
        return [mnt('turret',
          weapon === 0 ? [-3.62, -5.40] : weapon === 1 ? [3.62, -5.40] : alt([[-3.62, -5.40], [3.62, -5.40]], fireIndex),
          [0, 0.45], 5.69,
        )];
      case 'hacker': {
        const idx = weapon != null && weapon >= 0 && weapon < HACKER_CLAW_TIPS.length ? weapon : 4;
        const claw = HACKER_CLAW_TIPS[idx];
        return [mnt('turret', claw.tip, [0, 0], claw.height)];
      }
      case 'phantom_ray':
        if (skillKey === 'sticky_oil_bomb') return [mnt('body', [0, -5.60], [0, 0], -0.50)];
        return [mnt('body', alt([[-4.40, -4.90], [4.40, -4.90]], fireIndex), [0, 0], -0.90)];
      case 'centurion':
        if (skillKey === 'dual_wield') return [mnt('turret', [-7.60, -19.60], [0, 0], 13.70)];
        if (skillKey === 'homing_missile') return [mnt('turret', [-4.90, 0.60], [0, 0], 23.76)];
        if (skillKey === 'melee_mode') return undefined;
        return [mnt('turret', mode === 'dual' ? [7.60, -19.60] : [6.25, -18.60], [0, 0], 13.70)];
      case 'fortress':
        if (skillKey === 'anti_air_barrage') return [mnt('turret', weapon === 5 ? [11.6, -8.3] : [-11.6, -8.3], [0, 0], 20.0)];
        if (skillKey === 'rocket_punch') return [mnt('turret', weapon === 4 ? [13.5, -12.6] : [-13.5, -12.6], [0, 0], 14.0)];
        return [mnt('turret',
          weapon === 0 ? [-6.21, -17.17] : weapon === 3 ? [6.21, -17.17] : alt([[-6.21, -17.17], [6.21, -17.17]], fireIndex),
          [0, 0], 30.24,
        )];
      case 'melting_point':
        if (skillKey === 'electromagnetic_barrage') return [mnt('turret', weapon === 6 ? [7.5, -2.5] : [-7.5, -2.5], [0, 0], 22.0)];
        if (skillKey === 'energy_diffraction') {
          const idx = weapon != null && weapon >= 1 && weapon <= 4 ? weapon - 1 : (slot != null ? slot - 1 : -1);
          return idx >= 0 && idx < MELTING_POINT_LEGS.length ? [mnt('body', MELTING_POINT_LEGS[idx], [0, 0], 12.5)] : undefined;
        }
        return [mnt('turret', [0, 0], [0, 0], 21.99)];
      case 'overlord':
        if (skillKey === 'overlord_artillery') return [mnt('body', weapon === 1 ? [13.8, -7.4] : [-13.8, -7.4], [0, 0], -4.0)];
        return [mnt('body',
          weapon === 2 ? [-3.17, -32.21] : weapon === 3 ? [3.17, -32.21] : alt([[-3.17, -32.21], [3.17, -32.21]], fireIndex),
          [0, 0], -10.71,
        )];
      case 'raiden': {
        const idx = weapon != null && weapon >= 0 && weapon < RAIDEN_COILS.length
          ? weapon
          : (fireIndex || 0) % 2;
        const coil = RAIDEN_COILS[idx];
        return [mnt('body', coil.tip, [0, 0], coil.height)];
      }
      case 'abyss':
        if (skillKey === 'swarm_missiles') {
          return [mnt('body',
            weapon === 1 ? [17.10, -16.50] : weapon === 0 ? [-17.10, -16.50] : alt([[-17.10, -16.50], [17.10, -16.50]], fireIndex),
            [0, 0], 0.90,
          )];
        }
        if (skillKey === 'disintegration') return [mnt('body', [0, -4.0], [0, 0], 9.50)];
        return [mnt('body', [0, 0], [0, 0], 9.50)];
      case 'anti_armor_turret':
        return [mnt('turret', [0, -15.2], [0, 0], 11.04)];
      case 'rapid_fire_turret':
        return [mnt('turret', alt([[-0.95, -12.2], [0.95, -12.2]], fireIndex), [0, 0], 6.44)];
      case 'interceptor':
        return [mnt('turret', [0, -6.7], [0, 0.4], 5.20)];
      case 'energy_tower':
        return [mnt('body', [0, 0], [0, 0], 40.0)];
      default:
        return undefined;
    }
  }

  let MPP = 0.15; // CSS metres per pixel, set from the zoom
  let LW = 0.15; // active outline width in metres, scaled per unit span

  function strokeWidthFor(span) {
    const s = Math.max(2, Number(span) || 10);
    return Math.min(s * 0.02, Math.max(Math.min(0.12, s * 0.005), MPP * 0.75));
  }

  function setScale(metresPerPixel) {
    MPP = Math.max(0.005, Number(metresPerPixel) || 0.15);
    LW = strokeWidthFor(10);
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
  // Mirror a half outline drawn on the right (+x) side into a whole one.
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
  // A star-shaped flash, for a muzzle.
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
  // How far a weapon has kicked back `age` seconds after firing: a sharp kick
  // and a slower return.
  function recoil(age, back = 0.45) {
    if (!(age >= 0) || age > back + 0.06) return 0;
    if (age < 0.06) return age / 0.06;
    return 1 - ease((age - 0.06) / back);
  }

  // ------------------------------------------------------------------ units
  // A pose says how a unit stands this frame; the page fills it in.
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

  // Marksman (Longbow): a biped carrying a rail rifle, the twin prongs
  // forward, shoulder pods to its left and a battery to its back.
  function marksman(c, p) {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 1.5;
    const ph = p.walk * Math.PI * 2 / 6;
    for (const side of [-1, 1]) {
      const off = Math.sin(ph + (side > 0 ? Math.PI : 0)) * stride;
      line(c, side * 1.4, 0.4, side * 2.6, off, M.dark, 1.3);
      poly(c, [side * 1.8, off - 2.2, side * 3.4, off - 1.8, side * 3.6, off + 1.6, side * 1.7, off + 1.9]);
      paint(c, M.darker);
      poly(c, [side * 2.0, off - 2.2, side * 2.7, off - 3.2, side * 3.3, off - 1.9]);
      paint(c, M.steel);
    }
    rr(c, -2, -1.4, 4, 3, 0.6);
    paint(c, M.dark);

    c.save();
    c.rotate(p.turret);
    const kick = recoil(p.fireAge, 0.55);
    c.translate(0, kick * 0.4);
    // battery on the back
    rr(c, 2.9, 0.6, 1.9, 4.6, 0.9);
    paint(c, M.white);
    rr(c, 2.9, 2.0, 1.9, 1.6, 0.2);
    paint(c, '#3f6f93', null);
    // torso
    poly(c, [-2.7, -2.2, -0.9, -3.8, 0.9, -3.8, 2.7, -2.2, 2.9, 2.0, 0.8, 3.4, -0.8, 3.4, -2.9, 2.0]);
    paint(c, M.white);
    poly(c, [-0.8, -3.2, 0.8, -3.2, 1.1, 2.4, -1.1, 2.4]);
    paint(c, M.glass, M.line, 0.6);
    poly(c, [-2.6, -1.6, -1.3, -1.9, -1.4, 1.8, -2.6, 1.6]);
    paint(c, T.accent, null);
    // shoulder pod: the team colour under white facets
    circle(c, -4.3, -0.3, 2.2);
    paint(c, T.accent);
    poly(c, [-4.3, -2.4, -3.1, -0.3, -5.5, -0.3]);
    paint(c, M.white, null);
    poly(c, [-4.3, 1.8, -3.3, 0.3, -5.3, 0.3]);
    paint(c, M.white, null);
    circle(c, -4.3, -0.3, 2.2);
    paint(c, null, M.line, 1.2);
    for (const x of [-2.1, -1.4]) { rr(c, x, -2.9, 0.5, 2.0, 0.2); paint(c, M.pale, M.line, 0.6); }
    // rifle on the right, aligned with 3D firing muzzle [3.28, -17.21]
    c.translate(0, kick * 1.6);
    rr(c, 2.15, -5.2, 2.2, 8.6, 0.5);
    paint(c, M.darker);
    rr(c, 2.4, -4.6, 1.7, 3.6, 0.3);
    paint(c, T.accent, M.line, 0.7);
    const charge = p.chargeIn < 0.6 ? 1 - p.chargeIn / 0.6 : 0;
    if (charge > 0) line(c, 3.25, -5.8, 3.25, -15.8, GLOW.marksman, 0.25 + charge * 0.5);
    for (const x of [2.5, 3.6]) {
      poly(c, [x, -5.2, x + 0.4, -5.2, x + 0.4, -16.0, x + 0.2, -17.0, x, -16.0]);
      paint(c, M.white, M.line, 0.7);
    }
    rr(c, 2.25, -8.2, 2.0, 0.7, 0.2);
    paint(c, M.dark, null);
    if (charge > 0) glow(c, 3.25, -16.4, 2.2, GLOW.marksman, charge);
    flash(c, 3.28, -17.21, 2.6, GLOW.marksman, p.fireAge, 0.18, p.fireIndex);
    c.restore();
  }

  // Arclight, as its ordinary attack holds it: a biped whose upper body
  // carries the hull, a shield hung on each side and one cannon down its
  // middle, which fires the splashing bolt. The legs show only their striped
  // heels behind the hull; everything above them turns with the turret.
  function arclight(c, p) {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 1.1;
    const ph = p.walk * Math.PI * 2 / 6;
    for (const side of [-1, 1]) {
      const off = Math.sin(ph + (side > 0 ? Math.PI : 0)) * stride;
      rr(c, side * 1.25 - 0.4, 2.4 + off, 0.8, 2.8, 0.3);
      paint(c, M.white);
      rr(c, side * 2.65 - 0.6, 3.0 + off, 1.2, 3.2, 0.3);
      paint(c, M.dark);
      for (let i = 0; i < 3; i++) {
        rr(c, side * 2.65 - 0.55, 3.9 + off + i * 0.7, 1.1, 0.7, 0.1);
        paint(c, i % 2 ? M.white : T.accent, M.line, 0.5);
      }
    }

    c.save();
    c.rotate(p.turret);
    const kick = recoil(p.fireAge, 0.4) * 0.7;
    // the shields, each on an arm from the hull's side
    for (const side of [-1, 1]) {
      rr(c, side * 5.9 - 0.9, 0.9, 1.8, 0.8, 0.2);
      paint(c, M.dark);
      poly(c, [side * 6.5, -4.0, side * 7.6, -4.2, side * 8.5, 3.0, side * 7.4, 4.8, side * 6.7, 4.3]);
      paint(c, T.accent);
      poly(c, [side * 6.5, -4.0, side * 6.9, -4.05, side * 7.1, 4.5, side * 6.7, 4.3]);
      paint(c, M.white, null);
      line(c, side * 7.4, -3.4, side * 7.9, 3.2, T.deep, 0.35);
      rr(c, side * 7.2 - 0.5, 0.5, 1.0, 1.6, 0.3);
      paint(c, M.steel);
    }
    // the hull
    rr(c, -5.3, -5.6, 10.6, 9.7, 0.6);
    paint(c, M.dark);
    poly(c, [-5.2, -4.4, -3.8, -5.6, -1.7, -5.6, -1.7, 4.0, -5.2, 4.0]);
    paint(c, M.white);
    rr(c, -3.9, -3.6, 2.1, 5.4, 0.6);
    paint(c, M.glass, M.line, 0.7);
    rr(c, -5.6, -0.9, 0.7, 2.4, 0.2);
    paint(c, M.mid);
    poly(c, [1.8, -5.6, 3.9, -5.6, 5.2, -4.4, 5.2, 0.6, 1.8, 0.6]);
    paint(c, M.white);
    poly(c, [1.8, 0.6, 5.2, 0.6, 5.2, 4.0, 1.8, 4.0]);
    paint(c, M.steel, M.line, 0.6);
    for (const y of [2.0, 3.0]) { circle(c, 4.6, y, 0.25); paint(c, M.pale, null); }
    // the fuel tank on its right
    rr(c, 2.5, -2.7, 1.5, 5.2, 0.75);
    paint(c, M.mid);
    line(c, 2.95, -2.2, 2.95, 1.9, M.pale, 0.2);
    circle(c, 3.25, -3.1, 0.45);
    paint(c, M.dark);
    // the cannon down the middle, kicked back by its shot
    for (const side of [-1, 1]) {
      rr(c, side * 1.55 - 0.25, -4.6, 0.5, 9.2, 0.2);
      paint(c, M.white);
    }
    rr(c, -1.1, 0.6, 2.2, 1.9, 0.3);
    paint(c, M.white);
    rr(c, -1.2, -1.5, 2.4, 1.8, 0.2);
    paint(c, M.darker);
    for (let i = 0; i < 4; i++) line(c, -1.0, -1.25 + i * 0.42, 1.0, -1.25 + i * 0.42, M.mid, 0.12);
    rr(c, -1.3, -5.5 + kick, 2.6, 3.8, 0.4);
    paint(c, M.white);
    rr(c, -1.45, -6.3 + kick, 2.9, 1.0, 0.45);
    paint(c, T.accent);
    // the charge builds through attack2, the 0.7 s before the shot
    const charge = p.chargeIn < 0.7 ? 1 - p.chargeIn / 0.7 : 0;
    glow(c, 0, -6.0 + kick, 2.4, GLOW.arclight, Math.max(charge, p.attacking ? 0.25 : 0));
    flash(c, 0, -6.81 + kick, 2.6, GLOW.arclight, p.fireAge, 0.14, p.fireIndex);
    c.restore();
  }

  // Rhino: a biped on wheeled feet whose forearms carry chainsaws, long bars
  // clamped beside the hand with a saw flywheel turning on the nose. It walks with both bars held
  // ahead, as its Walk clip poses it, and stands to fight with them hanging
  // at its sides, as its Idle does (`stance`, 0 to 1). It strikes with each
  // arm in turn, as its FiringAL and FiringAR do: the torso winds back and
  // lifts the bar behind the shoulder, then turns through to slash it forward
  // and across, the hips following.
  function rhino(c, p) {
    const T = p.team;
    const pace = Math.min(1, p.speed / 6) * (1 - p.stance);
    const ph = p.walk * Math.PI * 2 / 9;
    // which side strikes, -1 left and 1 right, and the strike's key there; a
    // spin strikes with both, over any strike
    const spinning = p.spin >= 0;
    const side = !spinning && p.strike >= 0 ? (p.strikeIndex % 2 === 0 ? -1 : 1) : 0;
    const key = spinning ? slashAt(p.spin, -1, RHINO_SPIN) : slashAt(side ? p.strike : 0, side || -1);
    // the legs, white thighs reaching back to a wheel each, turning with the
    // hips
    c.save();
    c.rotate(key.hips * p.stance);
    for (const leg of [-1, 1]) {
      const off = Math.sin(ph + (leg > 0 ? Math.PI : 0)) * 1.6 * pace;
      rr(c, leg * 3.6 - 1.1, 7.2 + off, 2.2, 5.0, 1.1);
      paint(c, M.black);
      c.save();
      rr(c, leg * 3.6 - 1.1, 7.2 + off, 2.2, 5.0, 1.1);
      c.clip();
      const roll = (p.walk * 1.6) % 1.1;
      for (let y = 6.6 + off + roll; y < 12.8 + off; y += 1.1) line(c, leg * 3.6 - 1.1, y, leg * 3.6 + 1.1, y, M.steel, 0.25);
      c.restore();
      poly(c, [leg * 2.2, 1.0 + off * 0.3, leg * 5.0, 1.4 + off * 0.3, leg * 4.8, 8.4 + off, leg * 3.7, 9.4 + off, leg * 2.5, 8.6 + off]);
      paint(c, M.white);
      poly(c, [leg * 2.7, 6.4 + off, leg * 4.5, 6.2 + off, leg * 4.3, 7.8 + off, leg * 3.0, 8.0 + off]);
      paint(c, M.caution, null);
      line(c, leg * 3.7, 2.0 + off * 0.3, leg * 3.7, 6.0 + off, M.pale, 0.2);
    }
    c.restore();
    // each arm in the torso's frame, between the pose it walks in and the one
    // it fights in; a walking arm swings against its leg
    const arms = [-1, 1].map((arm) => {
      const fight = arm === side || (!side && arm < 0) ? key.striking : key.other;
      const walking = Math.sin(ph + (arm > 0 ? 0 : Math.PI)) * 0.12 * pace;
      return { arm, joints: swung(mixJoints(mirrorJoints(RHINO_WALK, arm), fight, p.stance), arm * walking) };
    });
    if (side && p.stance > 0.5) slashTrail(c, p.strike, side);
    if (spinning) spinTrail(c, p.spin);
    // the torso, turning and shifting about the spine
    c.save();
    c.translate(key.shift[0] * p.stance, RHINO_SPINE + key.shift[1] * p.stance);
    c.rotate(key.torso * p.stance);
    // the striking arm is drawn over the body, the other under it
    for (const a of arms) if (a.arm !== side) rhinoArm(c, a.joints, a.arm, T, p.t, false);
    poly(c, sym([0, -7.4, 1.3, -6.6, 3.7, -4.2, 5.2, -0.4, 5.0, 3.2, 2.4, 5.2, 0, 5.4]));
    paint(c, M.white);
    poly(c, sym([0, -5.8, 2.6, -3.4, 3.3, 0, 2.2, 1.2, 0, 1.2]));
    paint(c, M.pale, null);
    rr(c, -2.2, 1.6, 4.4, 3.3, 0.5);
    paint(c, M.dark);
    poly(c, [0, -7.8, 0.85, -6.8, 0.7, 1.2, -0.7, 1.2, -0.85, -6.8]);
    paint(c, T.accent, M.line, 0.6);
    glow(c, 0, 3.2, 2.0, GLOW.rhino, 0.6 + 0.3 * Math.sin(p.t * 4));
    for (const a of arms) if (a.arm === side) rhinoArm(c, a.joints, a.arm, T, p.t, true);
    // sparks off the nose as it cuts, from the blow on
    if (side && p.strike > 0.39 && p.strike < 0.6) {
      const nose = arms.find((a) => a.arm === side).joints[4];
      sparks(c, nose[0], nose[1], 1 - (p.strike - 0.39) / 0.21, p.t, side);
    }
    c.restore();
  }

  // Where the spine stands, ahead of the body's middle: the torso turns
  // about it.
  const RHINO_SPINE = -0.6;
  // A Rhino's left arm walking, read off its Walk clip by
  // scripts/player/rhino-slash.py: the shoulder, the elbow, the hand, the top
  // of the chainsaw's bar and its nose, from the spine.
  const RHINO_WALK = [[-5.0, 1.2], [-6.3, -0.4], [-6.3, -2.8], [-9.4, 3.3], [-9.1, -9.7]];
  // A Rhino's FiringAL as scripts/player/rhino-slash.py prints it: how far
  // through the clip; how far the torso and the hips have turned, degrees
  // clockwise; how far the spine has moved; then the striking left arm's
  // joints and the right arm's, in the torso's frame. Its first key is the
  // Idle a Rhino fights in.
  const RHINO_SLASH = [
    [0.0, 0, 0, 0.0, 0.0, -5.0, 1.1, -6.4, 3.9, -6.9, 2.9, -8.5, 5.7, -11.1, -0.3, 5.0, 1.1, 6.4, 3.9, 6.9, 2.9, 8.5, 5.7, 11.1, -0.3],
    [0.1, -14, -8, -0.3, 0.3, -4.8, 1.3, -6.3, 4.7, -7.1, 3.7, -8.0, 6.2, -11.7, 0.4, 5.2, 1.2, 6.2, 4.0, 6.8, 3.0, 8.3, 6.3, 11.2, 0.2],
    [0.2, -46, -25, -0.7, 0.9, -4.5, 2.0, -6.1, 6.1, -7.3, 4.9, -6.7, 8.0, -11.4, 1.9, 5.4, 1.7, 5.5, 4.2, 6.3, 3.1, 7.0, 7.8, 11.2, 1.3],
    [0.267, -59, -36, -0.9, 1.3, -4.4, 2.4, -5.8, 6.7, -7.2, 5.4, -5.4, 9.4, -11.0, 2.8, 5.4, 1.9, 5.4, 4.2, 6.3, 3.0, 6.7, 8.3, 11.3, 1.1],
    [0.3, -64, -42, -1.1, 1.7, -4.5, 2.5, -5.8, 6.8, -7.3, 5.4, -5.1, 10.0, -10.8, 2.8, 5.3, 1.9, 5.5, 4.2, 6.3, 2.9, 6.8, 8.4, 11.3, 0.8],
    [0.333, -59, -38, -0.8, 1.5, -4.4, 2.4, -6.1, 6.6, -7.6, 5.1, -5.2, 10.1, -10.8, 2.3, 5.4, 1.9, 5.5, 4.2, 6.3, 2.9, 6.9, 8.2, 11.3, 0.9],
    [0.367, -21, -18, 0.7, 0.3, -4.9, 1.4, -8.1, 3.3, -9.0, 1.0, -9.5, 5.5, -12.1, -6.1, 5.2, 1.4, 6.2, 3.9, 6.7, 2.7, 8.6, 6.6, 10.9, -0.5],
    [0.4, 56, 21, 2.8, -0.9, -5.6, 0.9, -9.1, 0.4, -10.0, -2.3, -11.3, -0.1, -14.0, -14.3, 4.0, 1.3, 7.0, 2.7, 7.1, 1.5, 9.1, 3.4, 9.0, -3.6],
    [0.433, 70, 29, 3.0, -0.9, -5.6, 1.0, -9.0, -0.2, -9.7, -3.1, -11.2, -0.6, -13.0, -15.4, 3.8, 1.5, 7.0, 2.5, 7.0, 1.2, 9.0, 3.1, 8.4, -4.2],
    [0.467, 73, 31, 3.0, -0.9, -5.5, 1.0, -8.7, -0.7, -9.1, -3.7, -10.9, -1.1, -10.9, -16.3, 3.8, 1.5, 7.0, 2.4, 7.0, 1.1, 8.9, 3.1, 8.4, -4.3],
    [0.5, 69, 29, 2.8, -0.9, -5.5, 1.0, -8.3, -1.1, -8.3, -4.1, -10.6, -1.5, -8.4, -16.7, 3.8, 1.5, 7.0, 2.5, 7.0, 1.2, 8.9, 3.2, 8.6, -4.1],
    [0.567, 60, 26, 2.5, -0.8, -5.6, 0.9, -7.6, -1.0, -7.0, -3.9, -10.3, -1.6, -5.1, -15.9, 3.9, 1.4, 6.9, 2.7, 7.1, 1.5, 8.9, 3.6, 9.2, -3.6],
    [0.633, 48, 21, 2.0, -0.7, -5.5, 0.9, -7.2, -0.5, -6.5, -3.3, -10.3, -1.0, -4.4, -14.4, 4.1, 1.2, 6.9, 3.0, 7.2, 1.8, 8.9, 3.9, 9.7, -3.0],
    [0.7, 35, 15, 1.5, -0.6, -5.5, 0.9, -7.0, 0.7, -6.6, -1.8, -10.4, 0.5, -6.0, -11.8, 4.4, 1.1, 6.8, 3.2, 7.2, 2.1, 8.8, 4.4, 10.3, -2.3],
    [0.767, 22, 9, 1.0, -0.4, -5.4, 0.9, -6.8, 2.2, -6.8, 0.2, -10.3, 2.3, -8.6, -7.8, 4.6, 1.1, 6.7, 3.5, 7.1, 2.4, 8.8, 4.8, 10.7, -1.6],
    [0.833, 10, 4, 0.5, -0.2, -5.2, 1.0, -6.5, 3.4, -6.9, 2.2, -9.6, 4.2, -10.7, -2.8, 4.9, 1.0, 6.6, 3.7, 7.0, 2.7, 8.6, 5.3, 11.0, -0.9],
    [0.9, 3, 1, 0.1, 0.0, -5.1, 1.0, -6.4, 3.9, -6.9, 2.9, -8.7, 5.4, -11.0, -0.3, 5.0, 1.0, 6.4, 3.8, 7.0, 2.8, 8.5, 5.6, 11.1, -0.4],
    [1.0, 0, 0, 0.0, 0.0, -5.0, 1.1, -6.4, 3.9, -6.9, 2.9, -8.5, 5.7, -11.1, -0.3, 5.0, 1.1, 6.4, 3.9, 6.9, 2.9, 8.5, 5.7, 11.1, -0.3],
  ];

  // A Rhino's TechAttack, the spin it strikes Whirlwind with, as
  // scripts/player/rhino-slash.py prints it, keyed as RHINO_SLASH is: the
  // chainsaws spread, the left ahead and the right behind, and the torso turns
  // once round clockwise, its turn counted on to 360 degrees.
  const RHINO_SPIN = [
    [0.0, 0, 0, 0.0, 0.0, -5.0, 1.1, -6.4, 3.9, -6.9, 2.9, -8.5, 5.7, -11.1, -0.3, 5.0, 1.1, 6.4, 3.9, 6.9, 2.9, 8.5, 5.7, 11.1, -0.3],
    [0.078, 1, 0, 0.1, 0.1, -5.1, 1.2, -6.5, 3.7, -7.0, 2.4, -7.8, 6.9, -11.9, -1.4, 5.0, 1.2, 6.9, 4.0, 7.5, 3.1, 8.2, 2.8, 12.2, 2.4],
    [0.157, 0, 0, 0.2, 0.4, -5.0, 1.6, -6.5, 2.6, -6.9, 0.9, -9.3, 3.4, -15.0, -8.5, 5.1, 1.6, 8.2, 3.8, 9.3, 2.6, 10.7, 1.8, 18.4, 11.0],
    [0.196, -3, 0, 0.2, 0.5, -5.0, 1.8, -6.4, 1.4, -6.7, -0.5, -9.2, 2.4, -14.7, -11.1, 5.1, 1.7, 6.7, 4.4, 7.5, 3.3, 10.1, 3.5, 10.4, 17.0],
    [0.235, -8, 0, 0.3, 0.4, -5.0, 1.7, -6.0, 0.7, -6.2, -1.3, -8.7, 2.0, -13.2, -12.3, 5.1, 1.6, 6.8, 4.4, 7.8, 3.3, 10.3, 2.6, 8.9, 18.1],
    [0.275, -9, 0, 0.3, 0.6, -5.0, 1.9, -5.9, 0.9, -6.3, -1.0, -8.8, 2.6, -12.8, -11.6, 5.1, 1.8, 6.9, 4.1, 7.7, 2.5, 10.4, 2.3, 8.9, 18.0],
    [0.294, 2, 0, 0.3, 0.6, -5.0, 2.0, -5.9, 1.2, -6.4, -0.6, -8.9, 3.2, -12.3, -11.0, 5.1, 1.9, 6.8, 3.9, 7.5, 2.1, 10.3, 2.0, 9.5, 17.6],
    [0.314, 30, 0, 0.3, 0.6, -5.0, 2.2, -5.7, 1.3, -6.2, -0.6, -9.0, 3.2, -10.1, -11.4, 5.1, 2.2, 7.0, 4.1, 7.9, 2.4, 10.4, 2.3, 9.4, 18.0],
    [0.333, 69, 0, 0.3, 0.6, -4.9, 2.4, -5.6, 1.4, -6.0, -0.6, -9.1, 3.1, -8.8, -11.9, 5.2, 2.4, 7.5, 4.2, 8.5, 2.5, 10.8, 2.3, 9.9, 18.0],
    [0.353, 113, 0, 0.3, 0.6, -4.8, 2.4, -5.8, 1.9, -6.3, -0.1, -9.3, 3.4, -8.1, -11.7, 5.3, 2.4, 7.8, 3.9, 8.9, 2.0, 11.0, 2.1, 10.5, 17.6],
    [0.373, 172, 0, 0.3, 0.6, -5.1, 2.3, -6.4, 1.0, -7.3, -0.8, -9.6, 3.0, -11.2, -11.9, 5.0, 2.3, 7.5, 3.3, 8.2, 1.0, 10.5, 1.2, 12.4, 16.0],
    [0.392, 227, 0, 0.3, 0.5, -5.2, 2.5, -6.9, 1.2, -8.1, -0.4, -9.8, 3.4, -13.1, -11.1, 4.8, 2.5, 7.1, 3.5, 7.5, 1.1, 10.1, 1.5, 12.2, 15.7],
    [0.412, 273, 0, 0.3, 0.5, -5.1, 2.5, -6.9, 1.3, -8.0, -0.2, -9.8, 3.2, -12.5, -11.2, 5.0, 2.4, 7.2, 3.5, 7.6, 1.0, 10.3, 1.7, 12.0, 15.4],
    [0.431, 312, 0, 0.3, 0.5, -4.9, 2.1, -6.7, 1.5, -7.7, 0.2, -9.8, 2.6, -10.8, -11.0, 5.2, 2.1, 7.2, 2.7, 7.6, 0.2, 10.3, 1.0, 11.7, 14.5],
    [0.451, 340, 0, 0.3, 0.5, -5.0, 1.8, -6.6, 1.7, -7.3, 0.7, -9.8, 2.2, -9.3, -10.4, 5.1, 1.8, 6.7, 1.9, 7.0, -0.7, 10.1, 0.2, 10.3, 13.7],
    [0.471, 350, 0, 0.3, 0.5, -5.0, 1.7, -6.4, 1.7, -7.0, 0.8, -9.8, 1.8, -7.6, -10.6, 5.1, 1.7, 6.4, 1.7, 6.9, -0.8, 10.0, 0.3, 8.6, 14.0],
    [0.49, 359, 0, 0.3, 0.5, -5.1, 1.7, -6.4, 1.8, -6.7, 0.9, -9.8, 1.8, -6.6, -10.7, 5.0, 1.6, 6.3, 1.6, 6.7, -0.8, 9.9, 0.2, 8.4, 14.2],
    [0.529, 367, 0, 0.3, 0.4, -5.0, 1.7, -6.1, 2.0, -6.1, 0.9, -9.6, 1.7, -4.7, -10.9, 5.1, 1.7, 6.5, 1.9, 7.3, -0.3, 10.3, 1.0, 6.4, 15.0],
    [0.588, 364, 0, 0.3, 0.6, -5.0, 2.0, -6.1, 2.0, -6.1, 0.7, -9.6, 2.1, -5.3, -11.7, 5.1, 2.0, 6.6, 2.6, 7.5, 0.4, 10.2, 1.6, 9.0, 13.7],
    [0.647, 360, 0, 0.3, 0.8, -5.0, 2.3, -6.1, 2.3, -6.5, 0.9, -9.4, 3.8, -10.1, -10.7, 5.1, 2.3, 7.0, 3.2, 7.3, 0.8, 9.8, 2.0, 14.7, 4.7],
    [0.706, 359, 0, 0.2, 0.6, -5.1, 2.1, -6.4, 3.5, -7.0, 1.9, -9.3, 5.2, -12.0, -7.1, 5.0, 2.1, 7.5, 3.8, 7.5, 0.9, 10.1, 4.9, 13.0, -6.9],
    [0.784, 359, 0, 0.1, 0.2, -5.1, 1.5, -6.5, 4.1, -7.2, 2.8, -9.2, 5.2, -12.4, -2.5, 5.0, 1.5, 6.3, 4.1, 6.7, 2.0, 9.3, 6.3, 11.2, -5.4],
    [0.882, 360, 0, 0.0, 0.0, -5.0, 1.1, -6.4, 4.0, -7.0, 3.0, -8.6, 5.6, -11.5, -0.6, 5.0, 1.1, 6.3, 3.9, 6.8, 2.6, 8.8, 6.4, 11.1, -1.6],
    [1.0, 360, 0, 0.0, 0.0, -5.0, 1.1, -6.4, 3.9, -6.9, 2.9, -8.5, 5.7, -11.1, -0.3, 5.0, 1.1, 6.4, 3.9, 6.9, 2.9, 8.5, 5.7, 11.1, -0.3],
  ];

  // A Rhino's strike `s` of the way through its clip, struck with `side`'s
  // arm, -1 left: FiringAR is FiringAL mirrored. Angles are in radians. A
  // spin is keyed from RHINO_SPIN, its left arm the striking one.
  function slashAt(s, side, keys = RHINO_SLASH) {
    let i = 0;
    while (i + 2 < keys.length && keys[i + 1][0] <= s) i++;
    const [a, b] = [keys[i], keys[i + 1]];
    const k = Math.max(0, Math.min(1, (s - a[0]) / (b[0] - a[0])));
    const v = a.map((x, j) => x + (b[j] - x) * k);
    const flip = -side;
    const joints = (from) => [0, 1, 2, 3, 4].map((j) => [flip * v[from + 2 * j], v[from + 2 * j + 1]]);
    return {
      torso: (flip * v[1] * Math.PI) / 180,
      hips: (flip * v[2] * Math.PI) / 180,
      shift: [flip * v[3], v[4]],
      striking: joints(5),
      other: joints(15),
    };
  }

  function mirrorJoints(joints, arm) {
    return joints.map(([x, y]) => [-arm * x, y]);
  }
  function mixJoints(a, b, k) {
    return a.map(([x, y], j) => [x + (b[j][0] - x) * k, y + (b[j][1] - y) * k]);
  }
  // An arm's joints turned by `angle` about its shoulder.
  function swung(joints, angle) {
    const [sx, sy] = joints[0];
    const c = Math.cos(angle), s = Math.sin(angle);
    return joints.map(([x, y]) => [sx + (x - sx) * c - (y - sy) * s, sy + (x - sx) * s + (y - sy) * c]);
  }

  // One Rhino arm: the upper arm under a team-coloured guard, the forearm,
  // and the chainsaw clamped beside the hand.
  function rhinoArm(c, [shoulder, elbow, hand, top, nose], arm, T, t, striking) {
    segment(c, shoulder, elbow, 2.0, M.dark, M.steel);
    segment(c, elbow, hand, 1.6, M.white, T.deep);
    // the clamp from the hand to the bar
    const [bx, by] = [nose[0] - top[0], nose[1] - top[1]];
    const along = Math.max(0, Math.min(1, ((hand[0] - top[0]) * bx + (hand[1] - top[1]) * by) / (bx * bx + by * by || 1)));
    segment(c, hand, [top[0] + bx * along, top[1] + by * along], 1.4, M.darker, M.mid);
    // the guard over the shoulder, hung from the collarbone as the model's
    // pauldron is, so turning with the torso
    c.save();
    c.translate(shoulder[0], shoulder[1]);
    poly(c, [arm * 0.4, -2.4, arm * 3.0, -3.0, arm * 4.0, 0.0, arm * 3.8, 4.6, arm * 2.0, 5.4, arm * 0.3, 3.8]);
    paint(c, T.accent);
    poly(c, [arm * 0.4, -2.4, arm * 1.5, -2.6, arm * 1.5, 4.4, arm * 0.3, 3.8]);
    paint(c, M.white);
    line(c, arm * 2.6, -2.2, arm * 2.8, 4.0, T.deep, 0.35);
    c.restore();
    chainsaw(c, top, nose, T, t * (striking ? 26 : 5) * arm, striking);
  }

  // A chainsaw: its bar from the top to the nose, and the toothed saw
  // flywheel turning on the nose, a fast one blurred.
  function chainsaw(c, top, nose, T, spin, fast) {
    const length = Math.hypot(nose[0] - top[0], nose[1] - top[1]);
    c.save();
    c.translate(top[0], top[1]);
    c.rotate(Math.atan2(nose[0] - top[0], -(nose[1] - top[1])));
    rr(c, -0.8, -length, 1.6, length, 0.8);
    paint(c, T.accent);
    rr(c, -0.3, -length + 1.0, 0.6, Math.max(0, length - 1.6), 0.3);
    paint(c, T.deep, null);
    c.restore();
    saw(c, nose[0], nose[1], 2.6, spin, T, fast);
  }

  // A toothed saw flywheel turning about its hub; a fast one blurs.
  function saw(c, x, y, r, spin, T, fast) {
    c.save();
    c.translate(x, y);
    if (fast) {
      circle(c, 0, 0, r * 1.22);
      paint(c, 'rgba(230,233,238,0.25)', null);
    }
    c.rotate(spin);
    const teeth = 14;
    c.beginPath();
    for (let i = 0; i < teeth * 2; i++) {
      const a = (i * Math.PI) / teeth;
      const reach = i % 2 === 0 ? r * 1.2 : r;
      const lag = i % 2 === 0 ? 0.12 : 0;
      if (i === 0) c.moveTo(Math.sin(a + lag) * reach, -Math.cos(a + lag) * reach);
      else c.lineTo(Math.sin(a + lag) * reach, -Math.cos(a + lag) * reach);
    }
    c.closePath();
    paint(c, M.pale);
    circle(c, 0, 0, r * 0.8);
    paint(c, M.mid, null);
    for (let k = 0; k < 3; k++) {
      c.rotate((Math.PI * 2) / 3);
      rr(c, -0.22 * r, -0.72 * r, 0.44 * r, 0.34 * r, 0.12 * r);
      paint(c, M.darker, null);
    }
    circle(c, 0, 0, r * 0.34);
    paint(c, T.accent);
    circle(c, 0, 0, r * 0.13);
    paint(c, M.darker, null);
    c.restore();
  }

  // The band a Rhino's bar has swept through over the last tenth of its
  // clip, from its middle to its nose, in the unit's frame.
  function slashTrail(c, s, side) {
    if (s < 0.34 || s > 0.62) return;
    const sweep = (at) => {
      const key = slashAt(at, side);
      const [, , , top, nose] = key.striking;
      const cos = Math.cos(key.torso), sin = Math.sin(key.torso);
      const place = ([x, y]) => [key.shift[0] + x * cos - y * sin, RHINO_SPINE + key.shift[1] + x * sin + y * cos];
      return [place([(top[0] + nose[0]) / 2, (top[1] + nose[1]) / 2]), place(nose)];
    };
    c.save();
    c.globalCompositeOperation = 'lighter';
    const steps = 10;
    const fade = s < 0.5 ? 1 : 1 - (s - 0.5) / 0.12;
    for (let i = 0; i < steps; i++) {
      const [a0, a1] = sweep(Math.max(0.34, s - (0.1 * (steps - i)) / steps));
      const [b0, b1] = sweep(Math.max(0.34, s - (0.1 * (steps - i - 1)) / steps));
      c.globalAlpha = fade * ((i + 1) / steps) * 0.55;
      poly(c, [a0[0], a0[1], a1[0], a1[1], b1[0], b1[1], b0[0], b0[1]]);
      paint(c, '#ffc46b', null);
      // the nose's own path, brightest
      line(c, a1[0], a1[1], b1[0], b1[1], '#fff1d6', 0.5 * ((i + 1) / steps));
    }
    c.restore();
  }

  // Both saws' paths through a spin, `s` of the way through TechAttack: a
  // bright arc behind each nose over the last tenth of a turn's worth of
  // clip, from the turn's start to a little past its end.
  function spinTrail(c, s) {
    if (s < 0.29 || s > 0.56) return;
    const sweep = (at, arm) => {
      const key = slashAt(at, -1, RHINO_SPIN);
      const [, , , top, nose] = arm ? key.other : key.striking;
      const cos = Math.cos(key.torso), sin = Math.sin(key.torso);
      const place = ([x, y]) => [key.shift[0] + x * cos - y * sin, RHINO_SPINE + key.shift[1] + x * sin + y * cos];
      return [place([(top[0] + nose[0]) / 2, (top[1] + nose[1]) / 2]), place(nose)];
    };
    c.save();
    c.globalCompositeOperation = 'lighter';
    const steps = 12;
    const fade = s < 0.49 ? 1 : 1 - (s - 0.49) / 0.07;
    for (const arm of [0, 1]) {
      for (let i = 0; i < steps; i++) {
        const [a0, a1] = sweep(Math.max(0.29, s - (0.07 * (steps - i)) / steps), arm);
        const [b0, b1] = sweep(Math.max(0.29, s - (0.07 * (steps - i - 1)) / steps), arm);
        c.globalAlpha = fade * ((i + 1) / steps) * 0.6;
        poly(c, [a0[0], a0[1], a1[0], a1[1], b1[0], b1[1], b0[0], b0[1]]);
        paint(c, '#ffc46b', null);
        line(c, a1[0], a1[1], b1[0], b1[1], '#fff1d6', 0.6 * ((i + 1) / steps));
      }
    }
    c.restore();
  }

  // One limb from `from` to `to`, `width` across, with a stripe down it.
  function segment(c, from, to, width, fill, stripe) {
    const length = Math.hypot(to[0] - from[0], to[1] - from[1]);
    c.save();
    c.translate(from[0], from[1]);
    c.rotate(Math.atan2(to[0] - from[0], -(to[1] - from[1])));
    rr(c, -width / 2, -length - width / 2, width, length + width, width * 0.45);
    paint(c, fill);
    rr(c, -width * 0.12, -length * 0.85, width * 0.24, length * 0.7, width * 0.1);
    paint(c, stripe, null);
    c.restore();
  }

  // Sparks thrown forward off a saw as it cuts.
  function sparks(c, x, y, strength, t, side) {
    c.save();
    c.globalCompositeOperation = 'lighter';
    for (let i = 0; i < 9; i++) {
      const phase = (t * 7 + i * 0.37) % 1;
      const a = side * (0.25 + 0.5 * ((i * 0.618) % 1)) - Math.PI / 2;
      const d0 = 0.4 + phase * 3.2;
      const d1 = d0 + 0.9;
      c.globalAlpha = strength * (1 - phase);
      line(c, x + Math.cos(a) * d0, y + Math.sin(a) * d0, x + Math.cos(a) * d1, y + Math.sin(a) * d1, '#ffd27a', 0.22);
    }
    c.restore();
    glow(c, x, y, 2.6, GLOW.rhino, strength * 0.9);
  }

  // Crawler: a small four-legged shell led by a spinning drill.
  function crawler(c, p) {
    const T = p.team;
    const lunge = p.strike >= 0 ? Math.sin(Math.min(1, p.strike) * Math.PI) : 0;
    c.translate(0, -lunge * 0.9);
    const ph = p.walk * Math.PI * 2 / 1.6;
    const step = Math.min(1, p.speed / 4) * 0.5;
    for (const [sx, sy, phase] of [[-1, -1, 0], [1, 1, 0], [1, -1, Math.PI], [-1, 1, Math.PI]]) {
      const off = Math.sin(ph + phase) * step;
      const hx = sx * 0.9, hy = sy * 0.5;
      const kx = sx * 1.9, ky = sy * 0.9 + off * 0.5;
      const fx = sx * 2.1, fy = sy * 1.9 + off;
      c.save();
      c.lineCap = 'round';
      c.lineJoin = 'round';
      c.beginPath();
      c.moveTo(hx, hy); c.lineTo(kx, ky); c.lineTo(fx, fy);
      c.lineWidth = 0.24 + LW * 1.8; c.strokeStyle = M.line; c.stroke();
      c.lineWidth = 0.24; c.strokeStyle = M.pale; c.stroke();
      c.restore();
    }
    const spin = (p.t * (p.strike >= 0 ? 30 : 8)) % 0.6;
    poly(c, [-0.6, -1.5, 0.6, -1.5, 0, -3.3]);
    paint(c, M.mid, M.line, 0.8);
    c.save();
    poly(c, [-0.6, -1.5, 0.6, -1.5, 0, -3.3]);
    c.clip();
    for (let y = -3.4 + spin; y < -1.4; y += 0.6) line(c, -0.7, y + 0.25, 0.7, y, M.white, 0.14);
    c.restore();
    poly(c, sym([0, -1.8, 1.5, -0.8, 1.3, 1.5, 0.7, 2.0, 0, 2.0]));
    paint(c, M.white);
    poly(c, [-0.35, -1.5, 0.35, -1.5, 0.45, 1.8, -0.45, 1.8]);
    paint(c, M.dark, null);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 1.4, -0.6, sx * 1.25, 1.2, sx * 0.85, 1.4, sx * 0.95, -0.6]);
      paint(c, T.accent, null);
    }
    glow(c, 0, -1.2, 0.9, GLOW.crawler, 0.9);
  }

  // Sledgehammer: a tracked tank whose turret carries one long cannon.
  function sledgehammer(c, p) {
    const T = p.team;
    const roll = (p.walk * 2.5) % 0.9;
    for (const sx of [-1, 1]) {
      rr(c, sx * 3.75 - (sx > 0 ? 1.4 : 0), -5.9, 1.4, 11.8, 0.6);
      paint(c, M.black);
      c.save();
      rr(c, sx * 3.75 - (sx > 0 ? 1.4 : 0), -5.9, 1.4, 11.8, 0.6);
      c.clip();
      for (let y = -6.4 + roll; y < 6.2; y += 0.9) line(c, sx * 2.3, y, sx * 3.8, y, M.steel, 0.22);
      c.restore();
    }
    poly(c, sym([0, -5.4, 2.2, -5.4, 2.5, -3.6, 2.5, 5.0, 0, 5.4]));
    paint(c, M.white);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 1.6, -4.8, sx * 2.4, -3.4, sx * 2.4, 0.6, sx * 1.6, 0.2]);
      paint(c, T.accent, null);
    }
    rr(c, -1.6, 3.0, 3.2, 1.9, 0.3);
    paint(c, M.darker);
    for (let i = 0; i < 3; i++) line(c, -1.2 + i * 1.2, 3.3, -1.2 + i * 1.2, 4.6, GLOW.sledgehammer, 0.25);

    c.save();
    c.rotate(p.turret);
    const kick = recoil(p.fireAge, 0.7);
    circle(c, 0, 0, 2.3);
    paint(c, M.dark);
    rr(c, -0.5, -6.8 + kick * 1.2, 1.0, 5.6, 0.3);
    paint(c, T.accent);
    rr(c, -0.8, -7.65 + kick * 1.2, 1.6, 1.2, 0.3);
    paint(c, M.darker);
    rr(c, -0.65, -4.2 + kick * 1.2, 1.3, 0.8, 0.2);
    paint(c, M.dark, null);
    poly(c, sym([0, -2.6, 1.5, -2.0, 2.0, 0.4, 1.4, 2.0, 0, 2.3]));
    paint(c, M.white);
    circle(c, 0, 0.1, 1.0);
    paint(c, T.accent);
    circle(c, 0, 0.1, 0.45);
    paint(c, M.darker, null);
    line(c, 1.2, 1.2, 2.4, 2.6, M.gold, 0.12);
    flash(c, 0, -7.85 + kick * 1.2, 2.4, '#ffb347', p.fireAge, 0.2, p.fireIndex);
    c.restore();
  }

  // Wasp (Bee), seen from above without its abdomen and stinger, which
  // hang under the body where the top view cannot see them, nor the small
  // wings on its engines' flanks: a pointed fuselage with its canopy at the
  // nose and two fins at its tail, a white thruster pod each side of it,
  // and outboard on struts the two long engines, armoured in the team's
  // colour on their outer flanks, that hold it up.
  function wasp(c, p) {
    const T = p.team;
    const S = 1.18;
    const prevLW = LW;
    const bob = Math.sin(p.t * 3 + p.walk) * 0.04;
    c.translate(0, 0.58);
    c.scale(S * (1 + bob), S * (1 + bob));
    LW = prevLW / S;
    try {
    const pulse = 0.75 + 0.25 * Math.sin(p.t * 29);
    for (const sx of [-1, 1]) {
      // the strut out to the engine
      poly(c, [sx * 1.0, -0.9, sx * 2.3, -0.8, sx * 2.3, 0.4, sx * 1.0, 0.3]);
      paint(c, M.dark);
      // the engine's armour, outboard
      poly(c, [sx * 2.8, -1.25, sx * 3.45, -1.05, sx * 3.55, -0.25, sx * 3.0, 0.15, sx * 2.75, -0.2]);
      paint(c, T.accent);
      poly(c, [sx * 2.85, 0.05, sx * 3.15, 0.3, sx * 2.95, 0.65, sx * 2.7, 0.4]);
      paint(c, M.darker);
      // the engine: a long white body, twin prongs at its head and its
      // nozzles glowing at the back
      for (const dx of [-0.12, 0.12]) {
        rr(c, sx * 2.55 + dx - 0.06, -2.5, 0.12, 0.6, 0.05);
        paint(c, M.steel, M.line, 0.5);
      }
      poly(c, [sx * 2.55, -2.05, sx * 2.9, -1.4, sx * 2.95, 0.6, sx * 2.75, 1.8, sx * 2.35, 1.8, sx * 2.15, 0.6, sx * 2.2, -1.4]);
      paint(c, M.white);
      poly(c, [sx * 2.5, -1.7, sx * 2.6, -1.7, sx * 2.65, 1.6, sx * 2.45, 1.6]);
      paint(c, M.mid, null);
      for (const dx of [-0.12, 0.12]) {
        rr(c, sx * 2.55 + dx - 0.07, 1.75, 0.14, 0.4, 0.05);
        paint(c, M.dark, M.line, 0.5);
      }
      glow(c, sx * 2.55, 2.1, 1.0, GLOW.wasp, 0.75 * pulse);
      // the thruster pod beside the fuselage
      rr(c, sx * 1.3 - 0.35, -1.05, 0.7, 2.35, 0.3);
      paint(c, M.white);
      poly(c, [sx * 1.3, -0.95, sx * 1.48, -0.55, sx * 1.4, -0.2, sx * 1.2, -0.2, sx * 1.12, -0.55]);
      paint(c, M.mid, null);
    }
    // the tail fins
    for (const sx of [-1, 1]) {
      poly(c, [sx * 0.2, 1.3, sx * 0.85, 1.55, sx * 1.1, 3.0, sx * 0.7, 2.95, sx * 0.25, 2.3]);
      paint(c, M.white);
      poly(c, [sx * 0.35, 1.25, sx * 0.75, 1.3, sx * 0.8, 1.75, sx * 0.4, 1.7]);
      paint(c, T.accent);
    }
    // the fuselage: pointed at the nose, widest behind the canopy
    poly(c, sym([0, -3.2, 0.45, -2.5, 0.85, -1.3, 1.0, -0.4, 0.8, 0.9, 0.45, 1.4, 0, 1.5]));
    paint(c, M.white);
    poly(c, sym([0, 0.05, 0.75, -1.1, 0.7, -0.2, 0.3, 0.2]));
    paint(c, M.dark, null);
    // the canopy
    poly(c, sym([0, -2.75, 0.3, -2.6, 0.45, -1.2, 0, -1.1]));
    paint(c, '#bfefff', M.line, 0.6);
    // the back: a white block between the team-coloured mountings the
    // abdomen hangs from
    rr(c, -0.33, -0.25, 0.66, 1.0, 0.1);
    paint(c, M.pale, M.line, 0.6);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 0.4, 0.75, sx * 0.85, 0.7, sx * 0.75, 1.4, sx * 0.4, 1.35]);
      paint(c, T.accent, M.line, 0.6);
    }
    flash(c, 0, -3.3, 1.1, GLOW.wasp, p.fireAge, 0.12, p.fireIndex);
    } finally {
      LW = prevLW;
    }
  }

  // Phoenix, as its model flies: a long pointed nose over a short body, a
  // tail boom each side of it ending in fins, a white pylon outboard of
  // each boom, and from each pylon a long panel in the team's colour swept
  // back and out. Its exhausts glow in its emissive colour.
  function phoenix(c, p) {
    const T = p.team;
    const bob = Math.sin(p.t * 2.4 + p.walk) * 0.03;
    c.scale(1 + bob, 1 + bob);
    for (const sx of [-1, 1]) {
      // the swept panel matching isotropic 3D pitched vanes (~18.0m span)
      poly(c, [sx * 4.0, -0.3, sx * 8.45, 2.2, sx * 7.75, 3.8, sx * 3.7, 1.4]);
      paint(c, T.accent);
      line(c, sx * 4.2, 0.5, sx * 8.15, 2.9, T.deep, 0.25);
      poly(c, [sx * 8.3, 2.05, sx * 8.95, 2.45, sx * 8.25, 4.05, sx * 7.6, 3.7]);
      paint(c, T.deep);
      // the strut out to the pylon
      poly(c, [sx * 1.0, -0.9, sx * 3.6, -0.7, sx * 3.6, 0.5, sx * 1.0, 0.6]);
      paint(c, M.dark);
      rr(c, sx * 2.55 - 0.25, -1.7, 0.5, 1.0, 0.1);
      paint(c, T.accent, M.line, 0.6);
      // the pylon & forward wing cannon matching 3D twin wing guns [±3.61, -6.35]
      rr(c, sx * 3.61 - 0.22, -6.3 + recoil(p.fireAge, 0.45) * 0.55, 0.44, 3.2, 0.1);
      paint(c, M.dark);
      poly(c, [sx * 3.3, -3.5, sx * 3.95, -3.5, sx * 4.0, 1.9, sx * 3.65, 3.2, sx * 3.25, 2.2]);
      paint(c, M.white);
      rr(c, sx * 3.61 - 0.3, -4.1, 0.6, 0.7, 0.1);
      paint(c, M.mid);
      flash(c, sx * 3.61, -6.35, 1.4, GLOW.phoenix, p.fireAge, 0.14, p.fireIndex + sx);
      // the tail boom, widening into its tailplane, red fins at its end
      poly(c, [sx * 1.25, -0.8, sx * 2.15, -0.8, sx * 2.25, 3.2, sx * 3.9, 5.3, sx * 3.8, 5.9, sx * 2.1, 5.2, sx * 1.6, 6.3, sx * 1.35, 3.3]);
      paint(c, M.white);
      poly(c, [sx * 1.5, -0.5, sx * 1.9, -0.5, sx * 1.95, 2.8, sx * 1.6, 2.8]);
      paint(c, M.mid, null);
      for (const [x, y0, y1] of [[1.75, 4.7, 6.3], [3.85, 4.6, 6.0]]) {
        rr(c, sx * x - 0.17, y0, 0.34, y1 - y0, 0.1);
        paint(c, T.accent, M.line, 0.6);
      }
    }
    // the body behind the cockpit, its dark intake under it
    rr(c, -0.65, 0.4, 1.3, 1.6, 0.25);
    paint(c, '#2c3a55');
    // the exhausts under the intake's back, which glow
    for (const sx of [-1, 1]) glow(c, sx * 0.45, 1.9, 0.9, GLOW.phoenix, 0.7 + 0.3 * Math.sin(p.t * 23 + sx));
    rr(c, -0.5, -0.9, 1.0, 1.35, 0.15);
    paint(c, M.white);
    // the collar around the nose's root
    poly(c, sym([0, -1.9, 0.9, -1.6, 1.5, -0.95, 0.9, -0.85, 0, -1.05]));
    paint(c, M.white);
    // the nose, striped in the team's colour, its canopy along the middle
    poly(c, sym([0, -6.3, 0.3, -5.2, 0.75, -2.6, 0.95, -1.0, 0, -0.9]));
    paint(c, M.white);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 0.32, -5.0, sx * 0.55, -3.9, sx * 0.85, -1.9, sx * 0.62, -2.0, sx * 0.4, -3.9]);
      paint(c, T.accent, null);
    }
    poly(c, sym([0, -2.7, 0.24, -2.4, 0.24, -1.0, 0, -0.95]));
    paint(c, '#9fd6f5', M.line, 0.6);
  }

  // Fang: a compact forward-crouched armored trooper with twin white shoulder
  // pauldrons framing a sloped glass visor, a forward-angled buckler shield
  // tucked along its left flank, and a straight forward pulse rifle on its
  // right arm (4.9 x 3.6 m resting footprint matching 3D Fang & r=2 m).
  function fang(c, p) {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 0.45;
    const ph = p.walk * Math.PI * 2 / 3.3;
    const kick = recoil(p.fireAge, 0.35) * 0.28;
    // staggered crouched boots
    for (const sx of [-1, 1]) {
      const off = sx * 0.2 + Math.sin(ph + (sx > 0 ? Math.PI : 0)) * stride;
      rr(c, sx * 0.92 - 0.32, off - 0.42, 0.64, 1.05, 0.2);
      paint(c, M.dark);
      rr(c, sx * 0.92 - 0.24, off - 0.58, 0.48, 0.36, 0.12);
      paint(c, M.steel);
    }
    // central armored torso & rear thruster pack with twin glow vents
    poly(c, [-0.88, -0.78, 0.88, -0.78, 1.02, 0.15, 0.78, 1.08, -0.78, 1.08, -1.02, 0.15]);
    paint(c, M.dark);
    rr(c, -0.56, 0.62, 1.12, 0.68, 0.16);
    paint(c, M.steel);
    for (const sx of [-1, 1]) {
      rr(c, sx * 0.34 - 0.13, 0.96, 0.26, 0.28, 0.06);
      paint(c, GLOW.fang, null);
    }
    // twin swept white shoulder pauldrons flanking the visor
    for (const sx of [-1, 1]) {
      poly(c, [
        sx * 0.48, -0.68,
        sx * 1.48, -0.45,
        sx * 1.56, 0.52,
        sx * 0.98, 0.92,
        sx * 0.46, 0.72,
      ]);
      paint(c, M.white);
      poly(c, [
        sx * 0.68, -0.42,
        sx * 1.24, -0.28,
        sx * 1.26, 0.28,
        sx * 0.7, 0.36,
      ]);
      paint(c, M.pale, null);
      rr(c, sx * 0.56 - 0.14, 0.36, 0.28, 0.42, 0.06);
      paint(c, T.accent, null);
    }
    // central forward-sloped glass visor (no separate dome head)
    poly(c, [0, -1.16, 0.46, -0.72, 0.38, 0.02, -0.38, 0.02, -0.46, -0.72]);
    paint(c, M.glass, M.line, 0.8);
    poly(c, [0, -1.02, 0.26, -0.68, 0.2, -0.22, -0.2, -0.22, -0.26, -0.68]);
    paint(c, '#a8efff', null);
    rr(c, -0.26, 0.06, 0.52, 0.64, 0.1);
    paint(c, M.pale);
    // compact left-flank buckler shield tucked snugly alongside left shoulder
    poly(c, [-1.42, -0.52, -2.02, -0.18, -2.42, 0.68, -2.18, 1.56, -1.52, 1.48, -1.26, 0.55]);
    paint(c, M.white);
    poly(c, [-1.62, -0.36, -2.02, -0.12, -2.36, 0.68, -2.14, 1.38, -1.78, 1.22, -1.86, 0.48]);
    paint(c, T.accent, null);
    rr(c, -1.52, 0.04, 0.36, 0.84, 0.08);
    paint(c, M.steel);
    // right-arm forward pulse rifle, strictly collinear with -y (tip [1.57, -2.50])
    c.save();
    c.translate(0, kick);
    rr(c, 1.32, -0.32, 0.54, 0.88, 0.14);
    paint(c, M.dark);
    rr(c, 1.24, -2.18, 0.66, 2.18, 0.14);
    paint(c, T.accent);
    rr(c, 1.42, -2.10, 0.3, 1.82, 0.06);
    paint(c, M.darker, null);
    rr(c, 1.34, -2.46, 0.46, 0.34, 0.06);
    paint(c, M.steel);
    flash(c, 1.57, -2.50, 0.95, GLOW.fang, p.fireAge, 0.12, p.fireIndex);
    c.restore();
  }

  // Hound, as it fires: a four-legged walker whose back is one white hood
  // over a twin-barrelled gun, a red ammunition drum on each flank behind
  // the forelegs, and two red plates trailing from its tail.
  function hound(c, p) {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 0.6;
    const ph = p.walk * Math.PI * 2 / 5;
    const kick = recoil(p.fireAge, 0.45) * 0.4;
    c.translate(0, -1.1);
    // the hind legs and the tail plates
    for (const sx of [-1, 1]) {
      const off = Math.sin(ph + (sx > 0 ? 0 : Math.PI)) * stride;
      poly(c, [sx * 1.6, 3.4 + off, sx * 3.2, 3.5 + off, sx * 3.0, 5.0 + off, sx * 2.2, 5.3 + off, sx * 1.7, 4.7 + off]);
      paint(c, M.dark);
      rr(c, sx * 1.05 - 0.4, 3.9, 0.8, 2.1, 0.12);
      paint(c, T.accent);
      line(c, sx * 1.05, 4.1, sx * 1.05, 5.8, T.deep, 0.15);
    }
    // the forelegs, symmetric at rest, their claws ahead
    for (const sx of [-1, 1]) {
      const off = Math.sin(ph + (sx > 0 ? Math.PI : 0)) * stride;
      const y = 0;
      c.save();
      c.translate(0, off);
      for (const dx of [-0.45, 0.45]) {
        rr(c, sx * 2.85 + dx - 0.3, y - 3.3, 0.6, 0.7, 0.15);
        paint(c, M.black);
      }
      rr(c, sx * 2.85 - 0.85, y - 2.75, 1.7, 3.0, 0.5);
      paint(c, M.white);
      rr(c, sx * 2.85 - 0.45, y - 1.6, 0.9, 1.0, 0.2);
      paint(c, M.mid, null);
      c.restore();
    }
    // the body under the hood, and its back
    rr(c, -1.6, 1.4, 3.2, 3.0, 0.4);
    paint(c, M.dark);
    circle(c, 0, 2.95, 0.5);
    paint(c, M.pale);
    rr(c, -0.3, 3.6, 0.6, 0.7, 0.1);
    paint(c, M.darker, null);
    // the drums on the flanks
    for (const sx of [-1, 1]) {
      rr(c, sx * 2.45 - 0.6, 0.55, 1.2, 2.9, 0.5);
      paint(c, T.accent);
      line(c, sx * 2.25, 0.9, sx * 2.25, 3.1, 'rgba(255,255,255,0.45)', 0.18);
    }
    // the hood, kicked back by a shot, twin barrels reaching forward (body tip [±0.89, -5.45])
    c.save();
    c.translate(0, kick);
    for (const sx of [-1, 1]) {
      rr(c, sx * 0.89 - 0.34, -4.25, 0.68, 2.2, 0.14);
      paint(c, M.steel);
      rr(c, sx * 0.89 - 0.38, -3.95, 0.76, 0.42, 0.08);
      paint(c, T.accent);
    }
    poly(c, [-1.35, -2.5, 1.35, -2.5, 1.65, -1.2, 1.95, 0.1, 1.6, 1.3, 0.6, 1.6, -0.6, 1.6, -1.6, 1.3, -1.95, 0.1, -1.65, -1.2]);
    paint(c, M.white);
    line(c, 0, -2.1, 0, 1.4, M.mid, 0.12);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 0.15, -1.8, sx * 1.2, -1.6, sx * 1.6, 0.3, sx * 0.3, 0.9]);
      paint(c, M.pale, null);
    }
    poly(c, [-0.55, 1.1, 0.55, 1.1, 0.45, 2.3, -0.45, 2.3]);
    paint(c, T.accent);
    poly(c, [-0.13, -0.85, 0.13, -0.85, 0, -1.1]);
    paint(c, GLOW.hound, null);
    glow(c, 0, -0.95, 0.5, GLOW.hound, 0.6);
    if (p.fireSkillKey === 'incendiary_bomb') {
      const sx = p.fireWeapon === 1 ? 1 : p.fireWeapon === 0 ? -1 : (p.fireIndex % 2 ? 1 : -1);
      flash(c, sx * 2.0, -1.4, 1.4, '#ff8a3c', p.fireAge, 0.18, p.fireIndex);
    } else {
      for (const sx of [-1, 1]) flash(c, sx * 0.89, -4.35, 1.3, '#ffcf70', p.fireAge, 0.14, p.fireIndex + sx);
    }
    c.restore();
  }

  // Void Eye, as it attacks the ground: a flyer whose white head comes to a
  // spike, a red claw curving forward round each side of it, two white pods
  // trailing behind, and its eye glowing under the head's jaw.
  function void_eye(c, p) {
    const T = p.team;
    const bob = Math.sin(p.t * 2.2 + p.walk) * 0.03;
    c.scale(1 + bob, 1 + bob);
    const pulse = 0.7 + 0.3 * Math.sin(p.t * 5);
    // the pods behind
    for (const sx of [-1, 1]) {
      poly(c, [sx * 0.85, 0.35, sx * 1.75, 0.35, sx * 1.7, 2.0, sx * 1.55, 3.4, sx * 1.2, 3.4, sx * 0.9, 2.0]);
      paint(c, M.white);
      line(c, sx * 1.3, 0.8, sx * 1.35, 2.9, M.pale, 0.2);
      circle(c, sx * 2.1, 0.6, 0.35);
      paint(c, M.steel);
    }
    // the body between the pods
    rr(c, -1.0, -0.2, 2.0, 1.8, 0.3);
    paint(c, M.dark);
    rr(c, -0.35, 0.3, 0.7, 0.35, 0.08);
    paint(c, '#8a6234', null);
    // the angular V-mandibles matching 3D Void Eye
    for (const sx of [-1, 1]) {
      poly(c, [sx * 1.6, -4.5, sx * 1.35, -3.9, sx * 1.55, -1.4, sx * 2.25, -1.6, sx * 2.35, -3.0]);
      paint(c, M.white);
      poly(c, [sx * 1.65, -4.6, sx * 2.75, -3.8, sx * 3.85, -1.6, sx * 4.15, 0.1, sx * 3.55, 1.4, sx * 2.4, 1.5, sx * 2.05, 0.4, sx * 2.6, -1.3, sx * 2.5, -2.9, sx * 1.95, -4.0]);
      paint(c, T.accent);
      poly(c, [sx * 3.45, -1.8, sx * 4.05, 0.0, sx * 3.5, 1.1, sx * 3.05, -0.1]);
      paint(c, T.deep, null);
      circle(c, sx * 2.85, -2.1, 0.42);
      paint(c, M.steel);
    }
    // the forward eye lens under the prow
    glow(c, 0, -3.1, 1.3, GLOW.void_eye, pulse);
    circle(c, 0, -3.1, 0.65);
    paint(c, GLOW.void_eye, null);
    // the head, a white shield ending in a spike, a dark slot down its brow
    poly(c, [0, -4.65, 0.55, -3.3, 1.45, -2.9, 1.55, -1.3, 1.2, -0.45, 0.65, -0.1, -0.65, -0.1, -1.2, -0.45, -1.55, -1.3, -1.45, -2.9, -0.55, -3.3]);
    paint(c, M.white);
    poly(c, [-1.45, -1.3, -0.6, -1.6, 0, -1.2, 0.6, -1.6, 1.45, -1.3, 1.1, -0.55, 0.55, -0.2, -0.55, -0.2, -1.1, -0.55]);
    paint(c, M.pale, null);
    rr(c, -0.22, -3.0, 0.44, 1.25, 0.14);
    paint(c, M.dark, null);
    for (let i = 0; i < 5; i++) {
      rr(c, -0.55 + i * 0.25, -0.05, 0.12, 0.25, 0.03);
      paint(c, M.caution, null);
    }
    flash(c, 0, -3.50, 1.6, GLOW.void_eye, p.fireAge, 0.18, p.fireIndex);
  }

  // Vortex, as it attacks: a crab-like walker with two great claws reaching
  // ahead, a leg out to each side and one to each back corner on red feet,
  // a round coil housing at its middle and two coils at its back; its claw
  // tips and coils glow, and arc as it fires.
  function vortex(c, p) {
    const S = 2.1;
    const prevLW = LW;
    c.save();
    c.scale(S, S);
    LW = prevLW / S;
    try {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 0.3;
    const ph = p.walk * Math.PI * 2 / 4;
    const pulse = 0.7 + 0.3 * Math.sin(p.t * 9);
    for (const sx of [-1, 1]) {
      const off = Math.sin(ph + (sx > 0 ? 0 : Math.PI)) * stride;
      // the back leg, out to its corner
      c.save();
      c.translate(sx * 2.4, 2.4 + off);
      c.rotate(sx * Math.PI / 4);
      rr(c, -0.75, -1.1, 1.5, 1.4, 0.3);
      paint(c, M.white);
      rr(c, -0.55, -0.55, 1.1, 1.1, 0.12);
      paint(c, T.accent);
      c.restore();
      poly(c, [sx * 1.2, 1.4, sx * 1.9, 1.7, sx * 2.2, 2.1, sx * 1.6, 2.5, sx * 1.0, 2.0]);
      paint(c, M.dark);
      // the side leg
      poly(c, [sx * 1.6, -1.2, sx * 3.7, -1.25, sx * 3.85, -0.5, sx * 3.6, -0.1, sx * 1.6, -0.1]);
      paint(c, M.white);
      rr(c, sx * 3.05 - 0.4, -1.05 - off, 0.8, 0.85, 0.12);
      paint(c, T.accent);
      // the body plates and the knob at each side
      poly(c, [sx * 1.0, 0.0, sx * 2.4, 0.05, sx * 2.5, 1.0, sx * 1.6, 1.4, sx * 1.0, 1.2]);
      paint(c, M.white);
      for (let i = 0; i < 3; i++) {
        rr(c, sx * (1.0 + i * 0.22) - 0.07, 0.55, 0.14, 0.45, 0.04);
        paint(c, M.mid, null);
      }
      circle(c, sx * 2.35, 0.8, 0.3);
      paint(c, M.pale);
    }
    // the back: a white plate, the coils and a red block
    rr(c, -1.35, 1.2, 2.7, 1.4, 0.4);
    paint(c, M.white);
    rr(c, -0.5, 2.4, 1.0, 0.6, 0.1);
    paint(c, T.accent);
    for (const sx of [-1, 1]) {
      circle(c, sx * 0.85, 2.05, 0.38);
      paint(c, M.pale);
      circle(c, sx * 0.85, 2.05, 0.18);
      paint(c, '#2d6f7a', null);
      glow(c, sx * 0.85, 2.05, 0.7, GLOW.vortex, 0.5 * pulse);
    }
    // the coil housing at the middle, its bar ahead
    circle(c, 0, 0.85, 1.15);
    paint(c, M.darker);
    circle(c, 0, 0.85, 0.48);
    paint(c, M.white);
    circle(c, 0, 0.85, 0.33);
    paint(c, M.dark, null);
    rr(c, -0.28, -0.95, 0.56, 1.2, 0.08);
    paint(c, T.accent);
    rr(c, -0.12, -0.75, 0.24, 0.8, 0.05);
    paint(c, M.darker, null);
    // the claws, white with a stripe of the team's colour down the outside,
    // their tips glowing and arcing as it fires
    for (const sx of [-1, 1]) {
      poly(c, [sx * 2.15, -3.72, sx * 1.45, -3.45, sx * 0.8, -2.2, sx * 0.7, -1.2, sx * 1.0, -0.5, sx * 1.9, -0.1, sx * 2.65, 0.0, sx * 2.85, -1.0, sx * 2.85, -2.3]);
      paint(c, M.white);
      poly(c, [sx * 2.05, -3.25, sx * 2.65, -2.3, sx * 2.65, -0.05, sx * 2.05, -0.1, sx * 1.95, -2.4]);
      paint(c, T.accent, null);
      poly(c, [sx * 1.1, -2.3, sx * 1.5, -2.9, sx * 1.6, -1.4, sx * 1.2, -1.0]);
      paint(c, M.pale, null);
      glow(c, sx * 1.70, -3.62, 0.7, GLOW.vortex, 0.6 * pulse);
      flash(c, sx * 1.70, -3.72, 1.4, GLOW.vortex, p.fireAge, 0.2, p.fireIndex + sx);
    }
    } finally {
      LW = prevLW;
      c.restore();
    }
  }

  // Mustang, as it fires: a fast wheeled car, a red armoured flipper over
  // each front wheel, big rear wheels under white fenders, and on top a long
  // white gun housing with its cockpit, which turns to its target.
  function mustang(c, p) {
    const T = p.team;
    const roll = (p.walk * 2.0) % 0.8;
    // the wheels (treads clipped inside wheel discs so idle pose never protrudes)
    for (const sx of [-1, 1]) {
      for (const [y, r] of [[-1.6, 0.75], [3.3, 0.95]]) {
        circle(c, sx * 1.6, y, r);
        paint(c, M.black);
        c.save();
        circle(c, sx * 1.6, y, r);
        c.clip();
        for (let ty = y - r + roll; ty <= y + r; ty += 0.8) {
          line(c, sx * 1.6 - r * 0.85, ty, sx * 1.6 + r * 0.85, ty, M.steel, 0.12);
        }
        c.restore();
      }
    }
    for (const sx of [-1, 1]) {
      // the track pod along the side
      rr(c, sx * 1.65 - 0.4, -0.6, 0.8, 1.5, 0.15);
      paint(c, M.dark);
      // the rear fender
      poly(c, [sx * 1.55, 1.4, sx * 2.2, 1.6, sx * 2.25, 4.1, sx * 1.95, 4.35, sx * 1.6, 4.1]);
      paint(c, M.white);
      rr(c, sx * 1.25 - 0.15, 2.5, 0.3, 0.9, 0.08);
      paint(c, T.accent);
      // the flipper over the front wheel, a grey blade ahead of it
      poly(c, [sx * 1.6, -4.6, sx * 2.3, -4.2, sx * 2.5, -3.0, sx * 1.65, -3.0]);
      paint(c, M.mid);
      poly(c, [sx * 2.0, -3.4, sx * 2.6, -3.0, sx * 2.8, -1.0, sx * 2.5, -0.4, sx * 2.0, -0.6]);
      paint(c, T.accent);
      rr(c, sx * 1.8 - 0.22, -3.2, 0.44, 3.9, 0.08);
      paint(c, M.darker);
      rr(c, sx * 1.8 - 0.12, -2.8, 0.24, 0.9, 0.04);
      paint(c, M.mid, null);
    }
    // the chassis under the gun
    rr(c, -1.4, -0.4, 2.8, 3.1, 0.4);
    paint(c, M.dark);
    // the gun housing and cockpit, turning about its mount (pivot [0, 0.54], tip -4.58)
    c.save();
    c.translate(0, 0.54);
    c.rotate(p.turret);
    c.translate(0, recoil(p.fireAge, 0.4) * 0.5 - 0.54);
    poly(c, [-0.45, -3.75, 0.45, -3.75, 0.7, -1.5, 1.15, 0.0, 1.35, 1.6, 0.6, 2.2, -0.6, 2.2, -1.35, 1.6, -1.15, 0.0, -0.7, -1.5]);
    paint(c, M.white);
    rr(c, -0.22, -4.04, 0.44, 0.42, 0.06);
    paint(c, M.dark);
    poly(c, [-0.35, -1.1, 0.35, -1.1, 0.3, 0.2, -0.3, 0.2]);
    paint(c, M.glass, M.line, 0.6);
    glow(c, 0, -0.45, 0.8, GLOW.mustang, 0.5);
    rr(c, -0.5, 0.35, 1.0, 1.6, 0.15);
    paint(c, M.darker);
    rr(c, -0.25, 0.75, 0.5, 0.6, 0.08);
    paint(c, M.pale, null);
    flash(c, 0, -4.04, 1.2, '#ffcf70', p.fireAge, 0.12, p.fireIndex);
    c.restore();
  }

  // Steel Ball: a great ball it rolls on, between two tall white blades,
  // a pod each side armoured in the team's colour with prongs reaching
  // ahead, and two long stabilisers trailing from a frame at its back.
  function steel_ball(c, p) {
    const T = p.team;
    const roll = (p.walk * 1.5) % 1.2;
    // the stabilisers trailing behind
    for (const sx of [-1, 1]) {
      poly(c, [sx * 1.35, 6.2, sx * 1.65, 6.2, sx * 1.95, 10.2, sx * 1.75, 10.3]);
      paint(c, M.white);
      circle(c, sx * 1.5, 6.1, 0.3);
      paint(c, M.pale);
    }
    rr(c, -2.0, 4.3, 4.0, 1.3, 0.3);
    paint(c, M.mid);
    for (const sx of [-1, 1]) {
      rr(c, sx * 1.5 - 0.35, 5.2, 0.7, 0.8, 0.15);
      paint(c, M.dark);
    }
    // the ball, its ridges rolling as it goes
    rr(c, -1.5, -4.1, 3.0, 8.5, 1.4);
    paint(c, M.dark);
    c.save();
    rr(c, -1.5, -4.1, 3.0, 8.5, 1.4);
    c.clip();
    for (let y = -4.6 + roll; y < 4.6; y += 1.2) line(c, -1.6, y, 1.6, y, M.steel, 0.3);
    c.restore();
    // the back: a white crest over a ring
    circle(c, 0, 4.2, 0.6);
    paint(c, M.pale);
    circle(c, 0, 4.2, 0.35);
    paint(c, M.darker, null);
    poly(c, [0, 2.4, 0.8, 2.95, 0.5, 3.5, -0.5, 3.5, -0.8, 2.95]);
    paint(c, M.white);
    for (const sx of [-1, 1]) {
      // the rear fins
      poly(c, [sx * 1.5, 1.8, sx * 2.1, 1.9, sx * 2.1, 4.4, sx * 1.6, 4.3]);
      paint(c, T.accent);
      poly(c, [sx * 2.8, 2.6, sx * 4.0, 2.6, sx * 3.6, 4.1, sx * 2.8, 4.1]);
      paint(c, T.accent);
      // the blade beside the ball
      poly(c, [sx * 2.0, -4.75, sx * 1.6, -4.6, sx * 1.4, -1.0, sx * 1.8, 2.0, sx * 2.3, 1.8, sx * 2.45, -1.0]);
      paint(c, M.white);
      // the side pod: a white hexagon with its slots, the armour outboard
      poly(c, [sx * 4.0, -2.45, sx * 4.6, -2.0, sx * 5.25, -1.8, sx * 5.25, 1.6, sx * 4.6, 1.85, sx * 4.0, 2.35, sx * 3.6, 2.2, sx * 3.6, -2.3]);
      paint(c, M.white);
      rr(c, sx * 4.9 - 0.32, -1.9, 0.64, 3.6, 0.2);
      paint(c, T.accent);
      poly(c, [sx * 2.4, -1.4, sx * 3.0, -2.1, sx * 3.6, -1.4, sx * 3.6, 1.0, sx * 3.0, 1.7, sx * 2.4, 1.0]);
      paint(c, M.pale);
      for (const y of [-0.35, 0.35]) {
        rr(c, sx * 3.0 - 0.6, y - 0.12, 1.2, 0.24, 0.06);
        paint(c, T.accent, null);
      }
      // the prong ahead of the pod
      poly(c, [sx * 3.25, -5.6, sx * 3.45, -5.6, sx * 3.6, -3.0, sx * 2.8, -3.0, sx * 2.95, -4.6]);
      paint(c, T.deep);
      rr(c, sx * 3.35 - 0.12, -5.7, 0.24, 0.8, 0.05);
      paint(c, M.white, null);
    }
    if (p.strike >= 0 || p.fireAge < 0.3) glow(c, 0, 0, 3.0, GLOW.steel_ball, 0.6);
  }

  // Stormcaller: a tracked rocket carrier on four canted track pods, a rack
  // of launch tubes each side reaching ahead of it, missiles at their mouths,
  // and between them the cab with its glass canopy.
  function stormcaller(c, p) {
    const T = p.team;
    const kick = recoil(p.fireAge, 0.5) * 0.5;
    // four splayed track pods & lower carriage (matching 3D Stormcaller)
    rr(c, -1.9, -2.5, 3.8, 5.4, 0.7);
    paint(c, M.dark);
    for (const sx of [-1, 1]) {
      for (const end of [-1, 1]) {
        const front = end < 0;
        const len = front ? 4.8 : 4.0;
        c.save();
        c.translate(sx * 2.55, end * (front ? 2.45 : 2.35));
        c.rotate(sx * (front ? 0.26 : -0.26));
        rr(c, -0.82, -len / 2, 1.64, len, 0.35);
        paint(c, M.black);
        rr(c, -0.74, -len / 2 + 0.35, 1.48, len - 0.7, 0.25);
        paint(c, M.steel);
        rr(c, -0.62, front ? 0.2 : -len / 2 + 0.45, 1.24, len * 0.42, 0.2);
        paint(c, M.pale, null);
        c.restore();
      }
    }
    c.save();
    c.translate(0, 0.45);
    if (p.turret) c.rotate(p.turret);
    c.translate(0, -0.45);
    for (const sx of [-1, 1]) {
      const mine = p.fireWeapon == null || (p.fireWeapon === 0 ? sx < 0 : p.fireWeapon === 1 ? sx > 0 : true);
      // the rack's white back & armored side casing
      poly(c, [sx * 1.8, -0.2, sx * 4.4, -0.2, sx * 4.4, 3.2, sx * 3.6, 4.4, sx * 1.8, 4.4]);
      paint(c, M.white);
      rr(c, sx * 3.1 - 0.7, 0.6, 1.4, 3.2, 0.2);
      paint(c, M.pale, null);
      c.save();
      c.translate(0, mine ? kick : kick * 0.2);
      // the missiles in the outer tubes
      poly(c, [sx * 3.7, -6.5, sx * 4.0, -5.7, sx * 4.0, -4.7, sx * 3.4, -4.7, sx * 3.4, -5.7]);
      paint(c, M.white);
      // fuller launcher tubes
      rr(c, sx * 3.9 - 0.5, -5.1, 1.0, 5.7, 0.22);
      paint(c, T.accent);
      rr(c, sx * 2.8 - 0.5, -5.3, 1.0, 2.7, 0.22);
      paint(c, T.accent);
      rr(c, sx * 2.8 - 0.5, -2.6, 1.0, 3.8, 0.22);
      paint(c, T.accent);
      line(c, sx * 3.9, -4.8, sx * 3.9, 0.3, T.deep, 0.18);
      line(c, sx * 2.8, -2.4, sx * 2.8, 0.8, T.deep, 0.18);
      if (mine) for (const x of [3.9, 2.8]) flash(c, sx * x, -5.6, 1.2, '#ffb347', p.fireAge, 0.18, p.fireIndex + x);
      c.restore();
    }
    // the cab: a grey wedge, its white front under the canopy
    poly(c, [-0.7, -3.4, 0.7, -3.4, 2.1, -1.6, 2.1, 1.4, 1.3, 2.2, -1.3, 2.2, -2.1, 1.4, -2.1, -1.6]);
    paint(c, M.mid);
    for (const sx of [-1, 1]) {
      rr(c, sx * 1.25 - 0.32, -0.3, 0.64, 1.5, 0.1);
      paint(c, M.pale);
      rr(c, sx * 1.15 - 0.45, 1.5, 0.9, 1.0, 0.1);
      paint(c, M.darker);
      glow(c, sx * 1.0, -2.3, 0.5, GLOW.stormcaller, 0.5);
    }
    poly(c, [-0.7, -2.1, 0.7, -2.1, 0.65, 0.7, -0.65, 0.7]);
    paint(c, M.white);
    for (const x of [-0.25, 0.05]) {
      rr(c, x, -0.6, 0.18, 1.0, 0.04);
      paint(c, M.dark, null);
    }
    rr(c, -0.55, 0.9, 1.1, 1.1, 0.1);
    paint(c, M.dark);
    poly(c, [-0.38, -4.2, 0.38, -4.2, 0.58, -2.6, 0.38, -1.85, -0.38, -1.85, -0.58, -2.6]);
    paint(c, M.dark);
    poly(c, [-0.28, -3.95, 0.28, -3.95, 0.44, -2.6, 0.28, -2.0, -0.28, -2.0, -0.44, -2.6]);
    paint(c, M.glass, M.line, 0.6);
    c.restore();
  }

  // Hacker, as it attacks: a round tripod hull with a glowing core, a tail pod
  // behind, two angled front legs, and five control claws — two wide outer
  // spiked cables, two raised inner open pincer claws, and a fifth central
  // dorsal control claw reaching forward along the centerline.
  const HACKER_CABLES = [
    [[-2.4, 1.8], [-4.2, 3.6], [-9.26, 6.2], [-9.8, 5.4], [-9.4, -1.8], [-9.26, -8.4]],
    [[2.4, 1.8], [4.2, 3.6], [9.26, 6.2], [9.8, 5.4], [9.4, -1.8], [9.26, -8.4]],
    [[-1.8, 3.2], [-3.4, 8.8], [-4.2, 9.6], [-4.8, 7.8], [-4.4, -9.2]],
    [[1.8, 3.2], [3.4, 8.8], [4.2, 9.6], [4.8, 7.8], [4.4, -9.2]],
  ];
  function hacker(c, p) {
    const T = p.team;
    const pulse = 0.7 + 0.3 * Math.sin(p.t * 6);
    const sway = Math.sin(p.t * 1.7) * 0.1;
    const drawClawHead = (x, y, scale, open) => {
      c.save();
      c.translate(x, y);
      c.scale(scale, scale);
      // Flared emitter cuff & glowing collar
      poly(c, [-0.62, 0.35, 0.62, 0.35, 0.78, -0.55, -0.78, -0.55]);
      paint(c, M.white);
      rr(c, -0.72, -0.82, 1.44, 0.3, 0.08);
      paint(c, GLOW.hacker);
      // Splayed outer pincer jaws + central focusing prong
      const spread = open ? 0.35 : 0;
      for (const s of [-1, 1]) {
        poly(c, [
          s * 0.52, -0.82,
          s * (1.05 + spread), -1.45,
          s * (0.98 + spread), -2.25,
          s * (0.64 + spread * 0.6), -2.18,
          s * (0.68 + spread * 0.5), -1.52,
          s * 0.24, -0.88,
        ]);
        paint(c, M.white);
        poly(c, [
          s * (0.66 + spread * 0.6), -2.18,
          s * (0.96 + spread), -2.25,
          s * (0.58 + spread * 0.35), -2.55,
        ]);
        paint(c, M.dark);
      }
      poly(c, [-0.26, -0.82, 0.26, -0.82, 0.16, -2.0, -0.16, -2.0]);
      paint(c, M.steel);
      circle(c, 0, -2.05, 0.32);
      paint(c, GLOW.hacker, null);
      glow(c, 0, -1.75, 1.15, GLOW.hacker, 0.65 * pulse);
      c.restore();
    };
    // three symmetric 120-degree tripod legs anchored to the chassis (body frame)
    for (let i = 0; i < 3; i++) {
      const a = Math.PI + (i * Math.PI * 2) / 3;
      c.save();
      c.rotate(a);
      rr(c, -1.45, -8.8, 2.9, 6.2, 0.9);
      paint(c, M.white);
      rr(c, -1.05, -7.8, 2.1, 4.2, 0.5);
      paint(c, T.accent, null);
      rr(c, -1.35, -9.6, 2.7, 1.4, 0.4);
      paint(c, M.dark);
      circle(c, 0, -6.2, 1.1);
      paint(c, M.steel);
      c.restore();
    }
    // upper control deck & 5 claws rotate together with p.turret (matching 3D)
    c.save();
    c.rotate(p.turret);
    // the four side cables (symmetric, steel-cored for battle-zoom legibility)
    c.save();
    c.lineJoin = 'round';
    c.lineCap = 'round';
    for (const cable of HACKER_CABLES) {
      c.beginPath();
      cable.forEach(([x, y], i) => {
        const belly = i > 0 && i < cable.length - 1 ? Math.sin((i / (cable.length - 1)) * Math.PI) : 0;
        const dx = sway * belly * 3.2;
        if (i) c.lineTo(x + dx, y); else c.moveTo(x, y);
      });
      c.lineWidth = 0.68 + LW * 1.4;
      c.strokeStyle = M.black;
      c.stroke();
      c.lineWidth = 0.44;
      c.strokeStyle = M.steel;
      c.stroke();
    }
    c.restore();
    // the spiked heads on the two outer cables (weapons 0 & 3, tips [±9.26, -11.70])
    for (const sx of [-1, 1]) {
      const x = sx * 9.26, y = -8.8;
      circle(c, x, y + 0.1, 0.55);
      paint(c, M.white);
      rr(c, x - 0.5, y - 0.85, 1.0, 0.5, 0.1);
      paint(c, GLOW.hacker);
      poly(c, [x - 0.6, y - 0.85, x + 0.6, y - 0.85, x, y - 2.9]);
      paint(c, M.dark);
      glow(c, x, y - 0.6, 0.9, GLOW.hacker, 0.6 * pulse);
    }
    // the two raised inner open pincer claws (weapons 1 & 2, tips [±4.40, -11.70])
    const clawsOpen = p.attacking || p.strike >= 0;
    for (const sx of [-1, 1]) {
      drawClawHead(sx * 4.4, -9.6, 0.95, clawsOpen);
    }
    // the body: fuller armored ring matching 3D Hacker carapace
    circle(c, 0, 0, 4.5);
    paint(c, M.white);
    for (let i = 0; i < 8; i++) {
      const a = (i * Math.PI) / 4;
      poly(c, [Math.cos(a - 0.2) * 2.8, Math.sin(a - 0.2) * 2.8, Math.cos(a) * 4.35, Math.sin(a) * 4.35, Math.cos(a + 0.2) * 2.8, Math.sin(a + 0.2) * 2.8]);
      paint(c, i % 2 ? T.accent : M.pale, null);
    }
    circle(c, 0, 0, 2.75);
    paint(c, T.accent);
    circle(c, 0, 0, 2.25);
    paint(c, M.darker);
    glow(c, 0, 0, 2.4, GLOW.hacker, pulse);
    circle(c, 0, 0, 1.25);
    paint(c, '#1b6f8a');
    circle(c, 0, 0, 0.78);
    paint(c, GLOW.hacker, null);
    // the 5th middle control claw (weapon 4 / MainWeapon)
    poly(c, [-1.2, 2.6, 1.2, 2.6, 0.95, 3.85, -0.95, 3.85]);
    paint(c, M.dark);
    c.save();
    c.beginPath();
    c.moveTo(0, -2.2);
    c.lineTo(sway * 0.6, -4.4);
    c.lineTo(sway * 0.8, -6.8);
    c.lineTo(0, -9.0);
    c.lineWidth = 0.78 + LW * 1.4;
    c.lineCap = 'round';
    c.strokeStyle = M.black;
    c.stroke();
    c.lineWidth = 0.48;
    c.strokeStyle = M.steel;
    c.stroke();
    c.restore();
    for (const segY of [-4.0, -5.8, -7.6]) {
      rr(c, -0.5, segY - 0.18, 1.0, 0.36, 0.08);
      paint(c, M.steel);
    }
    drawClawHead(0, -9.2, 1.1, clawsOpen);
    flash(c, 0, -11.46, 2.2, GLOW.hacker, p.fireAge, 0.2, p.fireIndex);
    c.restore();
  }

  // Fire Badger, as it attacks: a heavy carrier on four white track pods,
  // an orange radiator drum across its back, and on a red mount at its
  // middle a long flamethrower, its fuel glowing violet through the glass,
  // reaching out past its front, which turns to its target.
  function fire_badger(c, p) {
    const T = p.team;
    const roll = (p.walk * 1.5) % 1.0;
    for (const sx of [-1, 1]) {
      // the front pod: armour, teeth ahead, rollers outboard
      for (const y of [-4.0, -2.9]) {
        rr(c, sx * 6.65 - 0.45, y - 0.45, 0.9, 0.9, 0.3);
        paint(c, M.steel);
      }
      poly(c, [sx * 2.5, -8.6, sx * 6.0, -8.6, sx * 6.3, -6.0, sx * 6.2, -2.2, sx * 2.6, -2.2]);
      paint(c, M.white);
      rr(c, sx * 4.4 - 1.0, -6.5, 2.0, 2.4, 0.2);
      paint(c, M.pale, null);
      for (const x of [3.9, 5.4]) {
        rr(c, sx * x - 0.45, -10.4 + roll * 0.2, 0.9, 1.8, 0.15);
        paint(c, M.white);
        rr(c, sx * x - 0.25, -8.6, 0.5, 0.6, 0.08);
        paint(c, T.accent);
      }
      // the back pod
      poly(c, [sx * 2.5, 0.5, sx * 5.4, 0.5, sx * 5.9, 1.5, sx * 5.9, 6.0, sx * 2.5, 6.0]);
      paint(c, M.white);
      rr(c, sx * 3.85 - 0.7, 2.0, 1.4, 1.5, 0.15);
      paint(c, M.darker);
      for (const x of [1.4, 4.6]) {
        rr(c, sx * x - 0.45, 7.6, 0.9, 1.2, 0.15);
        paint(c, M.dark);
      }
    }
    // the radiator drum across the back
    rr(c, -4.6, 4.6, 9.2, 3.1, 0.5);
    paint(c, T.deep);
    rr(c, -4.2, 4.8, 8.4, 2.6, 0.4);
    paint(c, '#ff7a3c');
    for (let y = 5.0; y < 7.3; y += 0.35) line(c, -4.0, y, 4.0, y, 'rgba(120,30,0,0.45)', 0.08);
    for (const sx of [-1, 1]) {
      rr(c, sx * 1.45 - 0.45, 5.3, 0.9, 1.9, 0.12);
      paint(c, M.dark);
    }
    // the hoses from the mount to the drum
    for (const sx of [-1, 1]) {
      c.beginPath();
      c.moveTo(sx * 0.8, 2.0);
      c.lineTo(sx * 2.0, 3.6);
      c.lineTo(sx * 4.6, 3.8);
      c.lineTo(sx * 5.0, 5.0);
      c.lineWidth = 0.4;
      c.strokeStyle = M.black;
      c.stroke();
    }
    // the mount and the flamethrower on it, turning about the mount
    c.save();
    c.rotate(p.turret);
    poly(c, [-3.4, -1.0, -2.0, -2.3, 2.0, -2.3, 3.4, -1.0, 3.0, 1.6, -3.0, 1.6]);
    paint(c, T.accent);
    poly(c, [-1.2, -1.6, 1.2, -1.6, 1.0, 1.2, -1.0, 1.2]);
    paint(c, T.deep, null);
    for (const sx of [-1, 1]) {
      rr(c, sx * 0.65 - 0.35, -2.6, 0.7, 1.4, 0.2);
      paint(c, '#b77ce8');
    }
    rr(c, -1.3, -3.7, 2.6, 0.55, 0.15);
    paint(c, M.caution);
    rr(c, -1.3, -6.4, 2.6, 2.7, 0.3);
    paint(c, M.mid);
    rr(c, -1.3, -5.3, 2.6, 0.6, 0.1);
    paint(c, M.darker, null);
    rr(c, -0.85, -8.4, 1.7, 2.1, 0.3);
    paint(c, '#d98cf5');
    for (const x of [-0.45, 0, 0.45]) line(c, x, -8.2, x, -6.6, '#f4d6ff', 0.1);
    poly(c, [-1.3, -8.4, 1.3, -8.4, 1.15, -9.4, 0.6, -10.0, -0.6, -10.0, -1.15, -9.4]);
    paint(c, M.pale);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 1.2, -8.0, sx * 2.0, -9.5, sx * 1.7, -10.1, sx * 1.15, -9.2]);
      paint(c, M.dark);
    }
    glow(c, 0, -2.0, 0.8, GLOW.fire_badger, 0.5);
    flash(c, 0, -10.6, 2.4, '#ff8a3c', p.fireAge, 0.3, p.fireIndex);
    c.restore();
  }

  // Sabertooth: a great tank on four white track pods, the front two
  // topped in the team's colour, a pointed white hull between them, and on
  // its turret two long cannons in the team's colour, which turn to their
  // target and kick back in turn as they fire.
  function sabertooth(c, p) {
    const T = p.team;
    for (const sx of [-1, 1]) {
      // the back pod
      rr(c, sx * 5.45 - 1.85, 4.0, 3.7, 8.6, 0.6);
      paint(c, M.white);
      rr(c, sx * 5.5 - 1.3, 5.5, 2.6, 4.0, 0.3);
      paint(c, M.dark);
      for (const y of [10.4, 11.4]) line(c, sx * 4.0, y, sx * 7.0, y, M.mid, 0.2);
      // the side wing and outrigger mount for the rotating secondary armament
      poly(c, [sx * 3.0, -2.8, sx * 8.6, -2.8, sx * 9.6, -0.6, sx * 9.6, 3.2, sx * 8.6, 4.2, sx * 3.0, 4.2]);
      paint(c, M.white);
      for (let i = 0; i < 4; i++) line(c, sx * (4.0 + i * 0.9), -2.4, sx * (4.0 + i * 0.9), 3.8, M.pale, 0.25);
      rr(c, sx * 8.0 - 0.9, -0.3, 1.8, 2.8, 0.35);
      paint(c, T.accent);
      // outrigger arm to the side turret (Tech_Cannon_L03/R03 at ±10.4, +1.1)
      rr(c, sx > 0 ? 8.8 : -10.5, 0.45, 1.7, 1.3, 0.2);
      paint(c, M.pale);
      const sideWeapon = sx < 0 ? 4 : 5;
      const sideRot = p.weaponRotations?.get(sideWeapon) ?? 0;
      const sideFiring = p.fireSkillKey === 'secondary_armament' && p.fireWeapon === sideWeapon;
      const sideKick = sideFiring ? recoil(p.fireAge, 0.35) * 0.65 : 0;
      c.save();
      c.translate(sx * 10.4, 1.1);
      c.rotate(sideRot);
      rr(c, -0.65, 0.5, 1.3, 1.5, 0.3);
      paint(c, M.dark);
      c.save();
      c.translate(0, sideKick);
      rr(c, -0.5, -4.3, 1.0, 4.4, 0.22);
      paint(c, T.accent);
      rr(c, -0.22, -4.5, 0.44, 1.4, 0.1);
      paint(c, M.darker);
      line(c, 0, -3.1, 0, -0.4, T.deep, 0.18);
      if (sideFiring) flash(c, 0, -4.65, 1.8, '#ffcf66', p.fireAge, 0.15, p.fireIndex);
      c.restore();
      circle(c, 0, 0, 1.32);
      paint(c, M.dark);
      circle(c, 0, 0, 1.02);
      paint(c, T.accent);
      line(c, -0.75, 0.55, 0.75, -0.55, M.darker, 0.26);
      c.restore();
      // the front pod
      rr(c, sx * 6.0 - 2.0, -12.6, 4.0, 8.4, 0.6);
      paint(c, M.white);
      rr(c, sx * 5.95 - 1.35, -12.4, 2.7, 4.2, 0.3);
      paint(c, T.accent);
      rr(c, sx * 5.95 - 1.1, -7.6, 2.2, 1.4, 0.2);
      paint(c, M.dark);
      rr(c, sx * 5.95 - 1.2, -5.8, 2.4, 1.2, 0.2);
      paint(c, M.pale, null);
      // a stripe of the team's colour along the back of the hull
      rr(c, sx * 2.8 - 0.4, 3.6, 0.8, 6.0, 0.15);
      paint(c, T.accent);
    }
    // the hull
    poly(c, [0, -11.3, 2.2, -9.5, 2.4, 9.8, -2.4, 9.8, -2.2, -9.5]);
    paint(c, M.white);
    rr(c, -1.3, 2.6, 2.6, 6.9, 0.3);
    paint(c, M.dark);
    rr(c, -0.6, 3.6, 1.2, 2.0, 0.15);
    paint(c, M.mid, null);
    circle(c, -2.8, 7.8, 0.7);
    paint(c, M.white);
    for (const sx of [-1, 1]) glow(c, sx * 1.6, 4.6, 0.5, GLOW.sabertooth, 0.5);
    // the turret, turning about its middle
    c.save();
    c.translate(0, -1.0);
    c.rotate(p.turret);
    c.translate(0, 1.0);
    rr(c, -2.1, -3.6, 4.2, 5.2, 0.5);
    paint(c, M.mid);
    const mainShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
    for (const sx of [-1, 1]) {
      const mine = mainShot && (p.fireWeapon === 0 ? sx < 0 : p.fireWeapon === 2 ? sx > 0 : p.fireIndex % 2 === (sx > 0 ? 1 : 0));
      const kick = mainShot ? recoil(p.fireAge, 0.6) * (mine ? 1.2 : 0.2) : 0;
      c.save();
      c.translate(0, kick);
      rr(c, sx * 2.91 - 0.75, -6.6, 1.5, 9.1, 0.3);
      paint(c, T.accent);
      line(c, sx * 2.91, -6.2, sx * 2.91, 2.0, T.deep, 0.25);
      rr(c, sx * 2.91 - 0.35, -8.3, 0.7, 1.8, 0.1);
      paint(c, '#a8e4ee');
      rr(c, sx * 2.91 - 0.6, -13.3, 1.2, 5.1, 0.2);
      paint(c, T.accent);
      for (let y = -12.7; y < -9.4; y += 0.45) line(c, sx * 2.71, y, sx * 3.11, y, M.darker, 0.15);
      if (mine) flash(c, sx * 2.91, -13.7, 2.2, '#ffb347', p.fireAge, 0.16, p.fireIndex + sx);
      c.restore();
    }
    if (p.fireSkillKey === 'anti_air_missile') flash(c, 2.91, 1.50, 1.8, '#ffae42', p.fireAge, 0.18, p.fireIndex);
    poly(c, [0, -7.0, 1.6, -6.1, 1.6, -4.3, 0, -3.4, -1.6, -4.3, -1.6, -6.1]);
    paint(c, M.dark);
    circle(c, 0, -5.3, 0.65);
    paint(c, T.accent);
    c.restore();
  }

  // Tarantula, as it fires: a four-legged walker, a white leg armoured in
  // the team's colour out to each corner, carrying a turret that turns to
  // its target: a white octagonal deck round a spine in the team's colour,
  // two long thin cannons ahead and a pair of launch blocks behind.
  function tarantula(c, p) {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 0.5;
    const ph = p.walk * Math.PI * 2 / 8;
    // the legs, out to the corners (anchored under deck, reaching ~22.6m span)
    for (const [sx, sy] of [[-1, -1], [1, -1], [-1, 1], [1, 1]]) {
      const off = Math.sin(ph + (sx * sy > 0 ? 0 : Math.PI)) * stride;
      c.save();
      c.translate(sx * 5.8, sy * (sy < 0 ? 5.2 : 5.4) + off);
      c.rotate(Math.atan2(sx, -sy));
      rr(c, -1.6, -6.8, 3.2, 7.2, 1.3);
      paint(c, M.white);
      rr(c, -1.3, -5.2, 2.6, 3.1, 0.4);
      paint(c, T.accent);
      circle(c, 0, -0.2, 0.9);
      paint(c, M.dark);
      c.restore();
    }
    // the turret
    c.save();
    c.rotate(p.turret);
    const kick = recoil(p.fireAge, 0.5);
    // the launch blocks behind
    for (const sx of [-1, 1]) {
      rr(c, sx * 4.85 - 2.65, 5.4, 5.3, 8.1, 0.6);
      paint(c, T.accent);
      for (const y of [7.6, 9.8, 12.0]) line(c, sx * 2.4, y, sx * 7.3, y, T.deep, 0.3);
      rr(c, sx * 3.05 - 0.6, 5.6, 1.2, 7.6, 0.2);
      paint(c, M.white, null);
    }
    poly(c, [-1.6, 1.0, 1.6, 1.0, 1.3, 10.0, -1.3, 10.0]);
    paint(c, M.white);
    for (let i = 0; i < 6; i++) line(c, -0.8 + i * 0.32, 9.2, -0.8 + i * 0.32, 9.9, M.mid, 0.12);
    // the deck
    poly(c, [-2.0, -5.6, 2.0, -5.6, 6.6, -2.0, 6.6, 1.8, 2.4, 4.4, -2.4, 4.4, -6.6, 1.8, -6.6, -2.0]);
    paint(c, M.white);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 2.6, -4.2, sx * 5.8, -1.6, sx * 3.0, 2.6, sx * 2.0, -1.0]);
      paint(c, M.pale, null);
      for (const y of [-1.6, 1.4]) {
        circle(c, sx * 5.3, y, 0.4);
        paint(c, M.white, M.line, 0.8);
      }
      rr(c, sx * 6.0 - 0.45, -0.9, 0.9, 2.0, 0.1);
      paint(c, M.mid, null);
      rr(c, sx * 2.6 - 0.9, 1.3, 1.8, 0.7, 0.1);
      paint(c, M.dark, null);
    }
    // the cannons, kicked back by their shot (aligned with 3D [±2.81, -14.50])
    for (const sx of [-1, 1]) {
      c.save();
      c.translate(0, kick * 1.0);
      rr(c, sx * 2.81 - 0.42, -13.4, 0.84, 7.6, 0.15);
      paint(c, T.accent);
      rr(c, sx * 2.81 - 0.3, -14.3, 0.6, 1.0, 0.1);
      paint(c, T.deep);
      flash(c, sx * 2.81, -14.50, 1.6, '#ffcf70', p.fireAge, 0.14, p.fireIndex + sx);
      c.restore();
    }
    // the spine and its cap
    rr(c, -1.3, -8.8, 2.6, 3.2, 0.5);
    paint(c, M.mid);
    rr(c, -1.45, -5.7, 2.9, 5.7, 0.9);
    paint(c, T.accent);
    for (const sx of [-1, 1]) {
      circle(c, sx * 1.85, -1.1, 0.32);
      paint(c, GLOW.tarantula, null);
      glow(c, sx * 1.85, -1.1, 0.7, GLOW.tarantula, 0.6);
    }
    c.restore();
  }

  // Phantom Ray, as it fires: a flyer with a rounded white body, a wing
  // each side carrying a rack of red missiles, two engine pods in the
  // team's colour behind, and a long boom out to a tail with red fins. Its
  // missiles leave the racks as it fires.
  function phantom_ray(c, p) {
    const T = p.team;
    const bob = Math.sin(p.t * 2.0 + p.walk) * 0.03;
    c.scale(1 + bob, 1 + bob);
    c.translate(0, -0.3);
    const fired = p.fireAge < 0.4 ? 1 - p.fireAge / 0.4 : 0;
    // symmetric twin tail booms, horizontal stabilizer & mirrored fins
    for (const sx of [-1, 1]) {
      rr(c, sx * 0.65 - 0.3, 3.2, 0.6, 4.0, 0.15);
      paint(c, M.white);
    }
    poly(c, sym([0, 6.9, 1.3, 6.9, 2.9, 7.6, 2.4, 8.4, 0, 8.4]));
    paint(c, M.white);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 2.3, 7.4, sx * 3.1, 7.3, sx * 3.4, 9.4, sx * 2.8, 9.6]);
      paint(c, T.accent);
    }
    // the engine pods
    for (const sx of [-1, 1]) {
      rr(c, sx * 3.4 - 1.2, 0.8, 2.4, 4.0, 0.9);
      paint(c, T.accent);
      rr(c, sx * 3.4 - 0.75, 0.9, 1.5, 0.9, 0.35);
      paint(c, M.darker);
      rr(c, sx * 3.4 - 0.25, 2.5, 0.5, 1.4, 0.15);
      paint(c, M.dark, null);
      rr(c, sx * 3.4 - 0.4, 4.7, 0.8, 0.6, 0.15);
      paint(c, M.black);
    }
    // the wings and their racks (symmetric wingtips)
    for (const sx of [-1, 1]) {
      poly(c, [sx * 2.0, -2.3, sx * 5.2, -2.3, sx * 4.6, -1.2, sx * 2.0, -1.0]);
      paint(c, M.white);
      rr(c, sx * 4.75 - 1.9, -4.45, 3.8, 1.8, 0.15);
      paint(c, M.dark);
      rr(c, sx * 4.75 - 1.9, -5.0, 3.8, 0.65, 0.15);
      paint(c, T.accent);
      for (const x of [3.6, 4.5, 5.4]) {
        if (fired && Math.round(x * 2) % 3 === p.fireIndex % 3) continue;
        rr(c, sx * x - 0.25, -4.3, 0.5, 2.0, 0.2);
        paint(c, T.accent);
        circle(c, sx * x, -4.4, 0.25);
        paint(c, M.pale);
      }
      rr(c, sx * 7.15 - 0.45, -5.6, 0.9, 3.5, 0.35);
      paint(c, M.dark);
      rr(c, sx * 7.15 - 0.32, -5.4, 0.64, 1.4, 0.18);
      paint(c, M.pale, null);
    }
    // the body and the guns ahead of it
    for (const sx of [-1, 1]) {
      line(c, sx * 2.2, -5.0, sx * 2.2, -7.4, M.mid, 0.12);
      line(c, sx * 1.3, -5.0, sx * 1.3, -6.9, M.mid, 0.12);
      rr(c, sx * 1.65 - 0.45, -5.9, 0.9, 1.2, 0.2);
      paint(c, M.dark);
    }
    rr(c, -1.1, -0.5, 2.2, 3.7, 0.4);
    paint(c, M.mid);
    poly(c, [0, -5.1, 1.2, -4.8, 2.1, -3.0, 2.1, -1.0, 1.4, 0.6, -1.4, 0.6, -2.1, -1.0, -2.1, -3.0, -1.2, -4.8]);
    paint(c, M.white);
    poly(c, [-0.8, -4.95, 0.8, -4.95, 0.5, -4.6, -0.5, -4.6]);
    paint(c, GLOW.phantom_ray, null);
    poly(c, [0, -2.2, 0.75, -1.5, 0.5, -0.4, -0.5, -0.4, -0.75, -1.5]);
    paint(c, T.accent);
    rr(c, -1.3, 2.4, 2.6, 0.9, 0.2);
    paint(c, M.white);
    if (p.fireSkillKey === 'sticky_oil_bomb') {
      flash(c, 0, -5.30, 1.4, '#c8b878', p.fireAge, 0.15, p.fireIndex);
    } else {
      const sx = (p.fireIndex % 2) === 0 ? -1 : 1;
      flash(c, sx * 4.40, -4.60, 1.5, '#ffcf70', p.fireAge, 0.15, p.fireIndex);
    }
  }

  // Wraith: a flying ring. Its outer ring, four heavy white plates on a dark
  // band with red blades along its rim, turns about a disc crossed by four
  // beams, ringed with yellow armour and holding a toothed disc in the
  // team's colour round its glowing hub.
  function arcBand(c, r, width, a0, a1, colour) {
    c.beginPath();
    c.arc(0, 0, r, a0, a1);
    c.lineWidth = width;
    c.strokeStyle = colour;
    c.stroke();
  }
  function wraith(c, p) {
    const T = p.team;
    const pulse = 0.7 + 0.3 * Math.sin(p.t * 4);
    // the disc
    circle(c, 0, 0, 9.4);
    paint(c, M.dark);
    arcBand(c, 8.6, 0.25, 0, Math.PI * 2, M.white);
    for (let k = 0; k < 4; k++) {
      c.save();
      c.rotate((k * Math.PI) / 2);
      rr(c, -0.5, -8.8, 1.0, 6.8, 0.1);
      paint(c, M.darker);
      rr(c, -1.0, -8.8, 2.0, 0.6, 0.1);
      paint(c, M.white);
      // the yellow armour along each quarter
      for (const a of [-0.17, 0, 0.17, 0.6, 0.8]) {
        const x = Math.sin(a) * 6.5, y = -Math.cos(a) * 6.5;
        poly(c, [x - 0.65, y, x - 0.33, y - 0.56, x + 0.33, y - 0.56, x + 0.65, y, x + 0.33, y + 0.56, x - 0.33, y + 0.56]);
        paint(c, '#e8b53c');
      }
      c.restore();
    }
    // the toothed disc and the hub
    circle(c, 0, 0, 4.0);
    paint(c, T.accent);
    for (let i = 0; i < 16; i++) {
      const a = (i * Math.PI) / 8;
      poly(c, [Math.cos(a - 0.1) * 2.7, Math.sin(a - 0.1) * 2.7, Math.cos(a) * 3.5, Math.sin(a) * 3.5, Math.cos(a + 0.1) * 2.7, Math.sin(a + 0.1) * 2.7]);
      paint(c, T.deep, null);
    }
    circle(c, 0, 0, 2.1);
    paint(c, M.darker);
    glow(c, 0, 0, 2.2, GLOW.wraith, 0.5 * pulse);
    circle(c, 0, 0, 1.0);
    paint(c, M.steel);
    // the outer ring, turning
    c.save();
    c.rotate(p.t * 0.5);
    arcBand(c, 10.2, 1.6, 0, Math.PI * 2, M.darker);
    for (let k = 0; k < 4; k++) {
      const a = (k * Math.PI) / 2 - 1.75;
      arcBand(c, 11.0, 2.8, a, a + 0.95, M.white);
      arcBand(c, 11.0, 0.35, a + 0.15, a + 0.8, M.pale);
      arcBand(c, 12.9, 0.45, a - 0.2, a + 0.75, T.accent);
      for (let i = 0; i < 5; i++) {
        const b = a - 0.15 + i * 0.2;
        poly(c, [Math.cos(b) * 12.6, Math.sin(b) * 12.6, Math.cos(b + 0.08) * 13.4, Math.sin(b + 0.08) * 13.4, Math.cos(b + 0.12) * 12.6, Math.sin(b + 0.12) * 12.6]);
        paint(c, T.accent, null);
      }
      const m = a + 1.25;
      c.save();
      c.rotate(m + Math.PI / 2);
      rr(c, -0.7, -10.6, 1.4, 1.0, 0.15);
      paint(c, M.pale);
      c.restore();
    }
    c.restore();
    const wIdx = p.fireWeapon != null && p.fireWeapon >= 0 && p.fireWeapon < WRAITH_TURRETS.length
      ? p.fireWeapon
      : (p.fireSlot != null && p.fireSlot >= 0 && p.fireSlot < WRAITH_TURRETS.length ? p.fireSlot : null);
    let fx = 0, fy = 0;
    if (wIdx != null) {
      const [px, py] = WRAITH_TURRETS[wIdx];
      const wRot = p.weaponRotations?.get(wIdx) ?? ((wIdx - 3.5) * Math.PI / 6);
      fx = px + Math.sin(wRot) * 2.6;
      fy = py - Math.cos(wRot) * 2.6;
    }
    flash(c, fx, fy, 3.0, GLOW.wraith, p.fireAge, 0.2, p.fireIndex);
  }

  // Scorpion, as it fires: a six-legged walker, each leg out to a white
  // foot armoured in the team's colour, its white body carrying a long
  // rail launcher in the team's colour that turns to its target and kicks
  // back as it fires.
  const SCORPION_LEGS = [[-3.0, -3.5, -9.2, -8.8], [3.0, -3.5, 9.2, -8.8], [-4.5, 0.8, -10.5, 0.8], [4.5, 0.8, 10.5, 0.8], [-3.0, 5.0, -9.2, 8.8], [3.0, 5.0, 9.2, 8.8]];
  function scorpion(c, p) {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 0.6;
    const ph = p.walk * Math.PI * 2 / 8;
    SCORPION_LEGS.forEach(([hx, hy, fx, fy], i) => {
      const off = Math.sin(ph + (i % 2 ? Math.PI : 0)) * stride;
      const [ex, ey] = [fx, fy + off];
      c.save();
      c.translate(ex, ey);
      c.rotate(Math.atan2(ex - hx, -(ey - hy)));
      const len = Math.hypot(ex - hx, ey - hy);
      rr(c, -1.0, 0.5, 2.0, len - 1.0, 0.4);
      paint(c, M.dark);
      rr(c, -1.6, -2.3, 3.2, 4.2, 0.8);
      paint(c, M.white);
      rr(c, -1.6, -2.3, 0.7, 4.2, 0.3);
      paint(c, T.accent, null);
      rr(c, -0.6, -1.6, 1.2, 1.5, 0.15);
      paint(c, M.darker, null);
      line(c, -0.2, -1.45, -0.2, -0.3, '#9fd8e6', 0.15);
      line(c, 0.2, -1.45, 0.2, -0.3, '#9fd8e6', 0.15);
      c.restore();
    });
    // the body
    poly(c, [-2.9, -6.8, 2.9, -6.8, 5.6, -1.7, 5.6, 1.6, 3.2, 4.4, 3.0, 9.0, -3.0, 9.0, -3.2, 4.4, -5.6, 1.6, -5.6, -1.7]);
    paint(c, M.white);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 3.2, -5.6, sx * 5.0, -1.8, sx * 3.6, -0.4]);
      paint(c, M.darker, null);
    }
    circle(c, -3.8, -0.6, 0.6);
    paint(c, M.pale);
    // the launcher, turning about the body's middle
    c.save();
    c.rotate(p.turret);
    c.translate(0, recoil(p.fireAge, 0.8) * 1.2);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 1.0, 0.5, sx * 2.6, 1.0, sx * 3.6, 7.8, sx * 2.6, 8.6, sx * 1.0, 8.0]);
      paint(c, T.accent);
      line(c, sx * 2.0, -1.8, sx * 2.0, 0.6, '#9fd8e6', 0.3);
      for (const y of [8.6, 9.6]) {
        circle(c, sx * 1.4, y, 0.55);
        paint(c, T.accent);
      }
    }
    rr(c, -0.95, -9.8, 1.9, 20.6, 0.9);
    paint(c, M.darker);
    line(c, 0, -9.2, 0, 10.2, M.steel, 0.25);
    rr(c, -1.25, -10.2, 2.5, 8.8, 0.4);
    paint(c, T.accent);
    rr(c, -0.7, -11.0, 1.4, 1.0, 0.3);
    paint(c, M.dark);
    glow(c, 0, -1.6, 0.8, GLOW.scorpion, 0.5);
    flash(c, 0, -11.4, 2.6, '#ffb347', p.fireAge, 0.2, p.fireIndex);
    c.restore();
  }

  // Typhoon, as it fires: four legs out to its corners on heavy feet, and
  // on them a turret that turns to its target: a white body with a dome at
  // its front, a gatling each side of the dome spinning as it fires, a
  // white shield hung outboard each side and a missile slung on its right.
  function typhoon(c, p) {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 0.5;
    const ph = p.walk * Math.PI * 2 / 8;
    for (const [sx, sy] of [[-1, -1], [1, -1], [-1, 1], [1, 1]]) {
      const off = Math.sin(ph + (sx * sy > 0 ? 0 : Math.PI)) * stride;
      c.save();
      c.translate(sx * 7.6, sy * 7.6 + off);
      c.rotate(Math.atan2(sx, -sy));
      rr(c, -1.1, 1.0, 2.2, 6.0, 0.5);
      paint(c, M.dark);
      rr(c, -2.0, -2.6, 4.0, 4.6, 1.0);
      paint(c, M.white);
      rr(c, -2.0, -2.6, 0.6, 4.6, 0.3);
      paint(c, T.accent, null);
      rr(c, -0.75, -0.6, 1.5, 1.5, 0.2);
      paint(c, T.accent);
      rr(c, -1.3, -2.4, 2.6, 1.3, 0.3);
      paint(c, M.darker, null);
      c.restore();
    }
    c.save();
    c.rotate(p.turret);
    const spin = p.fireAge < 0.6 && (p.fireSkillKey == null || p.fireSkillKey === 'main') ? p.t * 40 : 0;
    // the gatlings (aligned with 3D [±4.16, -10.28])
    for (const sx of [-1, 1]) {
      const mine = (p.fireSkillKey == null || p.fireSkillKey === 'main')
        && (p.fireWeapon === 0 ? sx < 0 : p.fireWeapon === 2 ? sx > 0 : true);
      rr(c, sx * 4.16 - 0.9, -3.6, 1.8, 2.2, 0.2);
      paint(c, M.darker);
      rr(c, sx * 4.16 - 0.75, -8.8, 1.5, 5.4, 0.3);
      paint(c, M.dark);
      for (let i = 0; i < 3; i++) {
        const x = sx * 4.16 + Math.sin(spin + (i * 2 * Math.PI) / 3) * 0.45;
        line(c, x, -8.6, x, -3.6, M.steel, 0.16);
      }
      rr(c, sx * 4.16 - 0.75, -9.9, 1.5, 1.2, 0.2);
      paint(c, M.white);
      if (mine) flash(c, sx * 4.16, -10.28, 1.6, '#ffcf70', p.fireAge, 0.1, p.fireIndex + sx * Math.floor(p.t * 12));
    }
    if (p.fireSkillKey === 'air_defense_mark') flash(c, 6.42, -5.20, 2.0, '#ffae42', p.fireAge, 0.18, p.fireIndex);
    // the shields
    for (const sx of [-1, 1]) {
      rr(c, sx * 6.6 - 1.7, -1.1, 3.4, 4.3, 0.5);
      paint(c, M.white);
      if (sx < 0) {
        rr(c, -8.3, -1.0, 0.6, 4.1, 0.2);
        paint(c, T.accent);
      }
      line(c, sx * 6.6, -0.6, sx * 6.6, 2.8, M.pale, 0.2);
    }
    poly(c, [6.42, -5.0, 6.82, -4.0, 6.87, 3.0, 6.07, 3.0, 6.12, -4.0]);
    paint(c, M.white);
    // the body
    rr(c, -5.2, -2.0, 10.4, 5.6, 0.8);
    paint(c, M.white);
    for (const sx of [-1, 1]) {
      rr(c, sx * 2.4 - 0.6, -3.6, 1.2, 2.0, 0.2);
      paint(c, T.accent);
      poly(c, [sx * 0.9, 0.0, sx * 1.6, 0.0, sx * 1.6, 2.2, sx * 1.1, 2.4]);
      paint(c, '#f2d544', null);
      line(c, sx * 1.4, 2.8, sx * 1.4, 5.6, M.mid, 0.12);
    }
    rr(c, -1.0, -0.4, 2.0, 3.6, 0.2);
    paint(c, M.dark, null);
    circle(c, 0, -3.1, 1.25);
    paint(c, '#b98a62');
    circle(c, 0, -3.1, 0.6);
    paint(c, M.white, null);
    glow(c, 0, -3.1, 0.6, GLOW.typhoon, 0.4);
    rr(c, -2.6, 3.2, 5.2, 0.4, 0.2);
    paint(c, M.pale, null);
    c.restore();
  }

  // Farseer: an eight-wheeled rover, a red bumper and wheel guards at its
  // front, a white hull carrying a small turret and a red sensor ball ahead,
  // a cable reel on its right, and at its back, between two red blocks, a
  // faceted dome whose facets turn.
  const FARSEER_FACETS = ['#c7a6f0', '#f2d544', '#3f5fa8', '#e8ecf1', '#9fd6f2', '#d9d0b0'];
  function farseer(c, p) {
    const T = p.team;
    const roll = (p.walk * 1.5) % 1.1;
    // the wheels
    for (const sx of [-1, 1]) {
      for (const y of [-9.0, -3.3, 2.6, 8.3]) {
        rr(c, sx * 6.5 - 1.0, y - 2.2, 2.0, 4.4, 0.8);
        paint(c, '#6b5a48');
        c.save();
        rr(c, sx * 6.5 - 1.0, y - 2.2, 2.0, 4.4, 0.8);
        c.clip();
        for (let k = y - 2.6 + roll; k < y + 2.2; k += 1.1) line(c, sx * 5.5, k, sx * 7.5, k, '#4a3d31', 0.25);
        c.restore();
      }
    }
    // the bumper and the guards at the front
    rr(c, -7.9, -10.6, 15.8, 1.2, 0.2);
    paint(c, T.accent);
    for (const sx of [-1, 1]) {
      rr(c, sx * 7.45 - 0.45, -12.3, 0.9, 5.7, 0.2);
      paint(c, T.accent);
      circle(c, sx * 7.2, -8.6, 0.25);
      paint(c, M.pale);
    }
    // the hull
    poly(c, [-3.4, -11.3, 3.4, -11.3, 5.4, -7.0, 5.4, 2.6, 3.0, 3.6, 3.0, 10.2, -3.0, 10.2, -3.0, 3.6, -5.4, 2.6, -5.4, -7.0]);
    paint(c, M.white);
    rr(c, -1.2, -10.2, 2.4, 0.6, 0.1);
    paint(c, '#6b4a2a', null);
    for (const sx of [-1, 1]) {
      rr(c, sx * 2.6 - 0.9, -9.0, 1.8, 1.0, 0.15);
      paint(c, M.darker, null);
      rr(c, sx * 2.0 - 0.6, -1.9, 1.2, 0.7, 0.1);
      paint(c, T.accent);
    }
    poly(c, [-1.6, -2.4, 1.6, -2.4, 1.2, 2.4, -1.2, 2.4]);
    paint(c, M.dark, null);
    poly(c, [-2.2, -6.3, 2.2, -6.3, 2.0, -2.8, -2.0, -2.8]);
    paint(c, T.accent);
    // the reel on the right
    circle(c, 5.6, -0.6, 1.2);
    paint(c, M.dark);
    rr(c, 4.5, -0.85, 2.2, 0.5, 0.1);
    paint(c, T.accent, null);
    circle(c, 5.6, -0.6, 0.4);
    paint(c, M.pale);
    // the sensor ball and twin missile launcher turret aligned with 3D pivot [0, -4.4]
    c.save();
    c.translate(0, -4.4);
    c.rotate(p.turret);
    circle(c, 0, 0, 2.6);
    paint(c, M.dark);
    for (const sx of [-1, 1]) {
      const fired = sx === (p.fireIndex % 2 ? 1 : -1);
      const kick = fired ? recoil(p.fireAge, 0.45) * 0.9 : 0;
      rr(c, sx * 2.94 - 1.1, -2.6 + kick, 2.2, 5.2, 0.35);
      paint(c, M.steel);
      rr(c, sx * 2.94 - 0.9, -1.8 + kick, 1.8, 3.2, 0.25);
      paint(c, M.white, null);
      rr(c, sx * 2.94 - 0.7, -3.0 + kick, 1.4, 0.6, 0.15);
      paint(c, M.darker);
      if (fired) flash(c, sx * 2.94, -3.10 + kick, 1.4, '#ffcf70', p.fireAge, 0.14, p.fireIndex + sx);
    }
    circle(c, 0, -0.5, 1.5);
    paint(c, T.accent);
    circle(c, 0, -1.3, 0.55);
    paint(c, M.glass, null);
    c.restore();
    // the back: red blocks, the dome between them
    for (const sx of [-1, 1]) {
      poly(c, [sx * 2.5, 3.8, sx * 5.3, 4.2, sx * 5.3, 9.3, sx * 2.5, 9.3]);
      paint(c, T.accent);
      poly(c, [sx * 3.0, 5.0, sx * 4.8, 7.0, sx * 3.0, 9.0]);
      paint(c, T.deep, null);
    }
    rr(c, -2.7, 9.5, 5.4, 1.0, 0.2);
    paint(c, M.white);
    circle(c, 0, 6.8, 2.05);
    paint(c, M.white);
    const turn = p.t * 0.6;
    for (let i = 0; i < 6; i++) {
      const a = turn + (i * Math.PI) / 3;
      poly(c, [0, 6.8, Math.cos(a) * 1.9, 6.8 + Math.sin(a) * 1.9, Math.cos(a + 0.7) * 1.9, 6.8 + Math.sin(a + 0.7) * 1.9]);
      paint(c, FARSEER_FACETS[i], null);
    }
    glow(c, 0, 6.8, 1.6, GLOW.farseer, 0.35);
  }

  function clamp01(v) {
    return v <= 0 ? 0 : v >= 1 ? 1 : v;
  }

  // Shared 2D/3D kinematics for Centurion's native `Centurion_TransToMelee` /
  // `Centurion_DoubleTransToMelee` (3-stage gun toss, 180° pile-bunker unfold
  // & arm hand-off) and its 4-move melee rotation (`MeleeAttack_01`, `02`,
  // `03`, `05`/`Low_01`), anchored at catalog impact phase 0.80 (`attack_point`
  // 0.8s, `backswing` 0.2s for skill 32002).
  function centurionState(p) {
    const isMelee = p.mode === 'melee' || (p.mode === 'default' && p.strike >= 0);
    const isDual = !isMelee && p.mode === 'dual';
    const rawBlend = isMelee ? (p.mode === 'melee' ? clamp01(p.modeBlend) : 1) : 0;
    const dualDrop = Boolean(p.dualRanged);

    const gunDrop = isMelee ? ease(clamp01(rawBlend / 0.32)) : 0;
    const gunFade = isMelee ? 1 - ease(clamp01((rawBlend - 0.20) / 0.14)) : 1;
    const showGun = !isMelee || rawBlend < 0.34;
    const rackSwing = isMelee ? ease(clamp01((rawBlend - 0.16) / 0.42)) : 0;
    const rackUnfold = isMelee ? ease(clamp01((rawBlend - 0.24) / 0.34)) : 0;
    const armHeld = isMelee && rawBlend >= 0.58;
    const armSettle = armHeld ? ease(clamp01((rawBlend - 0.58) / 0.42)) : 0;
    const shieldArm = isMelee ? ease(clamp01((rawBlend - 0.24) / 0.46)) : 0;
    const testPhase = clamp01((rawBlend - 0.72) / 0.16);
    const testFire = armHeld && p.strike < 0 && testPhase > 0 && testPhase < 1
      ? Math.sin(Math.PI * testPhase) * 0.55
      : 0;

    const striking = armHeld && p.strike >= 0;
    const s = striking ? clamp01(p.strike) : 0;
    const move = (((p.strikeIndex || 0) % 4) + 4) % 4;
    let windup = 0;
    let drive = 0;
    let piston = testFire;
    if (striking) {
      windup = s < 0.66
        ? ease(clamp01(s / 0.54))
        : 1 - ease(clamp01((s - 0.66) / 0.12));
      drive = s < 0.80
        ? ease(clamp01((s - 0.64) / 0.16))
        : s < 0.86
          ? 1 - 0.08 * ((s - 0.80) / 0.06)
          : 0.92 * (1 - ease(clamp01((s - 0.86) / 0.14)));
      const firePulse = s < 0.80
        ? ease(clamp01((s - 0.72) / 0.08))
        : 1 - ease(clamp01((s - 0.80) / 0.10));
      piston = move === 0 || move === 3 ? firePulse : move === 1 ? firePulse * 0.22 : 0;
    }

    let torsoYaw = 0;
    if (isMelee && !striking) {
      const twistPhase = clamp01((rawBlend - 0.12) / 0.68);
      if (twistPhase > 0 && twistPhase < 1) torsoYaw = Math.sin(Math.PI * twistPhase) * 0.32;
    } else if (striking) {
      if (move === 0) torsoYaw = windup * 0.52 - drive * 0.90;
      else if (move === 1) torsoYaw = windup * 0.57 - drive * 0.60;
      else if (move === 2) torsoYaw = -windup * 0.74 + drive * 1.05;
      else torsoYaw = windup * 0.58 - drive * 0.96;
    }

    const bashFlash = striking && move === 2
      ? (s < 0.80 ? ease(clamp01((s - 0.70) / 0.10)) : 1 - ease(clamp01((s - 0.80) / 0.12)))
      : 0;
    const cleaveFlash = striking && move === 1
      ? (s < 0.80 ? ease(clamp01((s - 0.68) / 0.12)) : 1 - ease(clamp01((s - 0.80) / 0.14)))
      : 0;

    return {
      isMelee, isDual, rawBlend, dualDrop,
      gunDrop, gunFade, showGun, rackSwing, rackUnfold, armHeld, armSettle, shieldArm,
      striking, move, windup, drive, piston, torsoYaw, bashFlash, cleaveFlash,
    };
  }

  // Centurion: a heroic heavy mech with twin curved split pauldrons, a swept
  // crested helmet, shoulder rocket pod, segmented kite shield and twin bronze
  // pile-bunker lances. Supports three native weapon stances: single heavy
  // autocannon across the chest (default), twin parallel autocannons (dual,
  // 32003), and dropped guns with kite shield on the left arm and thrusting
  // bronze pile-bunker lance in the right arm (melee, 32002).
  function centurionGun(c, T, kick, firing, fireAge, fireIndex) {
    c.save();
    c.translate(0, kick);
    // heavy rear receiver and glowing orange rotary cooling drum
    rr(c, -1.75, -2.0, 3.5, 4.6, 0.55);
    paint(c, M.dark);
    rr(c, -2.05, -4.6, 4.1, 2.8, 0.4);
    paint(c, T.deep);
    for (let i = 0; i < 6; i++) {
      rr(c, -1.75 + i * 0.62, -4.2, 0.34, 2.0, 0.08);
      paint(c, GLOW.centurion, null);
    }
    glow(c, 0, -3.2, 1.8, GLOW.centurion, firing && fireAge < 0.25 ? 0.95 : 0.45);
    // long red-armored autocannon barrel shroud with recessed vent slots
    poly(c, [-1.55, -4.6, 1.55, -4.6, 1.35, -13.2, -1.35, -13.2]);
    paint(c, T.accent);
    rr(c, -0.7, -12.2, 1.4, 6.4, 0.25);
    paint(c, M.darker);
    rr(c, -0.35, -10.8, 0.7, 3.6, 0.12);
    paint(c, M.gold, null);
    // pale collar and heavy tapered muzzle brake
    rr(c, -1.25, -14.4, 2.5, 1.4, 0.25);
    paint(c, M.white);
    poly(c, [-1.1, -14.4, 1.1, -14.4, 1.45, -16.0, 0.85, -16.8, -0.85, -16.8, -1.45, -16.0]);
    paint(c, T.accent);
    rr(c, -0.5, -16.9, 1.0, 0.6, 0.1);
    paint(c, M.darker);
    if (firing) flash(c, 0, -17.3, 3.0, '#ffb347', fireAge, 0.16, fireIndex);
    c.restore();
  }

  function centurionKiteShield(c, T) {
    // Segmented armored kite shield (pointed top/bottom, metallic ribs & core strip)
    poly(c, [0, -7.2, 3.8, -4.8, 4.4, 1.8, 2.6, 6.2, 0, 7.6, -2.6, 6.2, -4.4, 1.8, -3.8, -4.8]);
    paint(c, T.accent);
    poly(c, [0, -5.8, 2.8, -3.8, 3.2, 1.4, 1.6, 4.8, 0, 5.8, -1.6, 4.8, -3.2, 1.4, -2.8, -3.8]);
    paint(c, T.deep, null);
    rr(c, -1.25, -5.2, 2.5, 9.6, 0.45);
    paint(c, M.steel);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 1.4, -3.4, sx * 3.4, -2.2, sx * 3.6, 1.4, sx * 1.4, 2.2]);
      paint(c, M.white);
    }
    rr(c, -0.42, -4.2, 0.84, 7.4, 0.2);
    paint(c, GLOW.centurion, null);
  }

  // Native `BoneTech_AZJ_*` two-section folding hydraulic pile-bunker (top-down):
  // Front red/silver armored hydraulic launcher with yellow-black hazard breech
  // and dark conical muzzle collar; rear hinged dark-gunmetal recoil chamber
  // with side red actuator pod and plunging bronze rammer tail (`paoguan005`).
  function centurionPileBunker(c, T, unfold, piston, showFx, cleaveFlash) {
    const ext = piston * 9.8;

    // Hinged rear cylindrical hydraulic recoil chamber (`BoneTech_AZJ_root03`/`root04`).
    // Folded on back (`unfold=0`): sits compactly behind/beside the launcher;
    // mid-transition (`0<unfold<1`): swings outward through a V-angle into collinearity.
    c.save();
    const swingAng = Math.sin(Math.PI * unfold) * 1.18;
    const foldOffX = 1.35 * (1 - unfold);
    const foldOffY = 2.6 + 0.4 * unfold;
    c.translate(foldOffX, foldOffY);
    c.rotate(swingAng);
    c.scale(1, 0.84 + 0.16 * unfold);
    // Dark-gunmetal hydraulic barrel & black rib bands
    rr(c, -1.55, 0.0, 3.1, 6.8, 0.45);
    paint(c, M.dark);
    for (const ry of [1.5, 3.6, 5.4]) {
      rr(c, -1.65, ry, 3.3, 0.48, 0.12);
      paint(c, M.darker, null);
    }
    // Side-mounted team-colored armored actuator pod
    rr(c, 1.1, 1.2, 1.35, 3.9, 0.35);
    paint(c, T.accent);
    rr(c, 1.45, 1.8, 0.7, 2.5, 0.2);
    paint(c, T.deep, null);
    // Stepped steel compression collar & black rear breech flange
    rr(c, -2.0, 6.4, 4.0, 2.35, 0.38);
    paint(c, M.steel);
    rr(c, -2.05, 7.25, 4.1, 0.52, 0.12);
    paint(c, M.dark, null);
    rr(c, -1.75, 8.65, 3.5, 0.85, 0.22);
    paint(c, M.darker);
    // Rear bronze rammer tail (`paoguan005`): protrudes at rest, plunges flush into breech on fire
    const tailLen = Math.max(0.45, 4.6 * (1 - piston * 0.90));
    rr(c, -0.92, 9.4, 1.84, tailLen, 0.42);
    paint(c, '#d9a476');
    line(c, -0.25, 9.6, -0.25, 9.2 + tailLen, '#f4cfb0', 0.25);
    rr(c, -0.82, 9.25 + tailLen, 1.64, 0.35, 0.12);
    paint(c, M.darker, null);
    // Reverse breech exhaust blast (`efx_2033_Centurion_MeleeAttack_R` `fire_01`)
    if (showFx && piston > 0.15) {
      glow(c, 0, 10.6 + 2.4 * piston, 3.6 * piston, '#ff8c24', 0.85 * piston);
      poly(c, [0, 14.8 + 4.2 * piston, 1.7 * piston, 9.8, -1.7 * piston, 9.8]);
      paint(c, '#ffb84d', null);
      poly(c, [0, 13.0 + 2.8 * piston, 0.85 * piston, 9.8, -0.85 * piston, 9.8]);
      paint(c, '#fff2c2', null);
    }
    c.restore();

    // Front armored hydraulic launcher (`BoneTech_AZJ_root01`/`root002`)
    // Exposed copper butt stub peeking out the back when folded on the shoulder rack
    if (unfold < 0.85) {
      const stub = (1 - unfold) * 3.2;
      rr(c, -0.88, 2.4, 1.76, stub + 0.5, 0.35);
      paint(c, '#d69f70');
    }
    // Central dark-gunmetal barrel core
    rr(c, -1.75, -7.8, 3.5, 10.4, 0.48);
    paint(c, M.dark);
    // Outer twin curved team-colored armored cages & recessed silver side plates
    for (const sx of [-1, 1]) {
      poly(c, [sx * 1.15, -7.2, sx * 2.55, -5.8, sx * 2.65, 0.8, sx * 1.2, 2.0]);
      paint(c, T.accent);
      rr(c, sx > 0 ? 1.55 : -2.35, -5.4, 0.8, 5.6, 0.25);
      paint(c, M.pale, null);
    }
    // Top steel spine rib
    rr(c, -0.85, -6.8, 1.7, 7.6, 0.3);
    paint(c, M.steel);
    // Rear breech block with iconic yellow-black hazard warning stripes
    rr(c, -2.05, 0.9, 4.1, 1.9, 0.32);
    paint(c, M.darker);
    rr(c, -1.85, 1.25, 3.7, 1.15, 0.18);
    paint(c, '#e2a829', null);
    for (const hx of [-1.2, -0.2, 0.8]) {
      poly(c, [hx, 1.25, hx + 0.42, 1.25, hx + 0.12, 2.4, hx - 0.3, 2.4]);
      paint(c, M.darker, null);
    }
    // Stepped conical dark-steel muzzle collar
    rr(c, -2.0, -8.8, 4.0, 1.25, 0.3);
    paint(c, M.steel);
    poly(c, [-1.85, -8.8, 1.85, -8.8, 1.35, -10.3, -1.35, -10.3]);
    paint(c, M.dark);
    // Front bronze piercing stake (`paoguan003` + `paoguan006`): short cone tip at rest,
    // thick gleaming copper-bronze stake blasting forward on fire!
    if (ext > 0.15) {
      rr(c, -1.0, -10.3 - ext, 2.0, ext + 0.5, 0.3);
      paint(c, '#d9a476');
      line(c, -0.25, -10.3 - ext, -0.25, -10.0, '#f6d4b0', 0.28);
    }
    poly(c, [0, -13.9 - ext, 1.28, -10.1 - ext, -1.28, -10.1 - ext]);
    paint(c, '#e8b88a');
    line(c, 0, -13.5 - ext, 0, -10.2 - ext, '#fff2e0', 0.24);
    // Muzzle impact cone (`efx_2033_Centurion_MeleeAttack_R` `cone01`) & cleave flash
    if (showFx && piston > 0.12) {
      glow(c, 0, -13.2 - ext, 6.2 * piston, GLOW.centurion, 0.92 * piston);
      glow(c, 0, -13.8 - ext, 2.8 * piston, '#ffffff', 0.88 * piston);
      c.save();
      c.globalCompositeOperation = 'lighter';
      c.globalAlpha = 0.88 * piston;
      c.strokeStyle = '#ffbb55';
      c.lineWidth = 0.95;
      c.beginPath();
      c.moveTo(-4.8 * piston, -8.6 - ext);
      c.lineTo(0, -16.4 - ext);
      c.lineTo(4.8 * piston, -8.6 - ext);
      c.stroke();
      c.restore();
    }
    if (showFx && cleaveFlash > 0.12) {
      glow(c, 0, -12.6, 5.2 * cleaveFlash, GLOW.centurion, 0.72 * cleaveFlash);
      c.save();
      c.globalCompositeOperation = 'lighter';
      c.globalAlpha = 0.78 * cleaveFlash;
      c.strokeStyle = '#ffbb55';
      c.lineWidth = 1.1;
      c.beginPath();
      c.arc(0, -4.0, 12.0, -Math.PI * 0.82, -Math.PI * 0.18);
      c.stroke();
      c.restore();
    }
  }

  function centurion(c, p) {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 2.2;
    const ph = (p.walk * Math.PI * 2) / 14;
    const cs = centurionState(p);
    const lerp = (a, b, t) => a + (b - a) * t;

    // Legs & heavy armored boots underneath the chassis (body frame)
    for (const sx of [-1, 1]) {
      const step = Math.sin(ph + (sx > 0 ? Math.PI : 0)) * stride;
      c.save();
      c.translate(sx * 4.5, 0.6 + step);
      rr(c, -2.3, -4.2, 4.6, 8.2, 0.8);
      paint(c, M.white);
      rr(c, -1.8, -4.8, 3.6, 2.4, 0.5);
      paint(c, T.accent);
      rr(c, -1.5, -1.2, 3.0, 3.6, 0.4);
      paint(c, M.pale, null);
      c.restore();
    }

    // Upper torso, pauldrons, helmet, back gear & weapons (turret frame)
    c.save();
    c.rotate(p.turret + cs.torsoYaw);

    // Back-left kite shield (stowed on back at rest; sweeps around left shoulder during transform)
    if (cs.shieldArm <= 0) {
      c.save();
      c.translate(-3.4, 6.2);
      c.rotate(-0.34);
      c.scale(0.86, 0.82);
      centurionKiteShield(c, T);
      c.restore();
    } else if (!cs.armHeld && cs.shieldArm < 1) {
      const sa = cs.shieldArm;
      c.save();
      c.translate(lerp(-3.4, -9.2, sa) - Math.sin(Math.PI * sa) * 2.4, lerp(6.2, -3.2, sa));
      c.rotate(lerp(-0.34, 0.82, sa));
      c.scale(lerp(0.86, 0.96, sa), lerp(0.82, 0.92, sa));
      centurionKiteShield(c, T);
      c.restore();
    }

    // Right-shoulder hinged back pylon (stays on back in melee; holds folded pile-bunker before hand-off)
    c.save();
    c.translate(4.6, 6.8);
    c.rotate(0.18);
    rr(c, -2.0, -2.6, 4.0, 5.2, 0.65);
    paint(c, M.dark);
    rr(c, -1.5, -2.0, 3.0, 3.2, 0.45);
    paint(c, T.accent);
    c.restore();

    // Central armored torso & tapered white breastplate
    poly(c, [-5.6, -4.4, 5.6, -4.4, 6.4, 3.2, 4.4, 6.0, -4.4, 6.0, -6.4, 3.2]);
    paint(c, M.dark);
    poly(c, [-4.8, -5.0, 4.8, -5.0, 5.2, 2.2, -5.2, 2.2]);
    paint(c, M.white);
    poly(c, [-3.0, -4.6, 3.0, -4.6, 2.2, 1.0, -2.2, 1.0]);
    paint(c, M.pale, null);
    rr(c, -1.6, -5.4, 3.2, 1.4, 0.3);
    paint(c, M.steel);
    glow(c, 0, -4.8, 1.3, GLOW.centurion, 0.65);

    // Back-left shoulder rocket pod (skill 32004, aligned straight forward 0°, tip [-4.90, 0.60])
    c.save();
    c.translate(-4.90, 3.80);
    rr(c, -2.0, -2.8, 4.0, 5.4, 0.6);
    paint(c, T.accent);
    rr(c, -1.5, -3.2, 3.0, 1.6, 0.3);
    paint(c, M.dark);
    for (const mx of [-0.8, 0, 0.8]) {
      circle(c, mx, -2.4, 0.32);
      paint(c, M.white, null);
    }
    if (p.fireSkillKey === 'homing_missile') flash(c, 0, -3.2, 2.2, '#ff9513', p.fireAge, 0.18, p.fireIndex);
    c.restore();

    // Twin iconic split curved shoulder pauldrons with orange core rings
    for (const sx of [-1, 1]) {
      c.save();
      c.translate(sx * 7.6, 0.4);
      c.rotate(sx * 0.22);
      rr(c, -2.4, -3.6, 4.8, 7.2, 1.2);
      paint(c, M.dark);
      rr(c, -1.4, -2.6, 2.8, 5.2, 0.6);
      paint(c, M.darker);
      glow(c, 0, 0, 1.5, GLOW.centurion, 0.55);
      // outer curved armor shell in team colour
      poly(c, [
        sx * -1.4, -4.4, sx * 2.2, -3.6, sx * 3.8, -0.6,
        sx * 3.4, 3.6, sx * 1.4, 4.8, sx * -1.6, 3.8,
        sx * 0.8, 2.0, sx * 1.0, -1.8,
      ]);
      paint(c, T.accent);
      poly(c, [sx * 1.2, -2.6, sx * 2.6, -1.0, sx * 2.4, 2.4, sx * 1.0, 2.8]);
      paint(c, M.white, null);
      c.restore();
    }

    // Weapons & forearms by active Centurion combat mode
    if (cs.isMelee) {
      // Stage 1 (0..0.34): autocannon(s) swung outward & dropped during gun toss.
      if (cs.showGun && cs.gunFade > 0.04) {
        const drop = cs.gunDrop;
        c.save();
        c.globalAlpha = cs.gunFade;
        if (cs.dualDrop) {
          for (const sx of [-1, 1]) {
            c.save();
            c.translate(sx * (7.6 + drop * 6.4), -0.5 - drop * 1.6);
            c.rotate(sx * drop * 1.05);
            c.scale(cs.gunFade, cs.gunFade);
            rr(c, -1.6, -1.0, 3.2, 4.4, 0.6);
            paint(c, M.white);
            centurionGun(c, T, 0, false, Infinity, 0);
            c.restore();
          }
        } else {
          // Left support arm releases foregrip toward shield
          c.save();
          c.translate(lerp(-6.8, -8.2, drop), lerp(-1.2, -1.6, drop));
          c.rotate(lerp(0.84, 0.25, drop));
          rr(c, -1.5, -7.2, 3.0, 8.2, 0.7);
          paint(c, M.white);
          c.restore();
          // Right autocannon swung wide right and dropped
          c.save();
          c.translate(5.5 + drop * 7.2, -1.5 - drop * 1.4);
          c.rotate(lerp(-0.44, 1.12, drop));
          c.scale(cs.gunFade, cs.gunFade);
          rr(c, -1.7, 0.2, 3.4, 4.6, 0.65);
          paint(c, M.white);
          centurionGun(c, T, 0, false, Infinity, 0);
          c.restore();
        }
        c.restore();
      }

      // Left arm & giant kite shield (flank guard in MeleeIdle; counterweight on thrusts;
      // massive forward shield bash on Move 2 `MeleeAttack_03` driven by torso +60° right twist).
      if (cs.armHeld || cs.shieldArm >= 1) {
        let sx = -9.2, sy = -4.2, sang = 0.72, sscY = 0.88;
        if (cs.striking) {
          const { move, windup, drive } = cs;
          if (move === 0 || move === 3) {
            sx = -9.2 + windup * 1.8 - drive * 3.0;
            sy = -4.2 + windup * 1.4 - drive * 1.4;
            sang = 0.72 - windup * 0.18 + drive * 0.55;
          } else if (move === 1) {
            sx = -9.2 + windup * 1.8 - drive * 4.2;
            sy = -4.2 - windup * 0.8 - drive * 1.8;
            sang = 0.72 - windup * 0.22 + drive * 0.62;
          } else {
            // Move 2 (`MeleeAttack_03`): windup torso -42° left raising shield,
            // drive torso +60° right swinging extended left arm & kite shield straight forward!
            sx = -9.2 - windup * 2.8 - drive * 7.6;
            sy = -4.2 + windup * 1.8 - drive * 4.4;
            sang = 0.72 + windup * 0.35 - drive * 1.55;
            sscY = 0.88 + drive * 0.16;
          }
        }
        line(c, -7.6, 0.4, sx * 0.88, sy * 0.75, M.dark, 2.2);
        c.save();
        c.translate(sx, sy);
        c.rotate(sang);
        rr(c, -1.5, 0.6, 3.0, 5.6, 0.6);
        paint(c, M.white);
        c.save();
        c.scale(0.96, sscY);
        centurionKiteShield(c, T);
        c.restore();
        if (cs.bashFlash > 0.12) {
          glow(c, 0, -7.8, 6.4 * cs.bashFlash, GLOW.centurion, 0.9 * cs.bashFlash);
          c.save();
          c.globalCompositeOperation = 'lighter';
          c.globalAlpha = 0.88 * cs.bashFlash;
          c.strokeStyle = '#ffbb55';
          c.lineWidth = 1.25;
          c.beginPath();
          c.arc(0, -2.2, 8.6, -Math.PI * 0.78, -Math.PI * 0.22);
          c.stroke();
          c.restore();
        }
        c.restore();
      }

      // Right arm & unfolded heavy armored hydraulic pile-bunker (after hand-off at 0.58).
      // Angles are torso-local so that with torsoTwist (-51°..-55° left on thrusts),
      // the pile-bunker drives straight ahead down the centerline into the target!
      if (cs.armHeld) {
        let wx = lerp(8.8, 8.6, cs.armSettle);
        let wy = lerp(-0.4, 2.6, cs.armSettle);
        let wang = lerp(0.56, 0.57, cs.armSettle);
        let foreshorten = lerp(0.96, 0.74, cs.armSettle);
        if (cs.striking) {
          const { move, windup, drive } = cs;
          if (move === 0) {
            // Move 0 (`MeleeAttack_01`): windup pulls back-right; drive extends right arm
            // with torso -51° left + local_yaw +41° -> dead-straight forward pile-bunker thrust!
            wx = 8.6 + windup * 3.6 + drive * 2.4;
            wy = 2.6 + windup * 5.8 - drive * 6.2;
            wang = 0.57 - windup * 0.92 + drive * 0.16;
            foreshorten = 0.74 + windup * 0.24 + drive * 0.26;
          } else if (move === 1) {
            // Move 1 (`MeleeAttack_02`): low-back windup -> diagonal rising sweep across front-left!
            wx = 8.6 + windup * 2.2 + drive * 2.6;
            wy = 2.6 + windup * 4.8 - drive * 8.6;
            wang = 0.57 - windup * 0.45 - drive * 0.68;
            foreshorten = 0.74 + windup * 0.18 + drive * 0.14;
          } else if (move === 2) {
            // Move 2 (`MeleeAttack_03`): counterbalance back-right during giant shield bash
            wx = 8.6 + windup * 0.8 - drive * 2.4;
            wy = 2.6 + windup * 2.2 - drive * 5.4;
            wang = 0.57 - windup * 0.64 - drive * 0.22;
            foreshorten = 0.74 + windup * 0.08;
          } else {
            // Move 3 (`MeleeAttack_05`/`Low_01`): high raise -> lunging downward pile-bunker slam!
            wx = 8.6 + windup * 2.4 + drive * 4.6;
            wy = 2.6 + windup * 1.4 - drive * 7.8;
            wang = 0.57 - windup * 0.60 - drive * 0.06;
            foreshorten = 0.74 + windup * 0.16 + drive * 0.16;
          }
        }
        line(c, 7.6, 0.4, wx, wy, M.dark, 2.4);
        c.save();
        c.translate(wx, wy);
        c.rotate(wang);
        // Armored white forearm holding the launcher grip
        rr(c, -1.8, -2.2, 3.6, 6.2, 0.7);
        paint(c, M.white);
        c.save();
        c.scale(1, Math.min(1.04, foreshorten));
        centurionPileBunker(c, T, 1, cs.piston, cs.striking, cs.cleaveFlash);
        c.restore();
        c.restore();
      } else if (!cs.showGun) {
        // Right forearm reaching up to catch the unfolding pile-bunker
        const reach = ease(clamp01((cs.rawBlend - 0.30) / 0.28));
        const rx = lerp(7.8, 8.8, reach);
        const ry = lerp(-0.8, -0.4, reach);
        line(c, 7.6, 0.4, rx, ry, M.dark, 2.3);
        c.save();
        c.translate(rx, ry);
        c.rotate(0.45);
        rr(c, -1.7, -2.0, 3.4, 5.4, 0.65);
        paint(c, M.white);
        c.restore();
      }
    } else if (cs.isDual) {
      // DUAL-WIELD MODE (32003 + 32001): twin parallel heavy autocannons forward!
      const rightFiring = p.fireSkillKey == null || p.fireSkillKey === 'main';
      const leftFiring = p.fireSkillKey === 'dual_wield';
      const rightKick = rightFiring ? recoil(p.fireAge, 0.55) * 1.4 : 0;
      const leftKick = leftFiring ? recoil(p.fireAge, 0.55) * 1.4 : 0;
      for (const [sx, kick, firing] of [[-1, leftKick, leftFiring], [1, rightKick, rightFiring]]) {
        c.save();
        c.translate(sx * 7.60, -2.30);
        rr(c, -1.6, -1.0, 3.2, 4.4, 0.6);
        paint(c, M.white);
        centurionGun(c, T, kick, firing, p.fireAge, p.fireIndex);
        c.restore();
      }
    } else {
      // DEFAULT RANGED MODE: right arm holds the heavy autocannon strictly
      // straight ahead (0° collinear with projectile path, tip [6.25, -18.60])
      // while the left armored forearm reaches across to steady its foregrip.
      const gunShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
      const kick = gunShot ? recoil(p.fireAge, 0.58) * 1.5 : 0;
      // Left support arm reaching across to grip the autocannon foregrip
      c.save();
      c.translate(-6.8, -1.2);
      c.rotate(1.06);
      rr(c, -1.5, -12.2, 3.0, 12.8, 0.7);
      paint(c, M.white);
      rr(c, -1.7, -8.2, 3.4, 1.5, 0.35);
      paint(c, T.accent);
      rr(c, -1.6, -13.4, 3.2, 2.2, 0.5);
      paint(c, M.dark);
      c.restore();
      // Right armored forearm & heavy straight-ahead autocannon
      c.save();
      c.translate(6.25, -1.30);
      rr(c, -1.7, 0.2, 3.4, 4.6, 0.65);
      paint(c, M.white);
      centurionGun(c, T, kick, gunShot, p.fireAge, p.fireIndex);
      c.restore();
    }

    // Swept crested helmet drawn cleanly on top of the torso collar
    poly(c, [0, -4.4, 2.2, -2.4, 2.5, 2.6, 1.4, 4.0, -1.4, 4.0, -2.5, 2.6, -2.2, -2.4]);
    paint(c, T.accent);
    poly(c, [0, -5.2, 0.85, -1.6, 0.65, 3.6, -0.65, 3.6, -0.85, -1.6]);
    paint(c, T.deep);
    rr(c, -1.3, -2.8, 2.6, 1.0, 0.25);
    paint(c, M.darker);
    rr(c, -0.95, -2.6, 1.9, 0.45, 0.12);
    paint(c, GLOW.centurion, null);

    // High-mounted folded pile-bunker sits above the right shoulder (`z > pauldron`),
    // swinging outboard & unfolding 180° during Stage 2 before right-arm hand-off at 0.58.
    if (!cs.armHeld) {
      c.save();
      const rx = lerp(5.8, 8.8, cs.rackSwing);
      const ry = lerp(5.8, -0.4, cs.rackSwing);
      const rang = lerp(0.08, 0.56, cs.rackSwing);
      const rsc = lerp(0.76, 0.96, cs.rackSwing);
      c.translate(rx, ry);
      c.rotate(rang);
      c.scale(0.86, rsc);
      centurionPileBunker(c, T, cs.rackUnfold, 0, false, 0);
      c.restore();
    }

    c.restore();
  }

  // Fortress, braced to fire: a giant biped, a long cannon in the team's
  // colour on each shoulder, a heavy armoured block on each arm and a long
  // white blade outboard of it, its great feet in the team's colour behind.
  // Its cannons kick back in turn as they fire.
  function fortress(c, p) {
    const T = p.team;
    // feet stay on chassis (body frame); torso, arms and shoulder cannons turn with p.turret
    for (const sx of [-1, 1]) {
      rr(c, sx * 6.6 - 3.0, 4.0, 6.0, 7.6, 0.8);
      paint(c, T.accent);
      for (const x of [5.0, 6.6, 8.2]) line(c, sx * x, 4.6, sx * x, 11.0, T.deep, 0.3);
    }
    c.save();
    c.rotate(p.turret);
    for (const sx of [-1, 1]) {
      // the wing between body and arm
      poly(c, [sx * 3.4, -4.0, sx * 9.6, -3.4, sx * 9.6, 4.0, sx * 3.4, 4.2]);
      paint(c, M.mid);
      circle(c, sx * 11.6, 6.0, 0.6);
      paint(c, M.steel);
      // the blade
      poly(c, [sx * 13.2, -12.6, sx * 12.0, -12.0, sx * 13.4, 0.0, sx * 15.2, 5.0, sx * 16.6, 3.0, sx * 15.6, -3.0]);
      paint(c, M.white);
      poly(c, [sx * 12.9, -11.0, sx * 13.9, 0.0, sx * 14.6, -0.2, sx * 13.6, -10.5]);
      paint(c, M.dark, null);
      poly(c, [sx * 15.8, -1.8, sx * 14.5, -1.4, sx * 14.6, 0.4, sx * 15.9, 0.4]);
      paint(c, T.accent, null);
      // the arm's armour
      rr(c, sx * 11.6 - 1.7, -8.3, 3.4, 3.0, 0.4);
      paint(c, T.accent);
      rr(c, sx * 11.4 - 1.9, -3.0, 3.8, 6.3, 0.6);
      paint(c, T.accent);
      rr(c, sx * 11.4 - 0.9, -1.6, 1.8, 3.4, 0.2);
      paint(c, M.white, null);
    }
    // the body
    poly(c, [0, -6.8, 3.4, -5.2, 3.4, 4.0, -3.4, 4.0, -3.4, -5.2]);
    paint(c, M.mid);
    rr(c, -1.3, -2.4, 2.6, 3.2, 0.3);
    paint(c, M.darker);
    circle(c, 0, -0.6, 0.6);
    paint(c, M.glass);
    glow(c, 0, 6.1, 0.8, GLOW.fortress, 0.6);
    // the cannons (aligned with 3D [±6.21, -17.17])
    const mainShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
    for (const sx of [-1, 1]) {
      const mine = mainShot && (p.fireWeapon === 0 ? sx < 0 : p.fireWeapon === 3 ? sx > 0 : p.fireIndex % 2 === (sx > 0 ? 1 : 0));
      const kick = mainShot ? recoil(p.fireAge, 0.7) * (mine ? 1.6 : 0.3) : 0;
      c.save();
      c.translate(0, kick);
      rr(c, sx * 6.2 - 2.1, -9.0, 4.2, 10.0, 0.6);
      paint(c, T.accent);
      rr(c, sx * 6.2 - 1.0, -7.2, 2.0, 1.2, 0.2);
      paint(c, M.darker);
      poly(c, [sx * 6.2, -4.6, sx * 6.9, -1.2, sx * 5.5, -1.2]);
      paint(c, M.white, null);
      rr(c, sx * 6.2 - 1.5, -10.6, 3.0, 0.8, 0.2);
      paint(c, T.accent);
      rr(c, sx * 6.2 - 0.6, -12.6, 1.2, 2.2, 0.1);
      paint(c, M.dark);
      rr(c, sx * 6.2 - 0.85, -16.6, 1.7, 4.2, 0.3);
      paint(c, T.accent);
      if (mine) flash(c, sx * 6.21, -17.17, 2.8, '#ffb347', p.fireAge, 0.16, p.fireIndex + sx);
      c.restore();
    }
    if (p.fireSkillKey === 'anti_air_barrage' || p.fireSkillKey === 'rocket_punch') {
      const sx = p.fireWeapon === 1 || p.fireWeapon === 2 ? -1 : 1;
      flash(c, sx * 12.2, p.fireSkillKey === 'rocket_punch' ? -12.6 : -8.3, 2.4, '#ffb347', p.fireAge, 0.18, p.fireIndex);
    }
    c.restore();
  }

  // Vulcan: a giant biped whose arms are flamethrowers reaching ahead, each
  // ending in a clawed head in the team's colour and a long spike, red
  // armour on its shoulders, a white chest and two orange fuel tanks on its
  // back round a glowing exhaust. Its claws flare as it fires.
  function vulcan(c, p) {
    const T = p.team;
    // the fuel tanks and the back
    for (const sx of [-1, 1]) {
      for (const [x, y] of [[12.5, 4.5], [11.0, 10.2]]) {
        circle(c, sx * x, y, 0.8);
        paint(c, M.pale);
      }
      circle(c, sx * 8.5, 6.2, 3.6);
      paint(c, '#f27a2a');
      circle(c, sx * 8.5, 6.2, 2.6);
      paint(c, '#ff9a4a', null);
      line(c, sx * 8.5, 6.2, sx * 9.8, 3.4, M.dark, 0.35);
      circle(c, sx * 8.5, 6.2, 0.55);
      paint(c, T.accent);
    }
    rr(c, -2.4, 2.8, 4.8, 4.4, 0.4);
    paint(c, M.mid);
    circle(c, 0, 8.6, 1.6);
    paint(c, M.dark);
    circle(c, 0, 8.6, 0.8);
    paint(c, M.darker, null);
    glow(c, 0, 8.6, 1.4, GLOW.vulcan, 0.5);
    // The chest and both flamethrowers turn together above the chassis.
    c.save();
    c.rotate(p.turret);
    for (const sx of [-1, 1]) {
      rr(c, sx * 6.4 - 1.9, -6.0, 3.8, 8.4, 0.4);
      paint(c, M.white);
      poly(c, [sx * 4.5, -1.6, sx * 8.3, -1.6, sx * 8.3, 2.4, sx * 4.5, 2.4]);
      paint(c, M.pale, null);
      circle(c, sx * 4.0, -1.0, 1.3);
      paint(c, M.pale);
    }
    rr(c, -2.1, -7.6, 4.2, 10.4, 0.4);
    paint(c, M.mid);
    poly(c, [-1.4, -7.6, 1.4, -7.6, 2.1, -4.6, -2.1, -4.6]);
    paint(c, M.white);
    rr(c, -0.6, -2.6, 1.2, 4.2, 0.1);
    paint(c, M.darker, null);
    // the arms
    for (const sx of [-1, 1]) {
      rr(c, sx * 11.4 - 2.2, -6.0, 4.4, 7.4, 0.4);
      paint(c, T.accent);
      for (const y of [-3.0, -1.0]) {
        rr(c, sx * 10.1 - 0.15, y, 0.3, 0.8, 0.05);
        paint(c, M.white, null);
      }
      rr(c, sx * 14.8 - 0.35, -1.6, 0.7, 2.6, 0.2);
      paint(c, M.steel);
      rr(c, sx * 11.4 - 3.6, -13.5, 7.2, 7.2, 0.8);
      paint(c, M.dark);
      rr(c, sx * 11.4 - 2.2, -12.8, 4.4, 4.2, 0.4);
      paint(c, M.white);
      rr(c, sx * 11.4 - 0.9, -8.4, 1.8, 1.4, 0.2);
      paint(c, M.pale, null);
      poly(c, [sx * 9.4, -13.4, sx * 13.6, -13.4, sx * 13.3, -16.4, sx * 12.4, -17.6, sx * 10.6, -17.6, sx * 9.7, -16.4]);
      paint(c, T.accent);
      poly(c, [sx * 10.6, -14.2, sx * 12.2, -14.2, sx * 11.4, -16.8]);
      paint(c, M.white, null);
      poly(c, [sx * 11.3, -17.4, sx * 11.9, -17.4, sx * 11.6, -24.0]);
      paint(c, M.dark);
    }
    if (p.fireSkillKey === 'incendiary_bomb' || p.fireSkillKey === 'sticky_oil_bomb') {
      const sx = p.fireWeapon === 3 ? 1 : -1;
      flash(c, sx * 6.4, -6.0, 2.8, '#ffb347', p.fireAge, 0.2, p.fireIndex);
    } else {
      for (const [x, y] of VULCAN_NOZZLES)
        flash(c, x, y, 3.6, '#ff8a3c', p.fireAge, 0.3, p.fireIndex + Math.sign(x));
    }
    c.restore();
  }

  // Melting Point, as it fires: a platform on four legs out to its corners,
  // each on a heavy foot armoured in the team's colour, and on it a round
  // body under an arched white frame, a golden emitter across its middle
  // that glows and blazes as it fires, gold canisters round it.
  function melting_point(c, p) {
    const T = p.team;
    const pulse = 0.7 + 0.3 * Math.sin(p.t * 5);
    for (const [sx, sy] of [[-1, -1], [1, -1], [-1, 1], [1, 1]]) {
      c.save();
      c.translate(sx * 13.0, sy * 12.6);
      c.rotate(Math.atan2(sx, -sy));
      rr(c, -2.0, 2.0, 4.0, 10.0, 0.6);
      paint(c, M.mid);
      rr(c, -1.2, 3.0, 2.4, 5.0, 0.3);
      paint(c, M.white, null);
      rr(c, -2.8, -2.8, 5.6, 5.6, 0.6);
      paint(c, M.dark);
      rr(c, -2.4, -2.4, 4.8, 1.2, 0.2);
      paint(c, T.accent);
      rr(c, -2.4, 1.2, 4.8, 1.2, 0.2);
      paint(c, T.accent);
      rr(c, -1.4, -1.0, 2.8, 2.0, 0.6);
      paint(c, M.pale);
      c.restore();
      c.save();
      c.translate(sx * 6.4, sy * 6.3);
      c.rotate(sx * sy * Math.PI / 4);
      rr(c, -0.6, -1.2, 1.2, 2.4, 0.4);
      paint(c, '#e8b53c');
      c.restore();
    }
    // the body
    c.save();
    c.translate(0, 0.45);
    if (p.turret) c.rotate(p.turret);
    c.translate(0, -0.45);
    circle(c, 0, 0, 6.4);
    paint(c, M.darker);
    for (let i = 0; i < 5; i++) {
      const a = -Math.PI / 2 + (i - 2) * 0.55;
      c.save();
      c.rotate(a + Math.PI / 2);
      poly(c, [-0.8, -8.2, 0.8, -8.2, 1.0, -6.6, -1.0, -6.6]);
      paint(c, M.white);
      c.restore();
    }
    for (const sx of [-1, 1]) {
      rr(c, sx * 7.5 - 1.5, -2.5, 3.0, 4.0, 0.3);
      paint(c, T.accent);
      circle(c, sx * 8.3, -3.0, 0.8);
      paint(c, M.pale);
      rr(c, sx * 10.0 - 0.6, -1.5, 1.2, 3.0, 0.2);
      paint(c, M.mid);
    }
    rr(c, -10.5, 2.5, 21.0, 0.5, 0.1);
    paint(c, '#9fd8e6', null);
    circle(c, 0, -0.4, 3.6);
    paint(c, T.deep);
    circle(c, 0, -0.4, 3.1);
    paint(c, M.black, null);
    // the arched frame
    c.beginPath();
    c.arc(0, 0.6, 5.2, Math.PI, 0);
    c.lineWidth = 0.9;
    c.strokeStyle = M.white;
    c.stroke();
    c.beginPath();
    c.arc(0, 0.6, 5.2, Math.PI, 0);
    c.lineWidth = 0.25;
    c.strokeStyle = '#9fd8e6';
    c.stroke();
    for (const sx of [-1, 1]) {
      rr(c, sx * 2.05 - 0.35, -5.0, 0.7, 9.0, 0.1);
      paint(c, M.mid);
      rr(c, sx * 2.05 - 0.45, -5.2, 0.9, 1.2, 0.1);
      paint(c, T.accent);
    }
    // the emitter
    const beamOn = p.strike >= 0 && (p.fireSkillKey == null || p.fireSkillKey === 'main' || p.fireSkillKey === 'energy_diffraction');
    glow(c, 0, 0.25, 3.0, GLOW.melting_point, 0.5 * pulse + (beamOn || p.fireAge < 0.5 ? 0.5 : 0));
    rr(c, -3.0, -0.5, 6.0, 1.5, 0.2);
    paint(c, '#e8b53c');
    line(c, -2.8, 0.25, 2.8, 0.25, GLOW.melting_point, 0.3);
    if (p.fireSkillKey === 'electromagnetic_barrage') {
      const sx = p.fireWeapon === 6 ? 1 : -1;
      flash(c, sx * 7.5, -2.5, 2.4, '#ffcf70', p.fireAge, 0.2, p.fireIndex);
    } else {
      flash(c, 0, 0.25, 3.6, GLOW.melting_point, p.fireAge, 0.25, p.fireIndex);
    }
    // the back
    for (const sx of [-1, 1]) {
      rr(c, sx * 2.6 - 1.0, 7.6, 2.0, 3.0, 0.3);
      paint(c, M.dark);
      rr(c, sx * 2.6 - 0.5, 7.9, 1.0, 0.5, 0.1);
      paint(c, T.accent, null);
    }
    c.restore();
  }

  // Overlord: a great airship, its long grey prow carrying two guns ahead
  // and a glass core glowing at its middle, a white arc each side of it on
  // a turret pod in the team's colour, and white engines and fins astern.
  function overlord(c, p) {
    const T = p.team;
    const pulse = 0.7 + 0.3 * Math.sin(p.t * 3);
    // align Y centroid and chin gun tips (-32.2m) with 3D Overlord
    c.translate(0, 5.2);
    // the engines and fins astern
    for (const sx of [-1, 1]) {
      poly(c, [sx * 13.0, 9.0, sx * 21.5, 10.4, sx * 21.0, 12.8, sx * 13.0, 13.4]);
      paint(c, M.white);
      for (const [x0, x1] of [[5.0, 8.0], [10.0, 13.0]]) {
        rr(c, sx > 0 ? x0 : -x1, 4.5, x1 - x0, 15.5, 0.4);
        paint(c, M.white);
        rr(c, (sx > 0 ? x0 : -x1) + 0.6, 6.0, x1 - x0 - 1.2, 5.0, 0.2);
        paint(c, M.pale, null);
      }
      rr(c, sx > 0 ? 8.0 : -10.0, 7.0, 2.0, 10.0, 0.2);
      paint(c, M.dark);
    }
    rr(c, -4.5, 3.0, 9.0, 14.0, 0.6);
    paint(c, M.dark);
    rr(c, -1.6, 5.0, 3.2, 3.6, 0.4);
    paint(c, T.accent);
    // the arcs
    for (const sx of [-1, 1]) {
      c.beginPath();
      if (sx < 0) c.arc(0, 1.5, 14.0, Math.PI * 0.78, Math.PI * 1.25);
      else c.arc(0, 1.5, 14.0, -Math.PI * 0.25, Math.PI * 0.22);
      c.lineWidth = 2.2;
      c.strokeStyle = M.white;
      c.stroke();
      circle(c, sx * 13.8, -13.4, 1.9);
      paint(c, T.accent);
      circle(c, sx * 13.8, -13.4, 0.9);
      paint(c, M.darker, null);
      // the red plates and discs by the core
      poly(c, [sx * 6.0, -5.2, sx * 11.2, -5.2, sx * 12.2, -1.0, sx * 6.0, -1.0]);
      paint(c, T.accent);
      for (let i = 0; i < 4; i++) line(c, sx * (7.0 + i), -4.6, sx * (7.4 + i), -1.6, T.deep, 0.2);
      circle(c, sx * 6.6, 0.8, 1.4);
      paint(c, M.mid);
    }
    // the prow (broadened to match 3D Overlord's armored bow deck)
    poly(c, [0, -31.6, 2.4, -30.2, 5.4, -27.8, 7.2, -23.6, 10.6, -20.6, 10.8, -18.8, 6.6, -17.8, 6.0, -11.0, 5.4, -1.0, 3.0, 2.4, -3.0, 2.4, -5.4, -1.0, -6.0, -11.0, -6.6, -17.8, -10.8, -18.8, -10.6, -20.6, -7.2, -23.6, -5.4, -27.8, -2.4, -30.2]);
    paint(c, M.mid);
    poly(c, [0, -29.0, 3.2, -26.0, 3.6, -13.0, 0, -11.0, -3.6, -13.0, -3.2, -26.0]);
    paint(c, M.pale, null);
    for (const sx of [-1, 1]) {
      rr(c, sx * 6.0 - 0.5, -26.0, 1.0, 4.0, 0.15);
      paint(c, T.accent);
    }
    rr(c, -0.55, -29.5, 1.1, 19.0, 0.2);
    paint(c, M.dark, null);
    for (let y = -17; y < -11; y += 1.5) {
      rr(c, -1.6, y, 0.8, 0.8, 0.05);
      paint(c, M.dark, null);
      rr(c, 0.8, y, 0.8, 0.8, 0.05);
      paint(c, M.dark, null);
    }
    poly(c, [0, -31.8, 0.9, -30.2, -0.9, -30.2]);
    paint(c, T.accent);
    // the guns ahead
    const mainShot = p.fireSkillKey == null || p.fireSkillKey === 'main';
    for (const sx of [-1, 1]) {
      const mine = mainShot && (p.fireWeapon === 2 ? sx < 0 : p.fireWeapon === 3 ? sx > 0 : true);
      rr(c, sx * 2.8 - 0.35, -33.0, 0.7, 3.0, 0.1);
      paint(c, M.white);
      rr(c, sx * 2.8 - 0.8, -37.0, 1.6, 4.2, 0.4);
      paint(c, T.accent);
      if (mine) flash(c, sx * 2.8, -37.6, 2.6, '#ffb347', p.fireAge, 0.15, p.fireIndex + sx);
    }
    if (p.fireSkillKey === 'overlord_artillery') {
      const sx = p.fireWeapon === 1 ? 1 : -1;
      flash(c, sx * 13.8, -13.4, 2.8, '#ffb347', p.fireAge, 0.18, p.fireIndex);
    }
    // the core
    rr(c, -1.3, -9.5, 2.6, 6.5, 0.6);
    paint(c, '#a8e4ee');
    poly(c, [0, -2.0, 1.3, -1.25, 1.3, 0.25, 0, 1.0, -1.3, 0.25, -1.3, -1.25]);
    paint(c, T.accent);
    glow(c, 0, -0.5, 1.8, GLOW.overlord, pulse);
    poly(c, [0, -1.2, 0.6, 0.0, -0.6, 0.0]);
    paint(c, GLOW.overlord, null);
  }

  // War Factory: a moving fortress. Four white track pods at its corners
  // and a pod of machinery each side, a white wedge at its front, its
  // middle armoured in bands and an X in the team's colour, two turbine
  // fans spinning at its back, and on top a heavy gun that turns to its
  // target.
  function war_factory(c, p) {
    const T = p.team;
    const spin = p.t * 6;
    for (const sx of [-1, 1]) {
      // the corner pods, front and back
      for (const [y0, y1] of [[-33.0, -16.5], [17.5, 35.0]]) {
        rr(c, sx > 0 ? 13.5 : -21.5, y0, 8.0, y1 - y0, 0.8);
        paint(c, M.white);
        rr(c, sx > 0 ? 15.0 : -20.0, y0 + 3.0, 5.0, y1 - y0 - 6.0, 0.4);
        paint(c, M.pale, null);
        line(c, sx * 17.5, y0 + 2.0, sx * 17.5, y1 - 2.0, M.mid, 0.4);
      }
      // four small corner missile-interceptor mounts (Bone_TurretA_01..04)
      circle(c, sx * 11.6, -13.6, 1.3);
      paint(c, M.dark);
      circle(c, sx * 11.6, -13.6, 0.85);
      paint(c, T.accent);
      circle(c, sx * 11.6, 24.8, 1.3);
      paint(c, M.dark);
      circle(c, sx * 11.6, 24.8, 0.85);
      paint(c, T.accent);
      // the outer side track pod carrying two independent twin-barrel turrets
      rr(c, sx > 0 ? 19.6 : -30.8, -14.5, 11.2, 34.0, 1.2);
      paint(c, M.white);
      rr(c, sx > 0 ? 20.6 : -29.8, -12.5, 9.2, 30.0, 0.8);
      paint(c, M.dark);
      for (const y of [-10.0, 16.5]) {
        rr(c, sx > 0 ? 21.0 : -29.4, y, 8.4, 2.2, 0.4);
        paint(c, M.pale);
      }
      rr(c, sx > 0 ? 29.8 : -32.6, 4.2, 2.8, 4.4, 0.5);
      paint(c, M.white);
      rr(c, sx > 0 ? 15.5 : -20.5, 3.5, 5.0, 4.0, 0.4);
      paint(c, M.dark);
    }
    // the body: the bands, then the armour with its X
    rr(c, -15.0, -13.0, 30.0, 23.0, 1.0);
    paint(c, M.dark);
    rr(c, -12.0, -12.6, 24.0, 8.6, 0.6);
    paint(c, T.accent);
    for (let y = -11.6; y < -4.5; y += 1.6) line(c, -11.4, y, 11.4, y, T.deep, 0.35);
    for (const sx of [-1, 1]) {
      rr(c, sx > 0 ? 2.8 : -14.6, -1.5, 11.8, 11.5, 0.6);
      paint(c, M.white);
      poly(c, [sx * 3.2, -1.0, sx * 8.6, 4.2, sx * 3.2, 9.6]);
      paint(c, T.accent, null);
      poly(c, [sx * 14.2, -1.0, sx * 8.8, 4.2, sx * 14.2, 9.6]);
      paint(c, T.accent, null);
      rr(c, sx > 0 ? 11.8 : -15.6, 4.0, 3.8, 2.2, 0.8);
      paint(c, M.darker);
    }
    // the front wedge
    poly(c, [-6.2, -35.6, 6.2, -35.6, 7.4, -16.0, -7.4, -16.0]);
    paint(c, M.white);
    poly(c, [3.6, -35.0, 6.4, -30.0, -4.2, -16.4, -6.6, -17.6]);
    paint(c, M.darker, null);
    // the back: the fans, a block between them, a white wedge astern
    for (const sx of [-1, 1]) {
      circle(c, sx * 8.7, 18.7, 3.3);
      paint(c, M.white);
      circle(c, sx * 8.7, 18.7, 2.6);
      paint(c, M.darker);
      for (let i = 0; i < 8; i++) {
        const a = spin * sx + (i * Math.PI) / 4;
        line(c, sx * 8.7, 18.7, sx * 8.7 + Math.cos(a) * 2.4, 18.7 + Math.sin(a) * 2.4, M.pale, 0.3);
      }
      glow(c, sx * 8.7, 18.7, 2.4, GLOW.war_factory, 0.3);
    }
    rr(c, -5.0, 14.0, 10.0, 12.0, 0.6);
    paint(c, M.dark);
    rr(c, -1.6, 19.5, 3.2, 2.5, 0.3);
    paint(c, T.accent);
    poly(c, [-6.0, 25.5, 6.0, 25.5, 0, 32.5]);
    paint(c, M.white);
    // stowed transverse production gantry arm across the forward deck
    circle(c, -7.5, -8.5, 4.6);
    paint(c, M.dark);
    circle(c, -7.5, -8.5, 3.1);
    paint(c, T.accent);
    rr(c, -12.0, -10.8, 26.5, 4.6, 0.6);
    paint(c, M.darker);
    rr(c, -9.5, -10.0, 22.0, 3.0, 0.4);
    paint(c, M.steel);
    rr(c, 8.0, -10.2, 5.8, 3.4, 0.4);
    paint(c, T.accent);
    rr(c, -10.2, -9.6, 3.8, 2.2, 0.3);
    paint(c, M.gold, null);
    // four independent twin-barrel main cannon turrets on the side pods
    // (0: front-left, 1: rear-left, 2: front-right, 3: rear-right)
    for (let idx = 0; idx < WAR_FACTORY_TURRETS.length; idx++) {
      const [tx, ty] = WAR_FACTORY_TURRETS[idx];
      const wRot = p.weaponRotations?.get(idx) ?? 0;
      const firing = p.fireWeapon != null
        ? p.fireWeapon === idx
        : (p.fireAge < Infinity && (p.fireIndex % 4) === idx);
      const kick = firing ? recoil(p.fireAge, 0.75) * 2.2 : 0;
      c.save();
      c.translate(tx, ty);
      c.rotate(wRot);
      circle(c, 0, 0, 4.2);
      paint(c, M.darker);
      // twin heavy white-shrouded cannon barrels recoiling independently
      c.save();
      c.translate(0, kick);
      for (const bx of [-1.45, 1.45]) {
        rr(c, bx - 0.55, -10.8, 1.1, 8.6, 0.25);
        paint(c, M.dark);
        poly(c, [bx - 0.85, -3.2, bx + 0.85, -3.2, bx + 0.65, -9.2, bx - 0.65, -9.2]);
        paint(c, M.white);
        rr(c, bx - 0.62, -11.4, 1.24, 1.2, 0.2);
        paint(c, M.darker);
        if (firing) flash(c, bx, -11.9, 2.8, '#ffb347', p.fireAge, 0.2, p.fireIndex + idx + bx);
      }
      c.restore();
      // sloped armored turret housing in team colour
      poly(c, [-3.3, -2.6, 3.3, -2.6, 3.8, 1.2, 2.6, 3.8, -2.6, 3.8, -3.8, 1.2]);
      paint(c, T.accent);
      poly(c, [-2.2, -1.8, 2.2, -1.8, 2.0, 2.2, -2.0, 2.2]);
      paint(c, T.deep, null);
      rr(c, -1.3, -0.8, 2.6, 2.2, 0.35);
      paint(c, M.mid);
      c.restore();
    }
  }

  // Sandworm keyframe stream from apps/mechbench/web/public/player/sandworm-motion.js,
  // generated by scripts/player/sandworm-motion.py from Mech_Default_23.
  const SW = typeof SANDWORM_MOTION !== 'undefined' ? SANDWORM_MOTION : null;
  const SANDWORM_SEGMENT_RADII = [4.1, 4.5, 4.7, 4.7, 4.3, 3.8];

  function sandwormNorm3(v, i) {
    const l = Math.hypot(v[i], v[i + 1], v[i + 2]);
    if (l > 1e-5) { v[i] /= l; v[i + 1] /= l; v[i + 2] /= l; }
  }
  function sandwormSample(table, s) {
    const t = Math.max(0, Math.min(1, s));
    let i = 0;
    while (i + 1 < table.length - 1 && table[i + 1][0] < t) i++;
    const a = table[i], b = table[i + 1] || a;
    const span = b[0] - a[0];
    const k = span > 1e-6 ? (t - a[0]) / span : 0;
    const out = new Array(SW.FRAME_LEN);
    out[0] = t;
    for (let j = 1; j < SW.FRAME_LEN; j++) out[j] = a[j] + (b[j] - a[j]) * k;
    sandwormNorm3(out, SW.HEAD_FWD);
    for (let arm = 0; arm < SW.ARM_COUNT; arm++) sandwormNorm3(out, SW.ARMS + arm * SW.ARM_STRIDE + 8);
    return out;
  }
  function sandwormBlend(tableA, tableB, s, reach) {
    const a = sandwormSample(tableA, s);
    const r = Math.max(0, Math.min(1, reach));
    if (r <= 0.001) return a;
    if (r >= 0.999) return sandwormSample(tableB, s);
    const b = sandwormSample(tableB, s);
    for (let j = 1; j < SW.FRAME_LEN; j++) a[j] += (b[j] - a[j]) * r;
    sandwormNorm3(a, SW.HEAD_FWD);
    for (let arm = 0; arm < SW.ARM_COUNT; arm++) sandwormNorm3(a, SW.ARMS + arm * SW.ARM_STRIDE + 8);
    return a;
  }
  function sandwormFrame(p) {
    if (!SW) return null;
    if (p.emerge >= 0) return sandwormSample(SW.UP, p.emerge);
    if (p.burrow >= 0) return sandwormSample(SW.DOWN, p.burrow);
    if (p.strike >= 0) {
      const reach = Math.max(0, Math.min(1, p.strikeReach ?? 0.4));
      return p.strikeAir
        ? sandwormBlend(SW.AIR_NEAR, SW.AIR_FAR, p.strike, reach)
        : sandwormBlend(SW.GROUND_NEAR, SW.GROUND_FAR, p.strike, reach);
    }
    const phase = ((((p.t * 0.4286) + (p.seed || 0) * 0.13) % 1) + 1) % 1;
    return sandwormSample(SW.IDLE, phase);
  }
  // Disturbed earth dome and seismic glow for an underground Sandworm, drawn
  // with no surface mech silhouette as in Mechabellum's burrowed state.
  function sandwormUnderground(c, p, alpha = 1) {
    if (alpha <= 0.01) return;
    const T = p.team;
    const baseAlpha = c.globalAlpha ?? 1;
    c.save();
    c.globalAlpha = baseAlpha * alpha;
    const speed = Math.max(0, Math.min(1, (p.speed || 0) / 10));
    const churn = Math.sin((p.walk || 0) * 0.55 + p.t * (3 + speed * 7) + (p.seed || 0));
    const sway = churn * (0.22 + speed * 0.48);

    // Subsurface seismic & team glow under the moving fault line
    glow(c, 0, -0.8, 7.2, `rgba(${T.rgb},1)`, (0.24 + speed * 0.18) * (baseAlpha * alpha));
    glow(c, 0, -2.0, 5.2, '#e27e2b', (0.22 + 0.1 * Math.abs(churn)) * (baseAlpha * alpha));

    // Plowed soil dome: pushed-ahead earthen bow wave and trailing spoil mound
    poly(c, [
      sway * 0.4, -6.6,
      3.5 + sway * 0.5, -4.6,
      5.2 + sway * 0.3, -1.2,
      4.6, 3.2,
      2.6, 6.2,
      0, 6.8,
      -2.6, 6.2,
      -4.6, 3.2,
      -5.2 + sway * 0.3, -1.2,
      -3.5 + sway * 0.5, -4.6,
    ]);
    paint(c, '#2d261f', '#15110e', 1.2);
    poly(c, [
      sway * 0.6, -5.2,
      2.6 + sway * 0.4, -3.2,
      3.8, 0.2,
      2.4, 4.1,
      0, 4.9,
      -2.4, 4.1,
      -3.8, 0.2,
      -2.6 + sway * 0.4, -3.2,
    ]);
    paint(c, '#463b30', '#1a1511', 0.9);

    // Overturned earthen clods along the V-shaped bow wave
    for (const sx of [-1, 1]) {
      poly(c, [
        sx * 0.8 + sway * 0.5, -4.8,
        sx * 3.1 + sway * 0.5, -2.5,
        sx * 3.9, 0.1,
        sx * 2.1, -0.5,
      ]);
      paint(c, '#5d4f40', '#1d1713', 0.7);
      poly(c, [
        sx * 1.6, 0.6,
        sx * 3.5, 1.8,
        sx * 2.7, 4.0,
        sx * 1.1, 2.7,
      ]);
      paint(c, '#4f4336', '#181310', 0.7);
      // Team-tinted seismic warning chevron beside the ridge
      poly(c, [
        sx * 1.4, -2.8,
        sx * 2.7, -1.2,
        sx * 2.3, -0.7,
        sx * 1.1, -2.1,
      ]);
      paint(c, T.accent, null);
    }

    // Central split fault line with recessed ember-amber & Sandworm core glint
    poly(c, [
      sway * 0.5, -4.2,
      1.0, -1.7,
      0.5 + sway * 0.3, 1.2,
      0.9, 3.6,
      0, 4.3,
      -0.8, 2.0,
      -1.1 + sway * 0.2, -1.1,
    ]);
    paint(c, '#16110e', null);
    poly(c, [sway * 0.5, -3.5, 0.5, -1.2, 0.2, 2.2, -0.2, 2.2, -0.5, -1.2]);
    paint(c, '#f2933a', null);
    circle(c, sway * 0.4, -1.4, 0.65);
    paint(c, GLOW.sandworm, null);
    c.restore();
  }
  function sandwormCrater(c, gx, gy, p, open, phase) {
    if (open <= 0.02) return;
    const T = p.team;
    const r = 4.0 + open * 3.2;
    const burst = p.burrow >= 0 || p.emerge >= 0;
    // Outer jagged crack lines and uplifted dirt slabs
    for (let i = 0; i < 6; i++) {
      const a = (i / 6) * Math.PI * 2 + 0.35 + ((p.seed || 0) % 5) * 0.21;
      const dx = Math.cos(a), dy = Math.sin(a);
      line(c, gx + dx * (r * 0.35), gy + dy * (r * 0.35), gx + dx * (r * 1.25), gy + dy * (r * 1.25), '#171310', 0.75);
      const px = gx + dx * r * 0.72, py = gy + dy * r * 0.72;
      const tx = -dy * 1.25, ty = dx * 1.25;
      poly(c, [
        px - tx, py - ty,
        gx + dx * (r * 1.05) - tx * 0.4, gy + dy * (r * 1.05) - ty * 0.4,
        gx + dx * (r * 1.05) + tx * 0.4, gy + dy * (r * 1.05) + ty * 0.4,
        px + tx, py + ty,
      ]);
      paint(c, '#4c4034', '#1a1511', 0.7);
    }
    c.beginPath();
    c.ellipse(gx, gy, r * 0.62, r * 0.52, 0, 0, Math.PI * 2);
    paint(c, '#15120f', '#3b3127', 1.1);
    if (burst) {
      const a = c.globalAlpha ?? 1;
      glow(c, gx, gy, r * 1.15, '#e88b35', open * 0.48 * a);
      glow(c, gx, gy, r * 0.8, T.accent, open * 0.25 * a);
      const t = phase < 0 ? 0.5 : phase;
      for (let i = 0; i < 8; i++) {
        const a = (i / 8) * Math.PI * 2 + (p.seed || 0) * 0.37;
        const fly = ((t * 2.4 + i * 0.19) % 1);
        const dist = r * (0.45 + fly * 1.35);
        const size = (1 - fly) * (0.65 + (i % 3) * 0.25);
        if (size > 0.15) {
          c.save();
          c.translate(gx + Math.cos(a) * dist, gy + Math.sin(a) * dist - Math.sin(fly * Math.PI) * 2.2);
          c.rotate(a + fly * 2.2);
          rr(c, -size, -size * 0.75, size * 2, size * 1.5, size * 0.25);
          paint(c, i % 2 ? '#6e5e4d' : '#4a3f34', '#1b1612', 0.6);
          c.restore();
        }
      }
    }
  }
  function sandwormGroundPoint(f) {
    const pts = [];
    for (let k = 0; k < SW.SPINE_COUNT; k++) {
      const bi = SW.SPINE + k * SW.SPINE_STRIDE;
      pts.push([f[bi], f[bi + 1], f[bi + 2]]);
    }
    pts.push([f[SW.HEAD], f[SW.HEAD + 1], f[SW.HEAD + 2]]);
    for (let i = 0; i + 1 < pts.length; i++) {
      const a = pts[i], b = pts[i + 1];
      if ((a[2] <= 0 && b[2] >= 0) || (a[2] >= 0 && b[2] <= 0)) {
        const k = Math.abs(b[2] - a[2]) > 1e-4 ? (0 - a[2]) / (b[2] - a[2]) : 0.5;
        return [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];
      }
    }
    return [f[SW.HEAD], f[SW.HEAD + 1]];
  }
  function sandwormShadow(c, f, p, vis) {
    if (vis <= 0.04) return;
    const baseAlpha = c.globalAlpha ?? 1;
    c.save();
    c.globalAlpha = baseAlpha * 0.16 * vis;
    c.fillStyle = '#000';
    for (let k = 0; k < SW.SPINE_COUNT; k++) {
      const bi = SW.SPINE + k * SW.SPINE_STRIDE;
      const h = f[bi + 2];
      if (h < -2) continue;
      const sx = f[bi] + Math.max(0, h) * 0.08 + 0.4;
      const sy = f[bi + 1] + Math.max(0, h) * 0.1 + 0.5;
      const r = SANDWORM_SEGMENT_RADII[k] * (k === 0 ? 0.85 : 1);
      c.beginPath();
      c.ellipse(sx, sy, r * 0.95, r * 0.85, 0, 0, Math.PI * 2);
      c.fill();
    }
    const hh = f[SW.HEAD + 2];
    if (hh > -2) {
      c.beginPath();
      c.ellipse(f[SW.HEAD] + Math.max(0, hh) * 0.08 + 0.4, f[SW.HEAD + 1] + Math.max(0, hh) * 0.1 + 0.5, 3.6, 4.4, 0, 0, Math.PI * 2);
      c.fill();
    }
    c.restore();
  }
  function sandwormSaw(c, p, T, wx, wy, wh, nx, ny, nh, tooth, spinDir) {
    const scale = Math.max(0, Math.min(1, (wh + 2.5) / 3.2));
    if (scale <= 0.04) return;
    const drilling = p.burrow >= 0 || p.emerge >= 0;
    const fast = drilling ? 24 : (p.strike >= 0 || p.attacking ? 16 : 4.2);
    const spin = p.t * fast * spinDir;
    const flat = Math.max(0.22, Math.min(1, Math.abs(nh)));
    const n2d = Math.hypot(nx, ny);
    const sawAng = n2d > 1e-4 ? Math.atan2(nx, -ny) : 0;
    const r = 2.35 * scale;
    const rTip = (2.92 + 0.78 * tooth) * scale;
    c.save();
    c.translate(wx, wy);
    c.rotate(sawAng);
    for (let i = 0; i < 10; i++) {
      const a0 = spin + (i * Math.PI) / 5 - 0.17;
      const a1 = spin + (i * Math.PI) / 5 + 0.17;
      const a2 = spin + (i * Math.PI) / 5 + 0.13 * spinDir;
      poly(c, [
        Math.cos(a0) * r * 0.92, Math.sin(a0) * r * 0.92 * flat,
        Math.cos(a1) * r * 0.92, Math.sin(a1) * r * 0.92 * flat,
        Math.cos(a2) * rTip, Math.sin(a2) * rTip * flat,
      ]);
      paint(c, M.pale, M.line, 0.75);
    }
    c.beginPath();
    c.ellipse(0, 0, r, r * flat, 0, 0, Math.PI * 2);
    paint(c, M.white);
    c.beginPath();
    c.ellipse(0, 0, r * 0.72, r * 0.72 * flat, 0, 0, Math.PI * 2);
    paint(c, M.darker);
    c.beginPath();
    c.ellipse(0, 0, r * 0.5, r * 0.5 * flat, 0, 0, Math.PI * 2);
    paint(c, T.accent);
    c.beginPath();
    c.ellipse(0, 0, r * 0.22, r * 0.22 * flat, 0, 0, Math.PI * 2);
    paint(c, M.steel, null);
    if (drilling || p.strike >= 0) glow(c, 0, 0, r * 1.15, GLOW.sandworm, 0.35 * (c.globalAlpha ?? 1));
    c.restore();
  }
  function sandwormHead(c, p, T, f, fallbackYaw) {
    const hx = f[SW.HEAD], hy = f[SW.HEAD + 1], hh = f[SW.HEAD + 2];
    const scale = Math.max(0, Math.min(1, (hh + 3.0) / 3.8));
    if (scale <= 0.04) return;
    const fx = f[SW.HEAD_FWD], fy = f[SW.HEAD_FWD + 1], fh = f[SW.HEAD_FWD + 2];
    const horiz = Math.hypot(fx, fy);
    const yaw = horiz > 0.08 ? Math.atan2(fx, -fy) : fallbackYaw;
    const snout = 6.0 * horiz * scale;
    const flare = p.strike >= 0 ? Math.sin(Math.min(1, p.strike / 0.55) * Math.PI) * 1.15 : 0;
    c.save();
    c.translate(hx, hy);
    c.rotate(yaw);
    if (fh > 0.55 || horiz < 0.4) {
      // Vertically pitched: looking down onto the circular jagged maw crown
      const mr = 3.2 * scale;
      circle(c, 0, 0, mr);
      paint(c, M.white);
      for (const sx of [-1, 1]) {
        poly(c, [sx * mr * 0.72, -mr * 0.55, sx * mr * 1.08, 0, sx * mr * 0.72, mr * 0.55]);
        paint(c, T.accent);
      }
      circle(c, 0, 0, mr * 0.62);
      paint(c, M.darker);
      glow(c, 0, 0, mr * 0.9, GLOW.sandworm, 0.7 * (c.globalAlpha ?? 1));
      circle(c, 0, 0, mr * 0.32);
      paint(c, '#74efff', null);
    } else {
      const tip = -(2.4 + snout) * scale;
      const rear = 3.1 * scale;
      const w = 2.65 * scale;
      // Articulated lateral mandible spurs
      for (const sx of [-1, 1]) {
        poly(c, [
          sx * (w * 0.85), -0.8 * scale,
          sx * (w * 1.48 + flare), (tip + 1.0) * 0.42,
          sx * (w * 1.12 + flare * 0.5), tip * 0.6,
          sx * (w * 0.7), -2.0 * scale,
        ]);
        paint(c, M.dark);
      }
      // White tapered cranial carapace
      poly(c, [
        0, tip,
        w * 0.8, tip * 0.72,
        w * 1.06, -0.4 * scale,
        w * 0.7, rear,
        -w * 0.7, rear,
        -w * 1.06, -0.4 * scale,
        -w * 0.8, tip * 0.72,
      ]);
      paint(c, M.white);
      for (const sx of [-1, 1]) {
        poly(c, [
          sx * w * 0.76, tip * 0.7,
          sx * w * 1.02, -0.4 * scale,
          sx * w * 0.68, -0.4 * scale,
          sx * w * 0.5, tip * 0.64,
        ]);
        paint(c, T.accent, null);
      }
      rr(c, -0.65 * scale, tip * 0.68, 1.3 * scale, Math.max(1.4, -tip * 0.54), 0.25);
      paint(c, M.darker, null);
      rr(c, -0.95 * scale, -0.3 * scale, 1.9 * scale, 1.7 * scale, 0.25);
      paint(c, T.accent);
      glow(c, 0, 0.5 * scale, 1.45 * scale, GLOW.sandworm, 0.65 * (c.globalAlpha ?? 1));
    }
    c.restore();
  }
  function sandwormSegment(c, T, x, y, h, ang, pitch, k) {
    const scale = Math.max(0, Math.min(1, (h + 2.5) / 3.2));
    if (scale <= 0.04) return;
    const r = SANDWORM_SEGMENT_RADII[k] * scale;
    const rw = r * 1.04;
    const rl = r * (0.64 + 0.38 * pitch);
    c.save();
    c.translate(x, y);
    c.rotate(ang);
    // Lateral team-accent armor ribs flanking the dorsal shell
    for (const sx of [-1, 1]) {
      poly(c, [
        sx * rw * 0.74, -rl * 0.62,
        sx * rw * 1.14, -rl * 0.16,
        sx * rw * 1.08, rl * 0.54,
        sx * rw * 0.66, rl * 0.54,
      ]);
      paint(c, T.accent);
    }
    // White carapace shield
    poly(c, [
      0, -rl,
      rw * 0.88, -rl * 0.52,
      rw * 0.94, rl * 0.32,
      rw * 0.56, rl * 0.82,
      -rw * 0.56, rl * 0.82,
      -rw * 0.94, rl * 0.32,
      -rw * 0.88, -rl * 0.52,
    ]);
    paint(c, M.white);
    // Dark recessed spine crest & forward overlap bevel
    poly(c, [0, -rl * 0.72, rw * 0.42, rl * 0.38, -rw * 0.42, rl * 0.38]);
    paint(c, M.darker, null);
    if (k >= 2 && k <= 4) {
      for (const sx of [-1, 1]) {
        rr(c, sx * rw * 0.46 - 0.32, -rl * 0.25, 0.64, rl * 0.52, 0.14);
        paint(c, '#56d6f0', null);
      }
    }
    c.restore();
  }
  function sandwormBridge(c, ax, ay, ah, bx, by, bh, radius) {
    const scale = Math.max(0, Math.min(1, (Math.max(ah, bh) + 2.5) / 3.2));
    if (scale <= 0.04) return;
    const w = radius * scale;
    line(c, ax, ay, bx, by, M.line, w * 1.08);
    line(c, ax, ay, bx, by, M.dark, w * 0.88);
    line(c, ax, ay, bx, by, M.mid, w * 0.34);
  }
  function sandworm(c, p) {
    if (!SW) {
      generic(c, p, 11, 'sandworm');
      return;
    }
    const T = p.team;
    const burrowing = p.burrow >= 0;
    const emerging = p.emerge >= 0;
    if (p.underground > 0 && !burrowing && !emerging) {
      if (p.underground >= 0.99) { sandwormUnderground(c, p, 1); return; }
    }
    const f = sandwormFrame(p);
    let maxH = f[SW.HEAD + 2];
    for (let k = 0; k < SW.SPINE_COUNT; k++) maxH = Math.max(maxH, f[SW.SPINE + k * SW.SPINE_STRIDE + 2]);
    for (let a = 0; a < SW.ARM_COUNT; a++) maxH = Math.max(maxH, f[SW.ARMS + a * SW.ARM_STRIDE + 7]);

    const moundAlpha = p.underground > 0 && !burrowing && !emerging
      ? p.underground
      : burrowing
        ? Math.max(0, Math.min(1, (p.burrow - 0.76) / 0.22))
        : emerging
          ? Math.max(0, Math.min(1, 1 - (p.emerge - 0.08) / 0.26))
          : 0;
    const bodyAlpha = 1 - Math.max(0, (moundAlpha - 0.45) / 0.55);
    const vis = Math.max(0, Math.min(1, (maxH + 3.0) / 8.0)) * bodyAlpha;

    const [gx, gy] = sandwormGroundPoint(f);
    if (moundAlpha > 0.02) sandwormUnderground(c, p, moundAlpha);
    if (p.crater > 0 && bodyAlpha > 0.05) sandwormShadow(c, f, p, vis);
    if (p.crater > 0 || burrowing || emerging) {
      const open = burrowing
        ? Math.sin(Math.min(1, Math.max(0, (p.burrow - 0.18) / 0.82)) * Math.PI) * 0.85 + 0.35
        : emerging
          ? Math.sin(Math.min(1, Math.max(0, p.emerge / 0.82)) * Math.PI) * 0.95 + 0.25
          : Math.min(1, p.crater);
      sandwormCrater(c, gx, gy, p, open * bodyAlpha, burrowing ? p.burrow : p.emerge);
    }
    if (vis <= 0.03 || maxH <= -2.4) return;

    const baseAlpha = c.globalAlpha ?? 1;
    c.save();
    if (p.turret) c.rotate(p.turret);
    if (bodyAlpha < 0.99) c.globalAlpha = baseAlpha * bodyAlpha;

    const headHoriz = Math.hypot(f[SW.HEAD_FWD], f[SW.HEAD_FWD + 1]);
    const bodyYaw = headHoriz > 0.08 ? Math.atan2(f[SW.HEAD_FWD], -f[SW.HEAD_FWD + 1]) : 0;
    const items = [];

    // 6 spine vertebrae (Body_004..Body_009) + underlying inter-segment bridges
    for (let k = 0; k < SW.SPINE_COUNT; k++) {
      const bi = SW.SPINE + k * SW.SPINE_STRIDE;
      const x = f[bi], y = f[bi + 1], h = f[bi + 2];
      const pi = k > 0 ? SW.SPINE + (k - 1) * SW.SPINE_STRIDE : bi;
      const px = k > 0 ? f[pi] : x, py = k > 0 ? f[pi + 1] : y + 1.5, ph = k > 0 ? f[pi + 2] : h - 10;
      const ni = k < SW.SPINE_COUNT - 1 ? SW.SPINE + (k + 1) * SW.SPINE_STRIDE : SW.HEAD;
      const dx = f[ni] - px, dy = f[ni + 1] - py, dh = f[ni + 2] - ph;
      const d2 = Math.hypot(dx, dy), d3 = Math.hypot(dx, dy, dh);
      const ang = d2 > 0.8 ? Math.atan2(dx, -dy) : bodyYaw;
      const pitch = d3 > 1e-4 ? d2 / d3 : 0;
      if (k > 0 && Math.min(ph, h) > -3.2) {
        const bridgeR = (SANDWORM_SEGMENT_RADII[k] + SANDWORM_SEGMENT_RADII[k - 1]) * 0.44;
        items.push({
          h: Math.min(ph, h) - 0.5,
          draw: () => sandwormBridge(c, px, py, ph, x, y, h, bridgeR),
        });
      }
      items.push({ h, draw: () => sandwormSegment(c, T, x, y, h, ang, pitch, k) });
    }
    const neck = SW.SPINE + (SW.SPINE_COUNT - 1) * SW.SPINE_STRIDE;
    if (Math.min(f[neck + 2], f[SW.HEAD + 2]) > -3.0) {
      items.push({
        h: Math.min(f[neck + 2], f[SW.HEAD + 2]) - 0.5,
        draw: () => sandwormBridge(c, f[neck], f[neck + 1], f[neck + 2], f[SW.HEAD], f[SW.HEAD + 1], f[SW.HEAD + 2], 3.4),
      });
    }
    items.push({ h: f[SW.HEAD + 2], draw: () => sandwormHead(c, p, T, f, bodyYaw) });

    // Three 120-degree articulated claw arms + projected circular saws
    const tooth = f[SW.TOOTH];
    for (let a = 0; a < SW.ARM_COUNT; a++) {
      const b = SW.ARMS + a * SW.ARM_STRIDE;
      const sx = f[b], sy = f[b + 1];
      const ex = f[b + 2], ey = f[b + 3], eh = f[b + 4];
      const wx = f[b + 5], wy = f[b + 6], wh = f[b + 7];
      const nx = f[b + 8], ny = f[b + 9], nh = f[b + 10];
      if (Math.max(eh, wh) > -2.5) {
        items.push({
          h: Math.min(eh, wh) - 0.5,
          draw: () => {
            const scale = Math.max(0, Math.min(1, (Math.max(eh, wh) + 2.5) / 3.2));
            circle(c, sx, sy, 0.9 * scale);
            paint(c, M.darker);
            line(c, sx, sy, ex, ey, M.darker, 1.9 * scale);
            line(c, sx, sy, ex, ey, M.white, 1.15 * scale);
            line(c, ex, ey, wx, wy, M.darker, 1.85 * scale);
            line(c, ex, ey, wx, wy, T.accent, 0.9 * scale);
            circle(c, ex, ey, 0.95 * scale);
            paint(c, M.white);
            circle(c, ex, ey, 0.48 * scale);
            paint(c, M.dark, null);
          },
        });
      }
      items.push({
        h: wh + 0.5,
        draw: () => sandwormSaw(c, p, T, wx, wy, wh, nx, ny, nh, tooth, a === 2 ? -1 : 1),
      });
    }

    items.sort((a, b) => a.h - b.h);
    for (const item of items) item.draw();
    c.restore();
  }

  // Raiden: a flyer shaped like a fork, two white prongs lined in the
  // team's colour reaching ahead, each with a rail gun along its inside
  // whose coils glow and blaze as it fires, a dark ring joining them to a
  // white body with a dome and twin guns, an arm each side, and two engines
  // in the team's colour astern, their exhausts glowing.
  function raiden(c, p) {
    const T = p.team;
    const bob = Math.sin(p.t * 1.6 + p.walk) * 0.02;
    c.scale(1 + bob, 1 + bob);
    const age = p.mainImpactAge;
    const hasCycle = Number.isFinite(age) && age >= 0;
    const recharge = hasCycle ? ease((age - 1.917) / 0.978) : 0;
    const ready = hasCycle ? Math.max(recharge, 1 - ease(age / 0.3)) : 0;
    const slide = 2.4 * ready;
    const pulse = 0.7 + 0.3 * Math.sin(p.t * 7);
    // the engines astern
    rr(c, -2.0, 12.5, 4.0, 8.5, 0.4);
    paint(c, M.mid);
    for (const sx of [-1, 1]) {
      rr(c, sx > 0 ? 3.5 : -8.5, 14.5, 5.0, 7.0, 0.6);
      paint(c, T.accent);
      rr(c, sx > 0 ? 3.8 : -8.2, 14.6, 4.4, 1.6, 0.3);
      paint(c, M.darker);
      for (const x of [4.3, 7.0]) {
        glow(c, sx * x, 22.0, 1.4, GLOW.raiden, pulse);
        rr(c, sx * x - 0.7, 21.3, 1.4, 1.0, 0.3);
        paint(c, '#bfefff', null);
      }
    }
    // the ring
    c.beginPath();
    c.arc(0, 3.0, 10.0, Math.PI * 0.95, Math.PI * 2.05);
    c.lineWidth = 2.2;
    c.strokeStyle = M.dark;
    c.stroke();
    // the body
    poly(c, [-12.0, 3.5, 12.0, 3.5, 12.4, 9.0, 9.6, 13.4, -9.6, 13.4, -12.4, 9.0]);
    paint(c, M.white);
    poly(c, [-9.0, 4.4, 9.0, 4.4, 9.0, 9.0, -9.0, 9.0]);
    paint(c, M.pale, null);
    // the arms out to the sides
    for (const sx of [-1, 1]) {
      rr(c, sx > 0 ? 10.8 : -14.2, -7.0, 3.4, 9.0, 0.6);
      paint(c, M.mid);
      line(c, sx * 13.2, -7.0, sx * 13.2, -9.4, M.pale, 0.15);
      poly(c, [sx * 13.6, -1.2, sx * 14.7, 0.5, sx * 13.6, 2.2, sx * 12.5, 0.5]);
      paint(c, T.accent);
    }
    // the prongs and their rail guns (coils 0,1 at [±4.6,-21.7]; outer 3,4 at [±10.6,-10.0])
    for (const sx of [-1, 1]) {
      for (const y of [-15.2, -12.6]) {
        circle(c, sx * 9.9, y, 0.9);
        paint(c, M.darker);
      }
      poly(c, [sx * 9.2, -21.0 - slide, sx * 6.4, -21.0 - slide, sx * 4.9, -13.0 - slide * 0.5, sx * 4.5, -6.0, sx * 5.8, -3.8, sx * 9.8, -3.8, sx * 11.2, -8.0, sx * 10.6, -14.0 - slide * 0.5]);
      paint(c, M.white);
      poly(c, [sx * 6.8, -20.2 - slide, sx * 5.8, -20.2 - slide, sx * 5.1, -6.4, sx * 6.2, -5.2]);
      paint(c, T.accent, null);
      rr(c, sx * 4.6 - 0.5, -21.2 - slide, 1.0, 19.0, 0.3);
      paint(c, M.white);
      rr(c, sx * 4.6 - 0.25, -16.4 - slide, 0.5, 6.4, 0.1);
      paint(c, ready > 0.2 ? '#d8f6ff' : GLOW.raiden, null);
      for (let y = -8.4; y < -2.6; y += 0.9) {
        rr(c, sx * 4.6 - 0.5, y, 1.0, 0.4, 0.05);
        paint(c, M.dark, null);
      }
      // outer emitter pod at [±10.6, -10.0]
      circle(c, sx * 10.6, -10.0, 0.95);
      paint(c, M.darker);
      circle(c, sx * 10.6, -10.0, 0.5);
      paint(c, GLOW.raiden, null);
      glow(c, sx * 10.6, -10.0, 1.2, GLOW.raiden, 0.45 * pulse);
      glow(c, sx * 4.6, -13.2 - slide * 0.6, 1.2 + 0.9 * ready, GLOW.raiden, (0.4 + 0.55 * ready) * pulse);
      flash(c, sx * 4.6, -21.7 - slide, 2.4, GLOW.raiden, p.fireAge, 0.2, p.fireIndex + sx);
    }
    if (ready > 0.75) {
      const tipY = -20.8 - slide;
      const jitter = Math.sin(Math.floor(p.t * 28) * 19) * 0.8;
      line(c, -4.6, tipY, 0, tipY + jitter, '#d8f6ff', 0.45 * ready);
      line(c, 0, tipY + jitter, 4.6, tipY, '#d8f6ff', 0.45 * ready);
    }
    // the dome and its central coil emitter (w=2 at [0, -8.4])
    rr(c, -0.5, -8.4, 1.0, 7.4, 0.2);
    paint(c, M.pale);
    circle(c, 0, -8.4, 0.65);
    paint(c, GLOW.raiden, null);
    glow(c, 0, -8.4, 1.3, GLOW.raiden, 0.55 * pulse);
    for (const sx of [-1, 1]) {
      rr(c, sx * 1.1 - 0.4, 0.0, 0.8, 3.6, 0.2);
      paint(c, M.white);
      rr(c, sx > 0 ? 3.0 : -6.0, 5.0, 3.0, 3.5, 0.3);
      paint(c, M.mid);
      for (let i = 0; i < 3; i++) line(c, sx * (3.6 + i * 0.8), 5.3, sx * (3.6 + i * 0.8), 8.2, '#a06a4a', 0.25);
    }
    circle(c, 0, 7.3, 2.8);
    paint(c, M.white);
    circle(c, 0, 7.3, 1.6);
    paint(c, M.pale, null);
  }

  // Abyss: a great flying ship. A white crested head at its front, at its
  // middle a ring in the team's colour round a dark core glowing violet, a
  // ringed pod and a drum out each side, white wings and turbines astern
  // and two long feelers trailing behind.
  function abyss(c, p) {
    const T = p.team;
    const pulse = 0.7 + 0.3 * Math.sin(p.t * 3);
    const trail = Math.sin(p.t * 1.3) * 0.6;
    // the feelers (trimmed aft reach to align centroid with 3D Abyss)
    for (const sx of [-1, 1]) {
      poly(c, [sx * 16.4, 19.5, sx * 17.2, 19.5, sx * 19.4 + trail, 26.8, sx * 18.8 + trail, 26.8]);
      paint(c, T.accent);
    }
    // the wings and turbines astern
    for (const sx of [-1, 1]) {
      poly(c, [sx * 10.0, 12.0, sx * 20.0, 13.0, sx * 24.0, 17.0, sx * 21.0, 25.0, sx * 10.0, 24.0]);
      paint(c, M.white);
      for (let i = 0; i < 5; i++) line(c, sx * (12.0 + i * 2.0), 15.0, sx * (12.5 + i * 2.0), 23.0, M.pale, 0.4);
      rr(c, sx * 8.6 - 3.0, 14.0, 6.0, 10.6, 1.4);
      paint(c, M.mid);
      for (let y = 15.0; y < 24.0; y += 1.2) line(c, sx * 6.2, y, sx * 11.0, y, M.dark, 0.3);
    }
    rr(c, -3.6, 11.0, 7.2, 14.0, 0.8);
    paint(c, T.accent);
    for (let y = 13.5; y < 24.0; y += 2.0) line(c, -2.6, y, 2.6, y, T.deep, 0.5);
    // the body round the core
    rr(c, -16.0, -1.0, 32.0, 13.0, 3.0);
    paint(c, M.dark);
    for (const sx of [-1, 1]) {
      // the drum outboard
      rr(c, sx > 0 ? 21.6 : -25.6, -0.8, 4.0, 11.6, 1.6);
      paint(c, T.accent);
      rr(c, sx > 0 ? 18.5 : -21.5, 3.2, 3.0, 3.6, 0.3);
      paint(c, M.darker);
      // the ringed pod
      rr(c, sx > 0 ? 7.0 : -12.0, 2.4, 5.0, 4.0, 1.0);
      paint(c, M.mid);
      circle(c, sx * 13.8, 4.2, 3.2);
      paint(c, T.accent);
      circle(c, sx * 13.8, 4.2, 1.8);
      paint(c, M.darker);
    }
    circle(c, 0, 5.0, 7.6);
    paint(c, T.accent);
    circle(c, 0, 5.0, 5.0);
    paint(c, M.black);
    glow(c, 0, 5.0, 4.6, GLOW.abyss, 0.6 * pulse);
    if (p.strike >= 0) glow(c, 0, 5.0, 7.8, GLOW.abyss, 0.85 * Math.sin(Math.PI * p.strike));
    circle(c, 0, 5.0, 1.6);
    paint(c, GLOW.abyss, null);
    for (let i = 0; i < 8; i++) {
      const a = (i * Math.PI) / 4;
      rr(c, Math.cos(a) * 6.3 - 0.4, 5.0 + Math.sin(a) * 6.3 - 0.4, 0.8, 0.8, 0.1);
      paint(c, T.deep, null);
    }
    if (p.fireSkillKey === 'swarm_missiles') {
      const sx = p.fireWeapon === 1 ? 1 : p.fireWeapon === 0 ? -1 : (p.fireIndex % 2 ? 1 : -1);
      flash(c, sx * 17.10, -16.50, 4.2, GLOW.abyss, p.fireAge, 0.22, p.fireIndex);
    } else if (p.fireSkillKey === 'disintegration') {
      flash(c, 0, -4.0, 5.4, GLOW.abyss, p.fireAge, 0.25, p.fireIndex);
    } else {
      flash(c, 0, 0, 6.0, GLOW.abyss, p.fireAge, 0.25, p.fireIndex);
    }
    // the shoulders, forward swarm missile rails ([±17.10, -16.50]) and the head
    for (const sx of [-1, 1]) {
      poly(c, [sx * 13.0, -12.0, sx * 19.5, -10.0, sx * 21.5, -6.0, sx * 19.5, -2.0, sx * 13.0, -2.0]);
      paint(c, M.mid);
      rr(c, sx * 17.10 - 1.35, -16.50, 2.7, 6.5, 0.5);
      paint(c, M.dark);
      rr(c, sx * 17.10 - 0.9, -16.2, 1.8, 3.2, 0.3);
      paint(c, T.accent);
      poly(c, [sx * 19.8, -9.0, sx * 22.6, -7.0, sx * 22.6, -2.4, sx * 20.0, -2.4]);
      paint(c, T.accent);
      rr(c, sx * 10.2 - 1.0, -9.0, 2.0, 3.6, 0.6);
      paint(c, '#f2a66b');
      circle(c, sx * 16.4, -4.6, 1.4);
      paint(c, M.steel);
    }
    poly(c, [0, -21.6, 4.6, -20.6, 8.0, -17.0, 12.0, -14.0, 15.4, -10.0, 13.0, -3.0, 6.0, -1.0, -6.0, -1.0, -13.0, -3.0, -15.4, -10.0, -12.0, -14.0, -8.0, -17.0, -4.6, -20.6]);
    paint(c, M.white);
    poly(c, [-3.4, -21.4, 3.4, -21.4, 4.4, -19.2, -4.4, -19.2]);
    paint(c, T.accent);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 6.0, -16.0, sx * 9.0, -12.0, sx * 6.4, -10.6]);
      paint(c, M.darker, null);
      poly(c, [sx * 9.0, -9.0, sx * 13.0, -7.0, sx * 9.6, -5.6]);
      paint(c, M.darker, null);
    }
    poly(c, [0, -15.0, 2.6, -12.6, 2.0, -6.0, -2.0, -6.0, -2.6, -12.6]);
    paint(c, T.accent, null);
    rr(c, -1.4, -10.6, 2.8, 8.0, 0.4);
    paint(c, M.mid);
    rr(c, -5.0, -6.4, 10.0, 1.6, 0.4);
    paint(c, M.mid);
  }

  // Mountain: a titan with a rank of eight launch pods across its
  // shoulders, four each side, the outermost and innermost in the team's
  // colour; between them a pointed white head over a hexagonal core whose
  // orange ring glows, and its feet behind. Standalone arc cannons (3..6)
  // rotate individually via `p.weaponRotations`.
  const MOUNTAIN_PODS = [
    [10.38, 2.9, -17.55, 9.8, true, 4, 5],
    [16.38, 2.2, -9.55, 10.4, false, 0, 1],
    [22.36, 2.3, -15.05, 10.4, true, 2, 2],
    [28.31, 3.6, -21.55, 10.8, true, 3, 6],
  ];
  function mountain(c, p) {
    const T = p.team;
    // the feet
    for (const [x, w] of [[-12, 7.6], [12, 7.6], [0, 4.5]]) {
      rr(c, x - w / 2, 10.6, w, 5.6, 0.7);
      paint(c, M.pale);
    }
    rr(c, -1.0, 9.2, 2.0, 7.0, 0.25);
    paint(c, M.white);
    // the shoulders and upper deck (turret frame)
    c.save();
    c.rotate(p.turret);
    rr(c, -30.5, -7.2, 61.0, 17.2, 2.2);
    paint(c, M.dark);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 8.0, -9.8, sx * 27.0, -9.8, sx * 28.5, 9.5, sx * 8.0, 9.5]);
      paint(c, M.pale);
      poly(c, [sx * 30.0, 2.6, sx * 33.2, 4.2, sx * 32.6, 11.4, sx * 30.0, 11.8]);
      paint(c, T.accent);
      MOUNTAIN_PODS.forEach(([x, hw, y0, y1, red, leftW, rightW], i) => {
        const wIdx = sx < 0 ? leftW : rightW;
        const isStandalone = i === 0 || i === 3;
        const wRot = isStandalone ? p.weaponRotations?.get(wIdx) : null;
        const localYaw = wRot != null ? wRot - p.turret : 0;
        const pivotY = 2.25;
        const matchesPod = p.fireWeapon != null
          ? p.fireWeapon === wIdx
          : (p.fireAge < Infinity && (p.fireIndex % 8) === (2 * i + (sx > 0 ? 1 : 0)));
        const kick = matchesPod ? recoil(p.fireAge, 0.7) * 2.2 : 0;
        c.save();
        c.translate(sx * x, pivotY);
        if (localYaw) c.rotate(localYaw);
        c.translate(0, kick);
        const relY0 = y0 - pivotY;
        const relY1 = y1 - pivotY;
        // protruding heavy gun barrel
        rr(c, -hw * 0.42, relY0 - 1.2, hw * 0.84, -relY0 + 3.0, 0.35);
        paint(c, M.steel);
        rr(c, -hw * 0.56, relY0 - 1.6, hw * 1.12, 2.8, 0.35);
        paint(c, red ? T.accent : M.dark);
        // armored breech housing
        rr(c, -hw, relY0 + 5.2, hw * 2, relY1 - (relY0 + 5.2), 0.6);
        paint(c, red ? T.accent : M.mid);
        rr(c, -hw * 0.58, relY0 + 8.0, hw * 1.16, 4.2, 0.25);
        paint(c, M.white, null);
        rr(c, -hw, relY1 - 3.2, hw * 2, 2.6, 0.3);
        paint(c, red ? M.white : T.accent, null);
        if (matchesPod) flash(c, 0, relY0 - 2.0, 3.0, '#ffb347', p.fireAge, 0.18, p.fireIndex + i * sx);
        c.restore();
      });
    }
    // the head and the core
    poly(c, [0, -16.8, 3.2, -15.2, 6.8, -11.4, 7.2, -4.4, 3.8, -1.0, -3.8, -1.0, -7.2, -4.4, -6.8, -11.4, -3.2, -15.2]);
    paint(c, M.white);
    rr(c, -0.8, -14.8, 1.6, 3.2, 0.2);
    paint(c, M.white, M.line, 0.8);
    poly(c, [-2.6, -8.8, 2.6, -8.8, 2.2, -2.2, -2.2, -2.2]);
    paint(c, M.mid, null);
    poly(c, [0, 2.0, 3.2, 3.7, 3.2, 7.3, 0, 9.0, -3.2, 7.3, -3.2, 3.7]);
    paint(c, M.darker);
    c.beginPath();
    c.moveTo(0, 2.4);
    [[2.9, 3.9], [2.9, 7.1], [0, 8.6], [-2.9, 7.1], [-2.9, 3.9]].forEach(([x, y]) => c.lineTo(x, y));
    c.closePath();
    c.lineWidth = 0.35;
    c.strokeStyle = GLOW.mountain;
    c.stroke();
    glow(c, 0, 5.5, 2.6, GLOW.mountain, 0.5 + 0.2 * Math.sin(p.t * 3));
    circle(c, 0, 5.5, 0.95);
    paint(c, T.accent);
    c.restore();
  }

  // Larva: a Sandworm's young at 0.52 scale (matching models/worm.js).
  function larva(c, p) {
    const S = 0.52;
    const prevLW = LW;
    c.scale(S, S);
    LW = prevLW / S;
    try {
      sandworm(c, p);
    } finally {
      LW = prevLW;
    }
  }

  // Spider Mine: a red drum on four splayed legs, each foot white with an
  // orange lamp, a slot across the drum's top; it lights as it goes off.
  function spider_mine(c, p) {
    const T = p.team;
    const stride = Math.min(1, p.speed / 4) * 0.25;
    const ph = p.walk * Math.PI * 2 / 2;
    for (const [sx, sy] of [[-1, -1], [1, -1], [-1, 1], [1, 1]]) {
      const off = Math.sin(ph + (sx * sy > 0 ? 0 : Math.PI)) * stride;
      c.save();
      c.translate(sx * 1.45, sy * 1.45 + off);
      c.rotate(Math.atan2(sx, -sy));
      rr(c, -0.12, 0.1, 0.24, 0.9, 0.05);
      paint(c, M.dark);
      rr(c, -0.42, -0.75, 0.84, 1.0, 0.2);
      paint(c, M.white);
      rr(c, -0.22, -0.15, 0.44, 0.3, 0.05);
      paint(c, M.caution, null);
      c.restore();
    }
    circle(c, 0, 0, 0.92);
    paint(c, T.accent);
    circle(c, 0, 0.05, 0.55);
    paint(c, T.deep, null);
    rr(c, -0.12, -0.9, 0.24, 1.5, 0.05);
    paint(c, M.darker, null);
    glow(c, 0, -0.1, 0.6, GLOW.spider_mine, 0.4 + (p.strike >= 0 ? 0.6 : 0));
  }

  // Sentry Missile, in flight: a long dark missile with an orange nose and
  // band, its engine at the tail burning; it is drawn along its flight.
  function sentry_missile(c, p) {
    const T = p.team;
    glow(c, 0, 7.6, 2.0, GLOW.sentry_missile, 0.9);
    rr(c, -0.7, 3.4, 1.4, 3.0, 0.2);
    paint(c, M.dark);
    poly(c, [-0.2, 3.9, 0.2, 3.9, 0, 5.9]);
    paint(c, GLOW.sentry_missile, null);
    rr(c, -0.55, 6.5, 1.1, 0.8, 0.1);
    paint(c, M.darker);
    rr(c, -0.45, 1.6, 0.9, 1.6, 0.1);
    paint(c, '#e8894a');
    rr(c, -0.62, -6.1, 1.24, 7.6, 0.3);
    paint(c, M.mid);
    rr(c, -0.12, -6.0, 0.24, 7.4, 0.05);
    paint(c, M.white, null);
    poly(c, [0, -7.6, 0.6, -7.0, 0.62, -6.0, -0.62, -6.0, -0.6, -7.0]);
    paint(c, T.accent);
    poly(c, [0, -7.6, 0.2, -7.3, 0.2, -6.0, -0.2, -6.0, -0.2, -7.3]);
    paint(c, M.white, null);
  }

  function shortBadge(label) {
    if (!label) return '';
    const words = String(label).split(/[\s_-]+/).filter(Boolean);
    if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
    return String(label).slice(0, 2).toUpperCase();
  }

  // A unit the page has no sprite for: geometric armored hull, directional
  // prow, and upright label badge scaled to its collision radius.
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
      // the badge stays upright whichever way the unit faces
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

  const UNITS = { marksman, arclight, rhino, crawler, sledgehammer, wasp, phoenix, fang, hound, void_eye, vortex, mustang, steel_ball, stormcaller, hacker, fire_badger, sabertooth, tarantula, phantom_ray, wraith, scorpion, typhoon, farseer, centurion, fortress, vulcan, melting_point, overlord, war_factory, sandworm, raiden, abyss, mountain, larva, spider_mine, sentry_missile };

  function drawUnit(c, kind, p, radius, level = 1) {
    const draw = UNITS[kind];
    const previous = M;
    const prevLW = LW;
    const sz = SIZE[kind];
    const span = sz ? Math.min(sz[0], sz[1]) : Math.max(3, (Number(radius) || 4) * 2);
    LW = strokeWidthFor(span);
    M = ARMOUR_BY_LEVEL[Math.min(level, 4) - 1] || BASE_MATERIALS;
    c.save();
    c.lineJoin = 'round';
    try {
      if (draw) draw(c, p);
      else generic(c, p, radius, kind);
    } finally {
      c.restore();
      M = previous;
      LW = prevLW;
    }
  }

  // -------------------------------------------------------------- buildings
  // The Energy Tower: a round base around a glowing core, four pods at its
  // diagonals and a ring turning above them.
  // A tower's outer ring, which is its life: the lit arc runs clockwise from
  // its front and shortens as the tower loses life, over a dim whole ring.
  function lifeRing(c, T, life) {
    circle(c, 0, 0, 9.7);
    c.lineWidth = 0.55;
    c.strokeStyle = `rgba(${T.rgb},0.22)`;
    c.stroke();
    const left = Math.max(0, Math.min(1, life));
    if (left <= 0) return;
    c.beginPath();
    c.arc(0, 0, 9.7, -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * left);
    c.lineWidth = 0.55;
    c.strokeStyle = T.accent;
    c.stroke();
  }

  function energyTower(c, p) {
    const T = p.team;
    circle(c, 0, 0, 10.6);
    paint(c, M.darker);
    lifeRing(c, T, p.life);
    for (let i = 0; i < 12; i++) {
      const a = i * Math.PI / 6;
      line(c, Math.sin(a) * 3.2, -Math.cos(a) * 3.2, Math.sin(a) * 8.6, -Math.cos(a) * 8.6, M.steel, 0.35);
    }
    for (let i = 0; i < 4; i++) {
      const a = Math.PI / 4 + i * Math.PI / 2;
      const x = Math.sin(a) * 6.4, y = -Math.cos(a) * 6.4;
      circle(c, x, y, 2.6);
      paint(c, M.mid);
      circle(c, x, y, 1.7);
      paint(c, M.pale, M.line, 0.6);
      circle(c, x, y, 0.8);
      paint(c, T.deep, null);
    }
    c.save();
    c.rotate(p.t * 0.4);
    for (let i = 0; i < 6; i++) {
      c.beginPath();
      c.arc(0, 0, 4.6, i * Math.PI / 3 + 0.15, (i + 1) * Math.PI / 3 - 0.15);
      c.lineWidth = 0.9;
      c.strokeStyle = M.white;
      c.stroke();
    }
    c.restore();
    circle(c, 0, 0, 2.8);
    paint(c, M.white);
    const pulse = 0.7 + 0.3 * Math.sin(p.t * 2.2);
    circle(c, 0, 0, 2.0);
    paint(c, '#2fe3ff', null);
    glow(c, 0, 0, 6.5 * pulse, '#53ecff', 0.8 * p.life + 0.1);
    flash(c, 0, 0, 3.4, '#8ff4ff', p.fireAge, 0.2, p.fireIndex);
  }

  // The Research Center, drawn for what it does rather than after its model:
  // on the Energy Tower's round base, a hexagonal laboratory floor holding an
  // atom, three orbits turning slowly around a crystal nucleus, each carrying
  // a bright electron.
  function researchCenter(c, p) {
    const T = p.team;
    circle(c, 0, 0, 10.6);
    paint(c, M.darker);
    lifeRing(c, T, p.life);
    const hex = (r) => {
      const pts = [];
      for (let i = 0; i < 6; i++) {
        const a = (i * Math.PI) / 3;
        pts.push(Math.cos(a) * r, Math.sin(a) * r);
      }
      return pts;
    };
    poly(c, hex(8.5));
    paint(c, M.dark, M.line, 1.2);
    poly(c, hex(7.4));
    paint(c, null, M.steel, 1.2);
    for (let i = 0; i < 6; i++) {
      const a = (i * Math.PI) / 3;
      circle(c, Math.cos(a) * 7.95, Math.sin(a) * 7.95, 0.4);
      paint(c, M.pale, null);
    }
    // an orbit is an ellipse turned about the nucleus, drawn as a polyline
    const orbit = (k, phase) => {
      const tilt = p.t * 0.25 + (k * Math.PI) / 3;
      const point = (u) => {
        const x = Math.cos(u) * 6.1;
        const y = Math.sin(u) * 2.2;
        return [x * Math.cos(tilt) - y * Math.sin(tilt), x * Math.sin(tilt) + y * Math.cos(tilt)];
      };
      c.beginPath();
      for (let i = 0; i <= 48; i++) {
        const [x, y] = point((i / 48) * Math.PI * 2);
        if (i === 0) c.moveTo(x, y); else c.lineTo(x, y);
      }
      return point(phase);
    };
    const electrons = [];
    for (let k = 0; k < 3; k++) {
      const at = orbit(k, p.t * 1.6 + k * 2.1);
      c.lineWidth = 0.7;
      c.strokeStyle = M.line;
      c.stroke();
      c.lineWidth = 0.32;
      c.strokeStyle = T.light;
      c.stroke();
      electrons.push(at);
    }
    for (const [x, y] of electrons) {
      glow(c, x, y, 1.6, `rgba(${T.rgb},1)`, 0.9);
      circle(c, x, y, 0.5);
      paint(c, '#ffffff', M.line, 0.6);
    }
    const gleam = 0.6 + 0.4 * Math.sin(p.t * 1.7);
    glow(c, 0, 0, 4.0, `rgba(${T.rgb},1)`, gleam * 0.7 * p.life + 0.1);
    poly(c, [0, -1.9, 1.5, 0, 0, 1.9, -1.5, 0]);
    paint(c, T.accent);
    poly(c, [0, -1.9, 1.5, 0, 0, 0]);
    paint(c, T.light, null);
  }

  // Anti-Armor Turret: four splayed legs, sandbags and one heavy cannon.
  function antiArmorTurret(c, p) {
    const T = p.team;
    for (let i = 0; i < 4; i++) {
      const a = Math.PI / 4 + i * Math.PI / 2;
      c.save();
      c.rotate(a);
      rr(c, -1.1, -10.2, 2.2, 7.6, 0.6);
      paint(c, M.dark);
      rr(c, -1.7, -11.2, 3.4, 2.2, 0.6);
      paint(c, M.steel);
      rr(c, -0.5, -9.0, 1.0, 2.4, 0.2);
      paint(c, M.caution, null);
      c.restore();
    }
    // sandbags behind the gun
    for (let i = 0; i < 12; i++) {
      const a = (100 + i * 14.5) * Math.PI / 180;
      const x = Math.sin(a) * 8.8, y = -Math.cos(a) * 8.8;
      c.save();
      c.translate(x, y);
      c.rotate(a);
      rr(c, -1.3, -0.7, 2.6, 1.4, 0.6);
      paint(c, M.sand, M.line, 0.6);
      c.restore();
    }
    circle(c, 0, 0, 5.0);
    paint(c, M.mid);
    c.save();
    c.rotate(p.turret);
    const kick = recoil(p.fireAge, 0.8);
    rr(c, -1.1, -13.0 + kick * 2.2, 2.2, 10.4, 0.5);
    paint(c, M.pale);
    for (const y of [-11.2, -8.4]) { rr(c, -1.25, y + kick * 2.2, 2.5, 0.7, 0.2); paint(c, M.dark, null); }
    rr(c, -1.6, -14.2 + kick * 2.2, 3.2, 1.8, 0.4);
    paint(c, M.darker);
    rr(c, -3.6, -3.4, 7.2, 8.0, 1.0);
    paint(c, M.white);
    rr(c, -2.4, -2.4, 4.8, 3.4, 0.6);
    paint(c, M.dark, null);
    for (const sx of [-1, 1]) {
      rr(c, sx * 3.0 - 0.6, -1.0, 1.2, 4.6, 0.3);
      paint(c, M.caution, null);
    }
    rr(c, -2.6, 2.4, 5.2, 1.4, 0.3);
    paint(c, T.accent, null);
    flash(c, 0, -15.2 + kick * 2.2, 3.4, '#ffb347', p.fireAge, 0.22, p.fireIndex);
    c.restore();
  }

  // Rapid-Fire Turret: a light mount with twin barrels firing in turn, fed
  // from two drums.
  function rapidFireTurret(c, p) {
    const T = p.team;
    for (let i = 0; i < 4; i++) {
      c.save();
      c.rotate(Math.PI / 4 + i * Math.PI / 2);
      rr(c, -0.8, -6.6, 1.6, 4.0, 0.4);
      paint(c, M.dark);
      rr(c, -1.3, -7.2, 2.6, 1.4, 0.5);
      paint(c, M.steel);
      c.restore();
    }
    circle(c, 0, 0, 4.2);
    paint(c, M.mid);
    c.save();
    c.rotate(p.turret);
    for (const sx of [-1, 1]) {
      rr(c, sx * 3.0 - (sx > 0 ? 0 : 2.6), -0.6, 2.6, 2.8, 0.6);
      paint(c, M.dark);
      for (let i = 0; i < 4; i++) {
        rr(c, sx * 3.0 - (sx > 0 ? 0 : 2.6) + 0.3 + i * 0.55, -0.3, 0.35, 2.2, 0.15);
        paint(c, M.caution, null);
      }
    }
    for (const [i, sx] of [[0, -1], [1, 1]]) {
      const mine = (p.fireIndex % 2) === i;
      const kick = mine ? recoil(p.fireAge, 0.12) : 0;
      rr(c, sx * 0.95 - 0.4, -11.0 + kick * 1.2, 0.8, 9.2, 0.3);
      paint(c, M.pale);
      rr(c, sx * 0.95 - 0.55, -11.6 + kick * 1.2, 1.1, 1.0, 0.3);
      paint(c, M.darker);
      if (mine) flash(c, sx * 0.95, -12.2, 1.8, '#ffd36b', p.fireAge, 0.1, p.fireIndex);
    }
    rr(c, -2.6, -2.4, 5.2, 6.0, 0.9);
    paint(c, M.white);
    rr(c, -1.6, -1.6, 3.2, 2.2, 0.4);
    paint(c, M.dark, null);
    rr(c, -2.2, 2.2, 4.4, 1.0, 0.3);
    paint(c, T.accent, null);
    c.restore();
  }

  // Missile Interceptor: a pod landed on four splayed legs, white plates
  // round a domed top, and a gatling in the team's colour that turns to the
  // missile it shoots down.
  function interceptor(c, p) {
    const T = p.team;
    for (const [x, y, a] of [[-2.7, -2.6, -0.8], [2.7, -2.6, 0.8], [-3.5, 0.9, -1.9], [3.5, 0.9, 1.9], [0, 3.3, Math.PI]]) {
      c.save();
      c.translate(x, y);
      c.rotate(a);
      rr(c, -0.55, -0.7, 1.1, 1.4, 0.2);
      paint(c, M.dark);
      rr(c, -0.35, 0.6, 0.7, 1.6, 0.1);
      paint(c, M.steel);
      c.restore();
    }
    rr(c, -2.6, -1.2, 1.4, 2.6, 0.3);
    paint(c, M.white);
    rr(c, 1.4, -0.5, 1.4, 1.2, 0.3);
    paint(c, M.white);
    for (const [x, y] of [[-1.6, -1.6], [1.6, -1.6], [-1.6, 1.7], [1.6, 1.7]]) {
      circle(c, x, y, 0.35);
      paint(c, M.mid);
    }
    c.save();
    c.translate(0, 0.4);
    c.rotate(p.turret);
    const spin = p.fireAge < 0.3 ? p.t * 40 : 0;
    rr(c, -0.45, -6.4, 0.9, 4.0, 0.15);
    paint(c, M.darker);
    for (let i = 0; i < 3; i++) {
      const x = Math.sin(spin + (i * 2 * Math.PI) / 3) * 0.25;
      line(c, x, -6.3, x, -2.6, M.steel, 0.1);
    }
    poly(c, [-0.55, -2.9, 0.55, -2.9, 0.75, -1.3, -0.75, -1.3]);
    paint(c, T.accent);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 0.55, -2.4, sx * 0.95, -2.6, sx * 0.9, -2.0]);
      paint(c, M.white);
    }
    circle(c, 0, 0, 1.45);
    paint(c, M.white);
    circle(c, 0, 0, 0.6);
    paint(c, M.pale, null);
    flash(c, 0, -6.7, 1.2, '#ffcf70', p.fireAge, 0.08, p.fireIndex);
    c.restore();
  }

  // One block of a Defensive Wall, its capped front toward the enemy.
  function wallBlock(c, p) {
    const T = p.team;
    poly(c, [-4.4, -4.8, 4.4, -4.8, 4.9, -4.2, 4.9, 4.4, 4.2, 4.9, -4.2, 4.9, -4.9, 4.4, -4.9, -4.2]);
    paint(c, M.dark);
    for (const sx of [-1, 1]) {
      poly(c, [sx * 0.9, -3.2, sx * 3.9, -3.2, sx * 3.6, 3.9, sx * 1.1, 3.9]);
      paint(c, T.accent, M.line, 0.6);
      poly(c, [sx * 0.9, -3.2, sx * 1.6, -3.2, sx * 1.8, 3.9, sx * 1.1, 3.9]);
      paint(c, T.deep, null);
      rr(c, sx * 4.0 - (sx > 0 ? 3.2 : 0), -4.5, 3.2, 1.1, 0.2);
      paint(c, M.gold, M.line, 0.5);
    }
    rr(c, -0.6, -3.0, 1.2, 6.6, 0.2);
    paint(c, M.darker, null);
    line(c, -0.2, -2.6, -0.2, 2.0, M.pale, 0.12);
    line(c, 0.2, -2.6, 0.2, 2.0, M.pale, 0.12);
    if (p.life < 0.6) {
      c.save();
      c.globalAlpha = Math.min(1, (0.6 - p.life) * 3);
      line(c, -3.0, -1.4, -1.6, 0.4, M.black, 0.25);
      line(c, -1.6, 0.4, -2.2, 2.0, M.black, 0.2);
      line(c, 2.4, -1.0, 1.4, 1.4, M.black, 0.22);
      c.restore();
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

  const BUILDINGS = {
    energy_tower: energyTower,
    research_center: researchCenter,
    anti_armor_turret: antiArmorTurret,
    rapid_fire_turret: rapidFireTurret,
    defensive_wall: wallBlock,
    interceptor,
  };

  function drawBuilding(c, kind, p, width, depth) {
    const draw = BUILDINGS[kind];
    const prevLW = LW;
    const sz = SIZE[kind];
    const span = sz ? Math.min(sz[0], sz[1]) : Math.max(4, Math.min(Number(width) || 10, Number(depth) || 10));
    LW = strokeWidthFor(span);
    c.save();
    c.lineJoin = 'round';
    try {
      if (draw) draw(c, p);
      else genericBuilding(c, p, width, depth, kind);
    } finally {
      c.restore();
      LW = prevLW;
    }
  }

  // The generator at the centre of a deployed shield.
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

  return {
    TEAMS, GLOW, SIZE, weaponMuzzles, setScale, pose, drawUnit, drawBuilding, shieldGenerator,
    materials, sandwormFrame, centurionState,
    glow, flash, ease,
  };
})();
