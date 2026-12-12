// Plays the timeline embedded or streamed into this page.
//
// Combat is drawn from one moment, `tau`, measured in recorded ticks: an
// object's place is read off its tracks between the two ticks around it, and
// every flash, recoil, swing and explosion is a function of how long ago the
// recorded event that causes it happened. Committed commander-skill overlays
// also use the layout and configuration; their forecasts are presentation.
// Nothing accumulates between frames,
// so the page plays at any speed, backwards when scrubbed, and seeks anywhere
// at once.
// The presentation playhead, `cursor`, can continue past the last tick to
// draw settlement flights while the recorded battle stays frozen.

'use strict';

(() => {
  const embedded = JSON.parse(document.getElementById('timeline').textContent);
  const rosterAssets=JSON.parse(document.getElementById('roster-assets').textContent);
  const arsenalAssets=JSON.parse(document.getElementById('arsenal-assets').textContent);
  const towerAssets=JSON.parse(document.getElementById('tower-assets').textContent);
  const isLive = Boolean(embedded && !Array.isArray(embedded) && embedded.live);
  const liveMeta = isLive ? embedded.rounds : null;
  const rounds = isLive
    ? liveMeta.map((_, i) => (i === 0 ? embedded.initial : null))
    : Array.isArray(embedded)
      ? embedded
      : [embedded];
  const isMultiRound = Array.isArray(embedded) || (isLive && rounds.length > 1);
  let roundIndex = 0;
  let desiredRound = 0;
  let resumeAfterLoad = false;
  let data = rounds[0];
  let TPS = data.ticks_per_second;
  let LAST = data.ticks;
  let settlement = ScoreSettlement.prepare(data);
  let END = LAST + Math.ceil(settlement.duration * TPS);
  const TEAMS = Sprites.TEAMS;
  // The game's English names, as docs/terminology/ lists them.
  const NAMES = {
    marksman: 'Marksman', arclight: 'Arclight', rhino: 'Rhino', crawler: 'Crawler',
    sledgehammer: 'Sledgehammer', wasp: 'Wasp', phoenix: 'Phoenix', fang: 'Fang',
    hound: 'Hound',
    void_eye: 'Void Eye',
    vortex: 'Vortex',
    mustang: 'Mustang',
    steel_ball: 'Steel Ball',
    stormcaller: 'Stormcaller',
    hacker: 'Hacker',
    fire_badger: 'Fire Badger',
    sabertooth: 'Sabertooth',
    tarantula: 'Tarantula',
    phantom_ray: 'Phantom Ray',
    wraith: 'Wraith',
    scorpion: 'Scorpion',
    typhoon: 'Typhoon',
    farseer: 'Farseer',
    centurion: 'Centurion',
    fortress: 'Fortress',
    vulcan: 'Vulcan',
    melting_point: 'Melting Point',
    overlord: 'Overlord',
    war_factory: 'War Factory',
    sandworm: 'Sandworm',
    raiden: 'Raiden',
    abyss: 'Abyss',
    mountain: 'Mountain',
    larva: 'Larva',
    spider_mine: 'Spider Mine',
    sentry_missile: 'Sentry Missile',
    energy_tower: 'Energy Tower',
    research_center: 'Research Center', anti_armor_turret: 'Anti-Armor Cannon',
    rapid_fire_turret: 'Rapid-Fire Cannon', defensive_wall: 'Defensive Wall',
    interceptor: 'Missile Interceptor',
  };
  const MOTION = ['idle', 'moving', 'attacking', 'stopped', 'transitioning'];
  // A melee strike's swing: how long before the blow it starts, and how long
  // it lasts, in seconds. A Rhino's FiringAL and FiringAR last 0.72 s and
  // land their blow 0.39 of the way through, as the game's poses show.
  const SWING = { rhino: [0.28, 0.72], crawler: [0.2, 0.5], sandworm: [1.0, 2.17], larva: [1.0, 2.0] };
  // A spin that strikes all about its unit, as a Rhino's Whirlwind does: the
  // skill slot that strikes it, how long before the blow it starts and how
  // long it lasts, in seconds. A Rhino spins with TechAttack, 1.7 s; its
  // Whirlwind enters its attack 13 ticks before the blow lands, 0.65 s, half
  // way through its turn.
  const SPINS = { rhino: { slot: 1, windup: 0.65, length: 1.7, clip: 'Rhinoceros_FiringA_03' } };
  // How the game animates a unit's attack, read off its recorded poses: the
  // clip a shot or blow plays in, its length in seconds as played, and for a
  // melee unit the side each clip strikes with. A recording that holds poses
  // drives these from the clip itself; one that does not, from its events.
  let CLIPS = data.clips || [];
  const SANDWORM_ACTIONS = {
    burrow: 'Down',
    emerge: 'Up',
    underground: 'DownIdle',
    strikes: { ground_near: 0, ground_far: 1, air_near: 2, air_far: 3 },
    attackMaxDistance: 50,
    biteScale: 1,
    biteGlow: 4.5,
    wakeStep: 4.2,
    wakeScale: 1,
  };
  const ACTIONS = {
    marksman: { fire: 'Longbow_FiringA', fireLength: 1.067, charge: 'Longbow_PreAttack', chargeLength: 0.5 },
    arclight: { charge: 'attack2', chargeLength: 0.7 },
    rhino: { strikes: { Rhinoceros_FiringAL: 0, Rhinoceros_FiringAR: 1 }, standing: ['Rhinoceros_Walk'] },
    sandworm: SANDWORM_ACTIONS,
    larva: { ...SANDWORM_ACTIONS, biteScale: 0.55, biteGlow: 2.5, wakeStep: 2.4, wakeScale: 0.52 },
  };
  // How long a stance takes to change, in ticks: a Rhino raising its
  // chainsaws ahead of it to walk, or lowering them to its sides to fight.
  const STANCE_TICKS = 5;
  const DEFAULT_SWING = [0.25, 0.6];
  let LONGEST_EFFECT = 3 * TPS;

  // ------------------------------------------------------------ the tracks
  function decode(steps, n, scale = 1) {
    const out = new Float64Array(n);
    let i = 0;
    let value = 0;
    for (const step of steps) {
      if (typeof step === 'string') {
        const run = Number(step);
        for (let j = 0; j < run && i < n; j++) out[i++] = value * scale;
      } else {
        value += step;
        if (i < n) out[i++] = value * scale;
      }
    }
    while (i < n) out[i++] = value * scale;
    return out;
  }
  // A unit's stance tick by tick, 0 standing to 1 planted, averaged over the
  // ticks a change takes so that it eases from one to the other: from its
  // recorded clip when the recording holds poses, else from whether it moves.
  function stances(u) {
    const action = ACTIONS[u.kind];
    if (!action || !action.standing) return null;
    const planted = new Float64Array(u.n);
    for (let i = 0; i < u.n; i++) {
      const clip = u.PC && u.PC[i] >= 0 ? CLIPS[u.PC[i]] : null;
      planted[i] = clip ? (action.standing.includes(clip) ? 0 : 1) : (u.Mo[i] === 1 ? 0 : 1);
    }
    const eased = new Float64Array(u.n);
    let sum = 0;
    for (let i = 0; i < u.n; i++) {
      sum += planted[i] - (i >= STANCE_TICKS ? planted[i - STANCE_TICKS] : 0);
      eased[i] = sum / Math.min(i + 1, STANCE_TICKS);
    }
    return eased;
  }
  // Classifies a burrower's `transitioning` (`Mo === 4`) runs into burrow and
  // emerge intervals. Ignores 1-tick idle-to-attack `transitioning` no-ops
  // that stay visible on the surface and turn directly into `attacking`.
  function undergroundState(u, tau, s) {
    if (!u.underground) return { burrow: -1, emerge: -1, underground: 0 };
    for (const tr of u.underground) {
      if (tau >= tr.from && tau < tr.to) {
        const phase = Math.max(0, Math.min(1, (tau - tr.from) / tr.duration));
        return tr.kind === 'burrow'
          ? { burrow: phase, emerge: -1, underground: 0 }
          : { burrow: -1, emerge: phase, underground: 0 };
      }
    }
    return { burrow: -1, emerge: -1, underground: s.visibility === 3 ? 1 : 0 };
  }
  function tracks() {
    const byRef = new Map();
    const ref = (name) => (name ? byRef.get(name) : undefined);

    const units = data.units.map((u) => {
      const n = u.to - u.from + 1;
      const o = {
        what: 'unit', id: u.id, unit_type: u.unit_type, team: u.team, kind: u.kind, air: u.air, formation: u.formation,
        level: u.level, radius: u.radius / 100, maxLife: u.max_life, from: u.from, to: u.to, n,
        X: decode(u.x, n, 0.01), Y: decode(u.y, n, 0.01), Z: decode(u.z, n, 0.01),
        B: decode(u.body, n), R: u.turret ? decode(u.turret, n) : null,
        L: decode(u.life, n), S: u.shield ? decode(u.shield, n) : null,
        Mo: decode(u.motion, n), A: decode(u.aim, n),
        V: u.visibility ? decode(u.visibility, n) : null,
        PC: u.pose ? decode(u.pose.clip, n) : null, PT: u.pose ? decode(u.pose.time, n, 0.001) : null,
        fires: [], strikes: [], strikeMeta: [], spins: [], hits: [], death: null, spawn: null,
      };
      o.D = new Float64Array(n);
      for (let i = 1; i < n; i++) o.D[i] = o.D[i - 1] + Math.hypot(o.X[i] - o.X[i - 1], o.Z[i] - o.Z[i - 1]);
      o.stance = stances(o);
      o.underground = u.underground ? u.underground.transitions : null;
      byRef.set(`u${u.id}`, o);
      return o;
    });
    const buildings = data.buildings.map((b) => {
      const n = b.to - b.from + 1;
      const o = {
        what: 'building', id: b.id, team: b.team, kind: b.kind, group: b.group,
        x: b.x / 100, z: b.z / 100, width: b.width / 100, depth: b.depth / 100,
        maxLife: b.max_life, from: b.from, to: b.to, n, L: decode(b.life, n),
        fires: [], aims: [], hits: [], fall: null,
        rest: b.team === 0 ? 0 : 1800,
      };
      byRef.set(`b${b.id}`, o);
      return o;
    });
    const projectiles = new Map();
    for (const p of data.projectiles) {
      const n = p.to - p.from + 1;
      const o = {
        what: 'projectile', id: p.id, team: p.team, owner: p.owner, target: p.target, kind: p.kind,
        from: p.from, to: p.to, n,
        X: decode(p.x, n, 0.01), Y: decode(p.y, n, 0.01), Z: decode(p.z, n, 0.01), gone: null, by: null,
      };
      projectiles.set(p.id, o);
      byRef.set(`p${p.id}`, o);
    }
    const shields = data.shields.map((s) => {
      const n = s.to - s.from + 1;
      const o = {
        what: 'shield', id: s.id, team: s.team, source: s.source, owner: s.owner, from: s.from, to: s.to, n,
        X: decode(s.x, n, 0.01), Z: decode(s.z, n, 0.01), Rad: decode(s.radius, n, 0.01),
        E: decode(s.energy, n), Emax: decode(s.max_energy, n), Act: decode(s.active, n),
        down: null,
      };
      byRef.set(`s${s.id}`, o);
      return o;
    });

    // ------------------------------------------------------------- the cues
    const cues = structuredClone(data.cues);
    const decals = [];
    const rings = new Set();
    const fallen = new Map();
    for (let i = 0; i < cues.length; i++) {
      const c = cues[i];
      c.seed = i;
      switch (c.k) {
        case 'spawn': {
          const unit=ref(`u${c.u}`);
          if (unit && unit.spawn === null) unit.spawn=c.t;
          break;
        }
        case 'fire': {
          const owner = ref(c.by);
          const projectile = projectiles.get(c.p);
          if (owner) {
            owner.fires.push(c.t);
            (owner.fireSlots ??= []).push(c.slot);
          }
          if (projectile) {
            projectile.by = owner || null;
            projectile.splash = (c.splash || 0) / 100;
            projectile.mounts = Sprites.weaponMuzzles(owner?.kind, c.slot, c.weapon);
            projectile.fired = c.t;
          }
          if (owner && owner.what === 'building' && projectile) {
            const dx = projectile.X[0] - owner.x;
            const dz = projectile.Z[0] - owner.z;
            if (dx * dx + dz * dz > 0.01) owner.aims.push([c.t, (Math.atan2(dx, dz) * 1800) / Math.PI]);
          }
          break;
        }
        case 'hit': {
          const target = ref(c.at);
          if (target && target.hits) target.hits.push(c.t);
          const by = ref(c.by);
          const spin = by && by.what === 'unit' && c.p === undefined && SPINS[by.kind];
          if (spin && spin.slot === c.slot) {
            // a spin's blows land on one tick, and it whirls once about its unit
            c.spin = true;
            if (by.spins[by.spins.length - 1] !== c.t) {
              by.spins.push(c.t);
              c.whirl = true;
            }
          } else if (by && by.what === 'unit' && c.p === undefined) {
            const maxReach = ACTIONS[by.kind]?.attackMaxDistance;
            let meta = null;
            let bi = 0;
            if (maxReach && target) {
              bi = Math.max(0, Math.min(by.n - 1, c.t - by.from));
              let tx, tz;
              if (target.what === 'unit') {
                const ti = Math.max(0, Math.min(target.n - 1, c.t - target.from));
                tx = target.X[ti]; tz = target.Z[ti];
              } else if (target.what === 'building') {
                tx = target.x; tz = target.z;
              } else if (target.what === 'shield') {
                const si = Math.max(0, Math.min(target.n - 1, c.t - target.from));
                tx = target.X[si]; tz = target.Z[si];
              }
              if (tx !== undefined) {
                const dist = Math.hypot(tx - by.X[bi], tz - by.Z[bi]);
                meta = {
                  reach: Math.max(0, Math.min(1, dist / maxReach)),
                  air: target.what === 'unit' && Boolean(target.air),
                };
              }
            }
            if (by.strikes[by.strikes.length - 1] !== c.t) {
              by.strikes.push(c.t);
              if (maxReach) by.strikeMeta.push(meta || { reach: 0.4, air: false });
            } else if (meta && maxReach) {
              const aimed = (target.what === 'unit' && by.A[bi] === target.id)
                || (target.what === 'building' && by.A[bi] === -target.id);
              if (aimed) by.strikeMeta[by.strikeMeta.length - 1] = meta;
            }
          }
          // a blow that splashes rings its splash once, however many it hits
          if (c.splash && !rings.has(`${c.by}@${c.t}`)) {
            rings.add(`${c.by}@${c.t}`);
            c.ring = c.splash / 100;
          }
          break;
        }
        case 'gone': {
          const projectile = projectiles.get(c.p);
          if (projectile) { projectile.gone = c; c.by = projectile.by; c.splash = projectile.splash; }
          break;
        }
        case 'die': {
          const unit = ref(`u${c.u}`);
          if (unit) { unit.death = c; c.unit = unit; }
          decals.push(c);
          break;
        }
        case 'fall': {
          const building = ref(`b${c.b}`);
          if (building) { building.fall = c; c.building = building; fallen.set(c.b, c); }
          decals.push(c);
          break;
        }
        case 'shield_down': {
          const shield = ref(`s${c.s}`);
          if (shield) shield.down = c;
          break;
        }
        default:
      }
    }

    const terrains = data.terrains.map((t) => ({
      id: t.id, frames: t.frames.map(TerrainEffects.prepare),
    }));
    const deployments = data.deployments.map(SkillPreview.prepare);
    SkillPreview.bindPaths(deployments,units);
    return { byRef, units, buildings, projectiles, shields, terrains, deployments, cues, decals, fallen };
  }
  let { byRef, units, buildings, projectiles, shields, terrains, deployments, cues, decals, fallen } = tracks();
  let leadIn = LeadIn.prepare(data, units);
  let START = leadIn.start;
  const ref = (name) => (name ? byRef.get(name) : undefined);

  // ------------------------------------------------------------- sampling
  // The slot of tick `tau` in an object's tracks and how far past it.
  function slot(o, tau) {
    if (tau < o.from || tau >= o.to + 1) return null;
    const k = Math.floor(tau);
    return [k - o.from, tau - k];
  }
  const lerp = (A, i, f, n) => (i + 1 < n ? A[i] + (A[i + 1] - A[i]) * f : A[i]);
  function angle(A, i, f, n) {
    const a = A[i];
    if (i + 1 >= n) return a;
    const d = ((((A[i + 1] - a) % 3600) + 5400) % 3600) - 1800;
    return a + d * f;
  }
  const rad = (tenths) => (tenths * Math.PI) / 1800;
  function blendAngle(a, b, f) {
    const d = ((((b - a) % 3600) + 5400) % 3600) - 1800;
    return a + d * f;
  }
  // The last index of a sorted list at or before `t`, or -1.
  function before(list, t) {
    let lo = 0;
    let hi = list.length - 1;
    let found = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const at = Array.isArray(list[mid]) ? list[mid][0] : list[mid];
      if (at <= t) { found = mid; lo = mid + 1; } else hi = mid - 1;
    }
    return found;
  }
  function firstCue(t) {
    let lo = 0;
    let hi = cues.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (cues[mid].t < t) lo = mid + 1; else hi = mid;
    }
    return lo;
  }

  function unitAt(u, tau) {
    const s = slot(u, tau);
    if (!s) return null;
    const [i, f] = s;
    const n = u.n;
    const body = angle(u.B, i, f, n);
    return {
      x: lerp(u.X, i, f, n), z: lerp(u.Z, i, f, n), y: lerp(u.Y, i, f, n),
      body, turret: u.R ? angle(u.R, i, f, n) : body,
      life: u.L[i], shield: u.S ? u.S[i] : 0, motion: u.Mo[i], aim: u.A[i],
      visibility: u.V ? u.V[i] : 0,
      walk: lerp(u.D, i, f, n), speed: i + 1 < n ? (u.D[i + 1] - u.D[i]) * TPS : 0,
      stance: u.stance ? lerp(u.stance, i, f, n) : 0,
      ...clipAt(u, i, f),
    };
  }
  // The clip a unit's model plays and how far through it, interpolated within
  // a clip and not across a change of clip.
  function clipAt(u, i, f) {
    if (!u.PC || u.PC[i] < 0) return { clip: null, clipTime: 0 };
    const same = i + 1 < u.n && u.PC[i + 1] === u.PC[i] && u.PT[i + 1] >= u.PT[i];
    return { clip: CLIPS[u.PC[i]], clipTime: same ? u.PT[i] + (u.PT[i + 1] - u.PT[i]) * f : u.PT[i] };
  }
  // Where an object named by a cue stood at tick `t`, for an effect there.
  function placeOf(name, t) {
    const o = ref(name);
    if (!o) return null;
    if (o.what === 'unit') {
      const s = unitAt(o, Math.min(Math.max(t, o.from), o.to));
      return s && { x: s.x, z: s.z, air: o.air, y: s.y };
    }
    if (o.what === 'building') return { x: o.x, z: o.z };
    if (o.what === 'shield') {
      const i = Math.min(Math.max(t, o.from), o.to) - o.from;
      return { x: o.X[i], z: o.Z[i] };
    }
    return null;
  }
  // Rotate a model-space muzzle with the turret at release. World +z is up.
  function muzzleOffset([px, py], turret) {
    const a = rad(turret);
    return { x: Math.cos(a) * px - Math.sin(a) * py, z: -(Math.sin(a) * px + Math.cos(a) * py) };
  }
  // A projectile's position, drawn from its muzzle: its recorded flight
  // carried out by its muzzle's offset in proportion to how far it has yet
  // to fly.
  function projectileAt(p, tau, nozzle = 0) {
    if (!p.mounts) return flownAt(p, tau);
    if (tau === p.gone?.t) return {x:p.gone.x/100, y:p.gone.y/100, z:p.gone.z/100};
    if (!p.launch) {
      p.launch = unitAt(p.by, Math.min(Math.max(p.fired - 1, p.by.from), p.by.to));
      p.offsets = p.mounts.map(point => muzzleOffset(point, p.launch.turret));
      const last = p.n - 1;
      p.end = p.gone ? { x: p.gone.x / 100, z: p.gone.z / 100 } : { x: p.X[last], z: p.Z[last] };
      p.span = Math.hypot(p.end.x - p.launch.x, p.end.z - p.launch.z);
    }
    const at = flownAt(p, tau);
    if (!at) return null;
    const remaining = p.span > 0 ? Math.min(1, Math.hypot(p.end.x - at.x, p.end.z - at.z) / p.span) : 0;
    const k = remaining * unitScale(p.by, p.fired - 1);
    const offset = p.offsets[nozzle];
    return { x: at.x + offset.x * k, y: at.y, z: at.z + offset.z * k };
  }
  // A projectile's recorded position, from the muzzle one tick before its
  // first recorded place to where it was removed.
  function flownAt(p, tau) {
    if (tau < p.from - 1 || tau >= (p.gone ? p.gone.t : p.to + 1)) return null;
    if (tau < p.from) {
      const f = tau - (p.from - 1);
      const back = p.n > 1 ? 1 : 0;
      const ox = p.launch?.x ?? (2 * p.X[0] - p.X[back]);
      const oy = p.launch?.y ?? (2 * p.Y[0] - p.Y[back]);
      const oz = p.launch?.z ?? (2 * p.Z[0] - p.Z[back]);
      return { x: ox + (p.X[0] - ox) * f, y: oy + (p.Y[0] - oy) * f, z: oz + (p.Z[0] - oz) * f };
    }
    const k = Math.floor(tau);
    const i = k - p.from;
    const f = tau - k;
    if (i >= p.n - 1) {
      const last = p.n - 1;
      const g = p.gone;
      if (!g) return { x: p.X[last], y: p.Y[last], z: p.Z[last] };
      const end = { x: g.x / 100, y: g.y / 100, z: g.z / 100 };
      return { x: p.X[last] + (end.x - p.X[last]) * f, y: p.Y[last] + (end.y - p.Y[last]) * f, z: p.Z[last] + (end.z - p.Z[last]) * f };
    }
    return { x: lerp(p.X, i, f, p.n), y: lerp(p.Y, i, f, p.n), z: lerp(p.Z, i, f, p.n) };
  }

  // How a unit or building is moving its weapons at `tau`.
  function weaponState(o, tau, pose) {
    // A shot leaves between the tick before its cue and the cue's tick.
    const last = before(o.fires, tau + 1);
    if (last >= 0) {
      pose.fireAge = (tau - (o.fires[last] - 1)) / TPS;
      pose.fireIndex = last;
      pose.fireSlot = o.fireSlots[last];
    }
    const next = last + 1 < o.fires.length ? o.fires[last + 1] - 1 : Infinity;
    pose.chargeIn = (next - tau) / TPS;
    if (o.strikes && o.strikes.length) {
      const [windup, total] = SWING[o.kind] || DEFAULT_SWING;
      const k = before(o.strikes, tau + windup * TPS + 0.5);
      for (const j of [k, k - 1]) {
        if (j < 0) continue;
        const blow = o.strikes[j] - 0.5;
        const s = ((tau - blow) / TPS + windup) / total;
        if (s >= 0 && s <= 1) {
          pose.strike = s;
          pose.strikeIndex = j;
          if (o.strikeMeta && o.strikeMeta[j]) {
            pose.strikeReach = o.strikeMeta[j].reach;
            pose.strikeAir = o.strikeMeta[j].air;
          }
          break;
        }
      }
    }
    if (o.spins && o.spins.length) {
      const { windup, length } = SPINS[o.kind];
      const k = before(o.spins, tau + windup * TPS + 0.5);
      for (const j of [k, k - 1]) {
        if (j < 0) continue;
        const s = ((tau - (o.spins[j] - 0.5)) / TPS + windup) / length;
        // a strike after its blow cuts the spin's settling short
        const after = pose.strike >= 0 && o.strikes[pose.strikeIndex] > o.spins[j];
        if (s >= 0 && s <= 1 && !after) { pose.spin = s; break; }
      }
    }
    const hit = before(o.hits, tau);
    pose.hurt = hit >= 0 ? Math.max(0, 1 - (tau - o.hits[hit]) / (0.15 * TPS)) : 0;
  }

  // Takes a unit's attack from the clip its model plays, where the recording
  // holds poses: the phase of a strike and which arm strikes, how far a shot's
  // recoil has run, and how near the next shot is.
  function posed(kind, clip, time, p) {
    const action = ACTIONS[kind];
    if (!action) return;
    const phase = time - Math.floor(time);
    if (action.strikes) {
      const side = action.strikes[clip];
      p.strike = side === undefined ? -1 : phase;
      p.strikeIndex = side === undefined ? 0 : side;
      if (side !== undefined && action.attackMaxDistance) {
        p.strikeReach = (clip === 'ground_far' || clip === 'air_far') ? 1 : 0;
        p.strikeAir = clip === 'air_near' || clip === 'air_far';
      }
    }
    if (action.burrow || action.emerge || action.underground) {
      p.burrow = clip === action.burrow ? phase : -1;
      p.emerge = clip === action.emerge ? phase : -1;
      p.underground = clip === action.underground ? 1 : 0;
    }
    if (SPINS[kind]) p.spin = clip === SPINS[kind].clip ? phase : -1;
    if (action.fire) p.fireAge = clip === action.fire ? phase * action.fireLength : Infinity;
    if (action.charge) {
      p.chargeIn = clip === action.charge ? (1 - phase) * action.chargeLength : Infinity;
      if (clip === action.charge) p.attacking = true;
    }
  }

  // Where a turret construction points: toward each shot it fires, turned
  // in the half second before it.
  function buildingTurret(b, tau) {
    const turn = 0.5 * TPS;
    const k = before(b.aims, tau);
    const prev = k >= 0 ? b.aims[k][1] : b.rest;
    const next = b.aims[k + 1];
    if (next && next[0] - tau < turn) return blendAngle(prev, next[1], Sprites.ease(1 - (next[0] - tau) / turn));
    return prev;
  }

  // ------------------------------------------------------------- the view
  const canvas = document.getElementById('field');
  const canvasCtx = canvas.getContext('2d');
  let ctx = canvasCtx;
  const deployTechLayer = document.getElementById('deploy-techs');
  const deployTechStrips = new Map();
  const view = { x: 0, z: 0, s: 1, w: 1, h: 1, dpr: 1 };
  const options = { life: true, damage: false, panels: false };
  const PANEL_LINGER_MS = 3000;
  let panelPointer = null;
  let panelsVisibleUntil = -Infinity;
  let tau = 1;
  let cursor = START;
  let playing = true;
  let speed = 1;
  let hover = null;
  let pointer = null;

  let camera = null, orbit = null, renderer = null;
  let pausedFrame;
  const topButton = document.getElementById('view-2d');
  const orbitButton = document.getElementById('view-3d');
  const exportButton = document.getElementById('export-svg');
  const project = (x,z,y=0) => camera ? camera.point(x,z,y) : {x:sx(x),y:sy(z)};
  const delta = (dx,dy) => camera ? camera.delta(dx,dy) : {x:dx/view.s,z:-dy/view.s};
  function unavailable() {
    setMode(false);
    renderer = null;
    orbitButton.disabled = true;
    orbitButton.title = '3D requires WebGL 2';
  }
  function setMode(enable) {
    if (enable === Boolean(camera) || (enable && orbitButton.disabled)) return;
    const zoom = view.s / fittedScale();
    if (enable) {
      try {
        renderer ??= Scene3D.renderer(unavailable);
      } catch (err) {
        console.warn('3D view unavailable',err);
        unavailable();
        return;
      }
    }
    camera = enable ? (orbit ??= new Scene3D.Camera(view)) : null;
    view.s = zoom * fittedScale();
    topButton.setAttribute('aria-pressed', String(!enable));
    orbitButton.setAttribute('aria-pressed', String(enable));
    exportButton.title = enable ? 'Pause and export this 3D view as PNG' : 'Pause and export this tick as SVG';
    exportButton.setAttribute('aria-label',enable ? 'Export 3D view as PNG' : 'Export tick as SVG');
    hover = null;
  }
  topButton.addEventListener('click', () => setMode(false));
  orbitButton.addEventListener('click', () => setMode(true));
  function fittedScale() {
    return camera ? camera.fit(ground.hw,ground.hd) : naturalFitScale();
  }
  function naturalFitScale() {
    const hd = data.field.half_depth / 100 + 30;
    return view.h / (2 * hd);
  }
  function fit() {
    if (orbit) orbit.orbit();
    view.s = fittedScale();
    view.x = 0;
    view.z = 0;
    resizeHud();
  }
  function resize() {
    pausedFrame = null;
    view.dpr = window.devicePixelRatio || 1;
    view.w = canvas.clientWidth || window.innerWidth;
    view.h = canvas.clientHeight || window.innerHeight;
    canvas.width = Math.round(view.w * view.dpr);
    canvas.height = Math.round(view.h * view.dpr);
  }
  const sx = (x) => view.w / 2 + (x - view.x) * view.s;
  const sy = (z) => view.h / 2 - (z - view.z) * view.s;
  // Draw in metres at a world point, turned by a recorded facing.
  function place(x, z, facingTenths = 0, enlarge = 1, height = 0) {
    if (camera) return camera.plane(ctx,x,z,rad(facingTenths),enlarge,height);
    const k = view.s * view.dpr * enlarge;
    const a = rad(facingTenths);
    const cos = Math.cos(a) * k;
    const sin = Math.sin(a) * k;
    ctx.setTransform(cos, sin, -sin, cos, sx(x) * view.dpr, sy(z) * view.dpr);
  }
  function screen() {
    ctx.setTransform(view.dpr, 0, 0, view.dpr, 0, 0);
  }

  // A deterministic stream of numbers for one effect.
  function random(seed) {
    let a = (seed * 2654435761) >>> 0;
    return () => {
      a = (a + 0x6d2b79f5) >>> 0;
      let t = a;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  // ------------------------------------------------------------ the ground
  // The map, simplified: a ground of worn plates and sand, each side's half
  // washed in its colour, and the centre line. `drawGround` lays the
  // deployment grid and each side's deployment regions over it.
  function makeGround(vector = false) {
    const hw = data.field.half_width / 100 + 30;
    const hd = data.field.half_depth / 100 + 30;
    const res = 3;
    const g = document.createElement('canvas');
    g.width = Math.round(hw * 2 * res);
    g.height = Math.round(hd * 2 * res);
    const c = vector ? new SnapshotContext() : g.getContext('2d');
    if (vector) {
      c.prefix = 'ground-';
      c.width = g.width; c.height = g.height;
    }
    const rnd = random(7);
    c.fillStyle = '#1b2125';
    c.fillRect(0, 0, g.width, g.height);
    const blob = (x, y, r, colour, alpha) => {
      const gr = c.createRadialGradient(x, y, 0, x, y, r);
      gr.addColorStop(0, colour);
      gr.addColorStop(1, 'rgba(0,0,0,0)');
      c.globalAlpha = alpha;
      c.fillStyle = gr;
      c.fillRect(x - r, y - r, r * 2, r * 2);
    };
    for (let i = 0; i < 70; i++) {
      const colour = ['#2b3438', '#13181b', '#33312a', '#262d24'][i % 4];
      blob(rnd() * g.width, rnd() * g.height, (20 + rnd() * 70) * res, colour, 0.55);
    }
    c.globalAlpha = 1;
    // plates: a loose pattern of worn concrete slabs
    for (let i = 0; i < 260; i++) {
      const w = (8 + rnd() * 26) * res;
      const h = (8 + rnd() * 26) * res;
      c.fillStyle = rnd() < 0.5 ? 'rgba(255,255,255,0.025)' : 'rgba(0,0,0,0.06)';
      c.fillRect(Math.round(rnd() * g.width), Math.round(rnd() * g.height), w, h);
    }
    for (let i = 0; i < 5000; i++) {
      c.fillStyle = rnd() < 0.5 ? 'rgba(255,255,255,0.05)' : 'rgba(0,0,0,0.12)';
      c.fillRect(rnd() * g.width, rnd() * g.height, res * 0.5, res * 0.5);
    }
    // the two halves
    for (const [team, top] of [[1, true], [0, false]]) {
      const gr = c.createLinearGradient(0, top ? 0 : g.height, 0, g.height / 2);
      gr.addColorStop(0, `rgba(${TEAMS[team].rgb},0.10)`);
      gr.addColorStop(1, `rgba(${TEAMS[team].rgb},0.0)`);
      c.fillStyle = gr;
      c.fillRect(0, top ? 0 : g.height / 2, g.width, g.height / 2);
    }
    // the centre line
    c.fillStyle = 'rgba(255,255,255,0.035)';
    c.fillRect(0, g.height / 2 - 4 * res, g.width, 8 * res);
    c.strokeStyle = 'rgba(255,255,255,0.16)';
    c.lineWidth = 0.6 * res;
    c.setLineDash([6 * res, 6 * res]);
    c.beginPath();
    c.moveTo(0, g.height / 2);
    c.lineTo(g.width, g.height / 2);
    c.stroke();
    c.setLineDash([]);
    // the edge of the field
    const v = c.createRadialGradient(g.width / 2, g.height / 2, Math.min(g.width, g.height) * 0.35, g.width / 2, g.height / 2, Math.max(g.width, g.height) * 0.75);
    v.addColorStop(0, 'rgba(0,0,0,0)');
    v.addColorStop(1, 'rgba(0,0,0,0.55)');
    c.fillStyle = v;
    c.fillRect(0, 0, g.width, g.height);
    return { canvas: vector ? c : g, hw, hd, res };
  }
  let ground = makeGround();
  let vectorGround;

  function drawGround() {
    if (camera) return Board3D.draw(ctx,camera,ground,data.regions);
    screen();
    ctx.fillStyle = '#0e1114';
    ctx.fillRect(0, 0, view.w, view.h);
    const k = view.s * view.dpr;
    ctx.setTransform(k / ground.res, 0, 0, k / ground.res, sx(-ground.hw) * view.dpr, sy(ground.hd) * view.dpr);
    ctx.imageSmoothingEnabled = true;
    ctx.drawImage(ground.canvas, 0, 0);
    // the deployment grid
    screen();
    const minor = view.s > 1.6;
    ctx.lineWidth = 1;
    for (const step of minor ? [10, 50] : [50]) {
      ctx.strokeStyle = step === 50 ? 'rgba(255,255,255,0.06)' : 'rgba(255,255,255,0.025)';
      ctx.beginPath();
      for (let x = Math.ceil(-ground.hw / step) * step; x <= ground.hw; x += step) {
        if (step === 10 && x % 50 === 0) continue;
        const p = Math.round(sx(x)) + 0.5;
        ctx.moveTo(p, sy(ground.hd));
        ctx.lineTo(p, sy(-ground.hd));
      }
      for (let z = Math.ceil(-ground.hd / step) * step; z <= ground.hd; z += step) {
        if (step === 10 && z % 50 === 0) continue;
        const p = Math.round(sy(z)) + 0.5;
        ctx.moveTo(sx(-ground.hw), p);
        ctx.lineTo(sx(ground.hw), p);
      }
      ctx.stroke();
    }
    // each side's three deployment regions, dashed in its colour: its main
    // half and the two flanks on the other side's half. A flank shares an
    // edge with the other side's main half, so each is drawn just inside its
    // own edges, and the two lines stand side by side.
    ctx.lineWidth = 1;
    ctx.setLineDash([5, 6]);
    for (const r of data.regions) {
      ctx.strokeStyle = `rgba(${TEAMS[r.team].rgb},0.3)`;
      const left = Math.round(sx(r.x0 / 100)) + 2.5;
      const top = Math.round(sy(r.z1 / 100)) + 2.5;
      ctx.strokeRect(left, top, Math.round(sx(r.x1 / 100)) - 2.5 - left, Math.round(sy(r.z0 / 100)) - 2.5 - top);
    }
    ctx.setLineDash([]);
  }

  let terrainFrames = [];
  let terrainRegions = [];
  function drawTerrains(clouds = false) {
    place(0, 0);
    const active = [];
    for (const terrain of terrains) {
      const frames = terrain.frames;
      let lo = 0;
      let hi = frames.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (frames[mid].from <= tau) lo = mid + 1; else hi = mid;
      }
      const f = frames[lo - 1];
      if (f && tau < f.to + 1) active.push(f);
    }
    if (active.length !== terrainFrames.length || active.some((f, i) => f !== terrainFrames[i])) {
      terrainFrames = active;
      terrainRegions = TerrainEffects.merge(active);
    }
    for (const region of terrainRegions) {
      if (TerrainEffects.isCloud(region.kind) === clouds) TerrainEffects.draw(ctx, region, tau, TPS);
    }
  }

  // What fights leave on the ground: a scorch where a unit died, rubble
  // where a building fell.
  function drawDecals() {
    for (const d of decals) {
      if (d.t > tau) break;
      const age = (tau - d.t) / TPS;
      const x = d.x / 100;
      const z = d.z / 100;
      const size = d.k === 'fall'
        ? Math.max(d.building ? d.building.width : 8, 6) * 0.8
        : Math.max(2.5, (d.unit ? d.unit.radius : 3) * 1.3) * (d.unit && d.unit.air ? 0.7 : 1);
      const alpha = Math.max(0.28, 0.75 - age * 0.02);
      place(x, z, (d.seed * 977) % 3600);
      const rnd = random(d.seed);
      ctx.globalAlpha = alpha;
      const g = ctx.createRadialGradient(0, 0, 0, 0, 0, size);
      g.addColorStop(0, 'rgba(8,8,8,0.9)');
      g.addColorStop(0.6, 'rgba(20,18,16,0.5)');
      g.addColorStop(1, 'rgba(0,0,0,0)');
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(0, 0, size, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = d.k === 'fall' ? '#3a3f47' : '#2a2d33';
      const pieces = d.k === 'fall' ? 14 : 5;
      for (let i = 0; i < pieces; i++) {
        const a = rnd() * Math.PI * 2;
        const r = rnd() * size * 0.7;
        const w = (0.3 + rnd() * 0.6) * size * 0.25;
        ctx.fillRect(Math.sin(a) * r - w / 2, Math.cos(a) * r - w / 2, w, w * (0.5 + rnd()));
      }
      ctx.globalAlpha = 1;
    }
  }

  // ------------------------------------------------------------ the scene
  function inView(kind,x,z,altitude,scale) {
    if (!camera || !MODEL_SIZES_3D[kind]) return true;
    const p = camera.point(x,z);
    // Include the projected shadow, tall rigs and extended attack poses.
    const {width,depth,height}=MODEL_SIZES_3D[kind];
    const pad = (altitude + Math.max(width,depth,height)*scale*2.5)*view.s;
    return p.x >= -pad && p.y >= -pad && p.x <= view.w+pad && p.y <= view.h+pad;
  }

  const pose = Sprites.pose();
  function resetPose(team, time = tau) {
    const p = pose;
    p.t = time / TPS;
    p.team = TEAMS[team] || TEAMS[0];
    p.turret = 0;
    p.speed = 0;
    p.walk = 0;
    p.fireAge = Infinity;
    p.fireIndex = 0;
    p.fireSlot = undefined;
    p.chargeIn = Infinity;
    p.strike = -1;
    p.strikeIndex = 0;
    p.strikeReach = 0.4;
    p.strikeAir = false;
    p.spin = -1;
    p.burrow = -1;
    p.emerge = -1;
    p.underground = 0;
    p.crater = 0;
    p.seed = 0;
    p.attacking = false;
    p.life = 1;
    p.hurt = 0;
    p.facing = 0;
    p.stance = 0;
    return p;
  }

  function drawBuildings(bars) {
    for (const b of buildings) {
      const s = slot(b, tau);
      if (!s || !inView(b.kind,b.x,b.z,0,1)) continue;
      const p = resetPose(b.team);
      p.life = b.L[s[0]] / b.maxLife;
      weaponState(b, tau, p);
      const facing = b.kind === 'defensive_wall' || b.kind === 'research_center' || b.kind === 'energy_tower'
        ? b.rest : buildingTurret(b, tau);
      // a construction's chassis keeps its rest facing; only its gun turns
      p.turret = rad(facing - b.rest);
      if (camera) {
        Models3D.draw(renderer.rig,b,p,b.x,b.z,0,rad(b.rest),1,view.s);
        if (p.life < 1) bars.push([b.x,b.z,Math.max(b.width,b.depth)*.55,b.L[s[0]],b.maxLife,b.team,true,
          b.kind==='energy_tower' || b.kind==='research_center' ? 30 : 10]);
        continue;
      }
      place(b.x, b.z, b.rest);
      // shadow
      ctx.fillStyle = 'rgba(0,0,0,0.18)';
      ctx.beginPath();
      ctx.ellipse(1.0, 1.4, b.width * 0.5, b.depth * 0.5, 0, 0, Math.PI * 2);
      ctx.fill();
      Sprites.drawBuilding(ctx, b.kind, p, b.width, b.depth);
      if (p.hurt > 0) hurtFlash(Math.max(b.width, b.depth) * 0.55, p.hurt);
      // a building shows its life once it has lost some, as a unit does; a
      // tower shows it on its own outer ring instead
      const tower = b.kind === 'energy_tower' || b.kind === 'research_center';
      if (!tower && b.L[s[0]] < b.maxLife) {
        bars.push([b.x, b.z, Math.max(b.width, b.depth) * 0.55, b.L[s[0]], b.maxLife, b.team, true]);
      }
    }
  }

  function hurtFlash(r, k) {
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 0.55 * k;
    const g = ctx.createRadialGradient(0, 0, 0, 0, 0, r);
    g.addColorStop(0, 'rgba(255,255,255,0.9)');
    g.addColorStop(1, 'rgba(255,255,255,0)');
    ctx.fillStyle = g;
    ctx.beginPath();
    ctx.arc(0, 0, r, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();
  }

  const AIR_SHADOW = [0.10, -0.16];
  // Only 2D icons grow at distant zooms. Hold the formation fit through
  // deployment and tick 1, easing back to native size over one fight second.
  function unitScale(o, time = tau) {
    if (!camera) return Math.max(1, Math.min(1.6, 2.2 / view.s));
    const fit = o.fit3d ?? 1;
    return fit === 1 ? 1 : fit + (1 - fit) * Sprites.ease((time - 1) / TPS);
  }

  // Compute once per round on first use of 3D, even if entered mid-fight.
  // Keep recorded centres and facings. The most constrained member sets
  // the common, uniform fit at all the formation's deployment positions.
  function fitFormations() {
    const probe = new Scene3D.Rig(), scales = new Map();
    for (const u of units) {
      if (u.from !== 1 || u.formation == null) continue;
      const box = LeadIn.metres(data.formation_bounds?.[u.formation]);
      if (!box) continue;
      const s = unitAt(u, 1);
      const ug = !u.air && u.underground ? undergroundState(u, 1, s) : null;
      const p = unitPose(u, s, ug, 1);
      const limit = Models3D.fit(probe, u, p, s.x, s.z, box);
      scales.set(u.formation, Math.min(scales.get(u.formation) ?? 1, limit));
    }
    for (const f of leadIn.formations) {
      let scale = scales.get(f.source) ?? 1;
      for (const box of [f.opening, ...f.history.map(h => h.after)]) {
        if (!box) continue;
        for (const m of LeadIn.membersAt(f, box)) {
          const p = leadPose(f, m, {});
          scale = Math.min(scale, Models3D.fit(probe, m.m, p, m.x, m.z, box));
        }
      }
      f.fit3d = scale;
      if (f.source != null) scales.set(f.source, scale);
    }
    for (const u of units) {
      if (u.from === 1) u.fit3d = scales.get(u.formation) ?? 1;
    }
    leadIn.sized3d = true;
  }
  // Distance-anchored earthen chevron trench left behind a moving burrowed
  // Sandworm or Larva (after efx_2023_sandworm_move_01 / _move_02), fading out
  // over 2.5 seconds of travel.
  function drawUndergroundWakes() {
    const maxAgeTicks = 2.5 * TPS;
    for (const u of units) {
      const action = ACTIONS[u.kind];
      if (u.air || !u.underground || !action?.wakeStep || !u.V || tau < u.from) continue;
      const big = unitScale(u);
      const cur = unitAt(u, tau);
      const step = action.wakeStep;
      const wScale = action.wakeScale;
      const tEnd = Math.min(Math.floor(tau), u.to);
      const tStart = Math.max(u.from, Math.floor(tau - maxAgeTicks));
      let lastBucket = -1;
      for (let t = tStart; t <= tEnd; t++) {
        const i = t - u.from;
        if (u.V[i] !== 3) continue;
        const d = u.D[i];
        const bucket = Math.floor(d / step);
        if (bucket === lastBucket) continue;
        lastBucket = bucket;
        const movedIn = i > 0 ? d - u.D[i - 1] : 0;
        const movedOut = i + 1 < u.n ? u.D[i + 1] - d : 0;
        if (movedIn < 0.05 && movedOut < 0.05) continue;
        const appear = cur && cur.visibility === 3
          ? Math.max(0, Math.min(1, (cur.walk - d - step * 0.45) / (step * 0.65)))
          : 1;
        if (appear <= 0.04) continue;
        const age = tau - t;
        const fade = Math.max(0, 1 - age / maxAgeTicks) * appear;
        if (fade <= 0.04) continue;
        const T = TEAMS[u.team] || TEAMS[0];
        place(u.X[i], u.Z[i], u.B[i], big * wScale);
        ctx.save();
        ctx.globalAlpha = 0.72 * fade;
        ctx.fillStyle = '#241e18';
        ctx.beginPath();
        ctx.ellipse(0, 0, 2.2, 2.8, 0, 0, Math.PI * 2);
        ctx.fill();
        ctx.fillStyle = '#594b3c';
        ctx.strokeStyle = '#14100d';
        ctx.lineWidth = 0.28;
        for (const sx of [-1, 1]) {
          ctx.beginPath();
          ctx.moveTo(sx * 1.1, -1.6);
          ctx.lineTo(sx * 3.9, 1.3);
          ctx.lineTo(sx * 2.5, 2.4);
          ctx.lineTo(sx * 0.7, 0.2);
          ctx.closePath();
          ctx.fill();
          ctx.stroke();
        }
        ctx.globalAlpha = 0.36 * fade;
        ctx.fillStyle = T.accent;
        ctx.beginPath();
        ctx.ellipse(0, -0.2, 0.65, 1.1, 0, 0, Math.PI * 2);
        ctx.fill();
        ctx.restore();
      }
      ctx.globalAlpha = 1;
    }
  }

  function unitPose(u, s, ug, time) {
    const p = resetPose(u.team, time);
    p.facing = rad(s.body);
    p.turret = rad(s.turret - s.body);
    p.speed = s.speed;
    p.walk = s.walk + u.id * 1.7;
    p.attacking = s.motion === 2;
    p.life = s.life / u.maxLife;
    p.stance = s.stance;
    p.seed = u.id;
    if (ug) {
      p.burrow = ug.burrow;
      p.emerge = ug.emerge;
      p.underground = ug.underground;
      p.crater = 1;
    }
    weaponState(u, time, p);
    if (s.clip) posed(u.kind, s.clip, s.clipTime, p);
    return p;
  }
  function drawUnits(air, bars) {
    const drawOne = (u, s, ug) => {
      const big = unitScale(u);
      const p = unitPose(u, s, ug, tau);
      // a unit fades out over the tick it dies in
      const dying = u.death && tau > u.to ? 1 - (tau - u.to) : 1;
      const birth=SpawnEffects.state(u.spawn,u.from,tau,TPS);
      const opacity=dying*(birth?birth.opacity:1), bodySize=big*(birth?birth.scale:1);
      if (birth) {
        place(s.x,s.z); ctx.globalAlpha=1;
        SpawnEffects.draw(ctx,birth,u.radius*big,air,TEAMS[u.team],view.s,u.id);
      }
      const alt = air ? s.y : 0;
      if (camera) {
        Models3D.draw(renderer.rig,u,p,s.x,s.z,alt,p.facing,bodySize,view.s,opacity);
        if (s.shield > 0) {
          place(s.x,s.z,s.body,bodySize,alt);
          ctx.strokeStyle = TEAMS[u.team].light;
          ctx.lineWidth = .55;
          ctx.beginPath();
          ctx.arc(0,0,u.radius*1.15,0,2*Math.PI);
          ctx.stroke();
        }
        if (s.life < u.maxLife) bars.push([s.x,s.z,u.radius*big,s.life,u.maxLife,u.team,false,alt+u.radius*big]);
        return;
      }
      if (air) {
        // its shadow on the ground, cast away from the sun by its height
        place(s.x + alt * AIR_SHADOW[0], s.z + alt * AIR_SHADOW[1], s.body, bodySize);
        ctx.globalAlpha = 0.24 * opacity;
        ctx.fillStyle = '#000';
        ctx.beginPath();
        // a flyer with a sprite casts the size its sprite is drawn; one
        // without, a cross the size of its collision
        const size = Sprites.SIZE[u.kind];
        if (size) {
          ctx.ellipse(0, 0, size[0] * 0.42, size[1] * 0.42, 0, 0, Math.PI * 2);
        } else {
          ctx.ellipse(0, -1, u.radius * 0.45, u.radius * 1.3, 0, 0, Math.PI * 2);
          ctx.ellipse(0, 0, u.radius * 1.2, u.radius * 0.35, 0, 0, Math.PI * 2);
        }
        ctx.fill();
      } else if (!ug) {
        place(s.x, s.z, s.body, bodySize);
        ctx.globalAlpha = 0.14 * opacity;
        ctx.fillStyle = '#000';
        ctx.beginPath();
        ctx.ellipse(0.4, 0.6, u.radius * 0.75, u.radius * 0.85, 0, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.globalAlpha = opacity;
      place(s.x, s.z, s.body, bodySize);
      Sprites.drawUnit(ctx, u.kind, p, u.radius, u.level);
      if (p.hurt > 0) hurtFlash(u.radius * 0.9, p.hurt);
      if (s.shield > 0) {
        ctx.globalAlpha = 0.5 * opacity;
        ctx.strokeStyle = `rgba(${TEAMS[u.team].rgb},0.9)`;
        ctx.lineWidth = 0.35;
        ctx.beginPath();
        ctx.arc(0, 0, u.radius * 1.15, 0, Math.PI * 2);
        ctx.stroke();
      }
      ctx.globalAlpha = 1;
      if (s.life < u.maxLife) bars.push([s.x, s.z, u.radius * big, s.life, u.maxLife, u.team, false]);
    };

    const under = [], above = [];
    for (const u of units) {
      if (u.air !== air) continue;
      const s = unitAt(u, tau);
      if (!s || !inView(u.kind,s.x,s.z,s.y,unitScale(u))) continue;
      const ug = !air && u.underground ? undergroundState(u, tau, s) : null;
      const underClip = ACTIONS[u.kind]?.underground;
      const inUnder = ug && (s.clip && underClip
        ? s.clip === underClip
        : (ug.underground > 0.5 || ug.burrow > 0.78 || (ug.emerge >= 0 && ug.emerge < 0.25)));
      if (inUnder) under.push([u, s, ug]);
      else above.push([u, s, ug]);
    }
    for (const [u, s, ug] of under) drawOne(u, s, ug);
    for (const [u, s, ug] of above) drawOne(u, s, ug);
  }

  function rectPath(x, y, w, h) {
    ctx.moveTo(x, y);
    ctx.lineTo(x + w, y);
    ctx.lineTo(x + w, y + h);
    ctx.lineTo(x, y + h);
    ctx.closePath();
  }

  function leadPose(f, member, opts) {
    const m = member.m;
    const p = resetPose(f.team, 1);
    p.facing = rad(member.body);
    p.turret = rad(member.turret - member.body);
    p.speed = opts.speed ?? 0;
    p.walk = (opts.walk ?? 0) + m.id * 1.7;
    p.seed = m.id;
    if (ACTIONS[m.kind]?.underground) p.crater = opts.ghost ? 0 : 1;
    return p;
  }
  function drawLeadInUnit(f, member, level, alpha, opts = {}) {
    if (alpha <= 0) return;
    const big = unitScale(f);
    const m = member.m;
    const p = leadPose(f, member, opts);
    if (camera) {
      const progress = opts.print ?? 1;
      Models3D.draw(renderer.rig,{...m,level},p,member.x,member.z,m.air ? member.y : 0,
        p.facing,big*progress,view.s,alpha*progress,opts.clip);
      return;
    }
    if (opts.clip) {
      const span = Math.max(m.radius * 4, 16);
      const uMin = member.x + member.z - span, uMax = member.x + member.z + span;
      const lo = Math.max(opts.clip[0], uMin), hi = Math.min(opts.clip[1], uMax);
      if (lo >= hi) return;
      const v0 = member.x - member.z - span, v1 = member.x - member.z + span;
      if (opts.clip[1] === Infinity) drawLeadInShadow(member, m.air, big, alpha);
      place(0, 0);
      ctx.save();
      ctx.beginPath();
      ctx.moveTo((lo + v0) / 2, -(lo - v0) / 2);
      ctx.lineTo((hi + v0) / 2, -(hi - v0) / 2);
      ctx.lineTo((hi + v1) / 2, -(hi - v1) / 2);
      ctx.lineTo((lo + v1) / 2, -(lo - v1) / 2);
      ctx.closePath();
      ctx.clip();
      ctx.globalAlpha = alpha;
      place(member.x, member.z, member.body, big);
      Sprites.drawUnit(ctx, m.kind, p, m.radius, level);
      ctx.restore();
      ctx.globalAlpha = 1;
      return;
    }
    if (opts.print !== undefined) {
      if (opts.print <= 0) return;
      const r = Math.min(1, opts.print);
      const size = Sprites.SIZE[m.kind];
      const boxSpan = size ? Math.max(size[0], size[1]) * 0.72 : Math.max(m.radius * 1.8, 4);
      const top = boxSpan * (1 - 2 * r);
      drawLeadInShadow(member, m.air, big, alpha * r);
      place(member.x, member.z, 0, big);
      ctx.save();
      ctx.beginPath();
      rectPath(-boxSpan, top, boxSpan * 2, boxSpan * 2 * r);
      ctx.clip();
      ctx.globalAlpha = alpha;
      place(member.x, member.z, member.body, big);
      Sprites.drawUnit(ctx, m.kind, p, m.radius, level);
      ctx.restore();
      if (r < 1) {
        place(member.x, member.z, 0, big);
        ctx.save();
        ctx.globalAlpha = Math.sin(Math.PI * r) * 0.9;
        ctx.strokeStyle = '#ffffff';
        ctx.lineWidth = Math.max(0.25, 1.8 / (view.s * big));
        ctx.beginPath();
        ctx.moveTo(-boxSpan * 0.85, top);
        ctx.lineTo(boxSpan * 0.85, top);
        ctx.stroke();
        ctx.restore();
      }
      ctx.globalAlpha = 1;
      return;
    }
    if (!opts.ghost) drawLeadInShadow(member, m.air, big, alpha);
    ctx.globalAlpha = alpha;
    place(member.x, member.z, member.body, big);
    Sprites.drawUnit(ctx, m.kind, p, m.radius, level);
    ctx.globalAlpha = 1;
  }

  function drawLeadInShadow(member, air, big, alpha) {
    const m = member.m;
    if (!air && ACTIONS[m.kind]?.underground) return;
    if (air) {
      place(member.x + member.y * AIR_SHADOW[0], member.z + member.y * AIR_SHADOW[1], member.body, big);
      ctx.globalAlpha = 0.24 * alpha;
      ctx.fillStyle = '#000';
      ctx.beginPath();
      const size = Sprites.SIZE[m.kind];
      if (size) {
        ctx.ellipse(0, 0, size[0] * 0.42, size[1] * 0.42, 0, 0, Math.PI * 2);
      } else {
        ctx.ellipse(0, -1, m.radius * 0.45, m.radius * 1.3, 0, 0, Math.PI * 2);
        ctx.ellipse(0, 0, m.radius * 1.2, m.radius * 0.35, 0, 0, Math.PI * 2);
      }
      ctx.fill();
    } else {
      place(member.x, member.z, member.body, big);
      ctx.globalAlpha = 0.14 * alpha;
      ctx.fillStyle = '#000';
      ctx.beginPath();
      ctx.ellipse(0.4, 0.6, m.radius * 0.75, m.radius * 0.85, 0, 0, Math.PI * 2);
      ctx.fill();
    }
  }

  function leadHelpers() {
    return {
      place, sx: (x,z) => project(x,z).x, sy: (z,x) => project(x,z).y, scale: view.s, teams: TEAMS,
      ui: HudFrame.uiScale(naturalFitScale()),
      unit: drawLeadInUnit,
    };
  }

  // A projectile's look follows the weapon that fired it, after the effect
  // the game flies for that weapon: its colours are the start colours of
  // the effect's particle systems, its lengths their sizes and stretch.
  //   bolt: a glowing streak, `colour` at its head fading back along
  //         `trail` metres, `core` at the head and `tail` its far colour;
  //   shell: a dark slug trailing smoke and `sparks`;
  //   missile: a missile `length` metres long, its exhaust burning `flame`
  //         over a trail of smoke;
  //   flame: a jet of burning fuel;
  //   orb: a ball of light `size` metres across, ringed.
  const SHOTS = {
    // efx_2016_mech_huguang_projectile: arrow #ff3636 stretched 10 m, white
    // trails, sparks #ff6000
    arclight: { style: 'bolt', colour: '#ff3636', core: '#ff6000', tail: '#ffffff', trail: 40, head: 1.0, width: 0.9 },
    // efx_2011_mech_changgong_bullet: Bullet #5790ff, a 5 m trail
    marksman: { style: 'bolt', colour: '#5790ff', trail: 34, head: 0.9, width: 0.7 },
    // efx_2012_mech_jianya_bullet: arrow #0080ff, 1.5 m
    fang: { style: 'bolt', colour: '#0080ff', trail: 8, head: 0.5, width: 0.4 },
    // Oculus_LaserProjectile: Bullet #5790ff, its trail #bc35ff
    void_eye: { style: 'bolt', colour: '#5790ff', tail: '#bc35ff', trail: 16, head: 0.6, width: 0.6 },
    // efx_2024_mech_tarantula_bullet: arrow #ff6a31 over #ff3c00, light #ffa900
    tarantula: { style: 'bolt', colour: '#ff6a31', core: '#ffa900', trail: 12, head: 0.9, width: 0.8 },
    // efx_2015_mech_fenghuang_bullet_New: core #ff6950, trails #acf6ff
    phoenix: { style: 'bolt', colour: '#ff6950', tail: '#acf6ff', trail: 18, head: 0.9, width: 0.7 },
    // efx_2033_Centurion_bullet: an autocannon shell tinted (0.78, 0.59, 0.27)
    centurion: { style: 'bolt', colour: '#c8964a', tail: '#ffffff', trail: 14, head: 0.8, width: 0.7 },
    // FX_Mech_Yema_AutoCannonFire: Bullet #ff9242
    mustang: { style: 'bolt', colour: '#ff9242', trail: 10, head: 0.5, width: 0.45 },
    wasp: { style: 'bolt', colour: Sprites.GLOW.wasp, trail: 7, head: 0.55, width: 0.45 },
    // efx_2004_mechtiechui_bullet: glow #fff999, sparks #ffa368
    sledgehammer: { style: 'shell', colour: '#fff999', sparks: '#ffa368', head: 0.9 },
    // efx_2001_mech_baolei_03_bullet, Tiger_MainCannonBullet: a 1.5 m shell,
    // sparks #ff9898
    fortress: { style: 'shell', colour: '#ffd0b0', sparks: '#ff9898', head: 1.2, smoke: 1 },
    sabertooth: { style: 'shell', colour: '#ffd0b0', sparks: '#ff9898', head: 1.2, smoke: 1 },
    // WarFactory_bullet: sparks #99d3ff, a smoke trail
    war_factory: { style: 'shell', colour: '#dff0ff', sparks: '#99d3ff', head: 1.4, smoke: 1.6 },
    // no effect of their own found: the large cannon's, FX_LargeCannonFire,
    // light #ffc06b
    typhoon: { style: 'shell', colour: '#ffc06b', sparks: '#ffac7b', head: 0.8 },
    mountain: { style: 'shell', colour: '#ffc06b', sparks: '#ffac7b', head: 1.2, smoke: 1 },
    // Mech_11_Missile: 7.8 m, sparks #99faff
    overlord: { style: 'missile', length: 7.8, width: 1.8, flame: '#99faff', smoke: 1.2 },
    // Mech_12_Projectile: 6.5 m, smoke #ffd9ba
    stormcaller: { style: 'missile', length: 6.5, width: 1.3, flame: '#ffd9ba', smoke: 1.6 },
    // Hound_FlameMissile: 3.6 m, sparks #ffdf99
    hound: { style: 'missile', length: 3.6, width: 0.8, flame: '#ffdf99', smoke: 0.8 },
    // PhantomRayMissile: 3.0 m
    phantom_ray: { style: 'missile', length: 3.0, width: 0.85, flame: '#ffffff', smoke: 0.8 },
    // ProphetAntiAirMissile, KrakenMissile: 4.1 m, muzzle fire #3c87d8
    farseer: { style: 'missile', length: 4.1, width: 1.2, flame: '#3c87d8', smoke: 1 },
    abyss: { style: 'missile', length: 4.1, width: 1.2, flame: '#3c87d8', smoke: 1 },
    // FireBadger_Attack, efx_2020_FireBadger_LongAttack: fuel #ff9485
    fire_badger: { style: 'flame', colour: '#ff9485', size: 6 },
    // efx_2008_mech_huoshen_cast
    vulcan: { style: 'flame', colour: '#ff8a3c', size: 8 },
    // Mech19_Projectile_Normal: lighten #99ddff, lightning #80ffff
    scorpion: { style: 'orb', colour: '#99ddff', ring: '#80ffff', size: 5 },
    // UfoBullet: glow #535585, sparks #fffae8
    wraith: { style: 'orb', colour: '#c9c8ff', ring: '#fffae8', size: 3 },
    rapid_fire_turret: { style: 'bolt', colour: '#ffd36b', trail: 10, head: 0.45, width: 0.4 },
    anti_armor_turret: { style: 'bolt', colour: '#ff9b3d', trail: 12, head: 1.3, width: 1.1 },
    energy_tower: { style: 'bolt', colour: '#6ff0ff', trail: 14, head: 1.1, width: 0.9 },
  };
  const DEFAULT_SHOT = { style: 'bolt', colour: '#f4f4f4', trail: 8, head: 0.6, width: 0.5 };

  // Use the catalog's base Arclight radius (metres) when the fire cue
  // carries no splash radius.
  const ARCLIGHT_SPLASH = 7;

  const FLAME_LOOKBACK_SECONDS = 0.3;
  const VULCAN_AFTERGLOW_SECONDS = 0.15;
  function drawVulcanFlames(p) {
    const impact = p.gone?.t ?? p.to;
    const fade = 1 - Math.max(0, tau - impact) / (VULCAN_AFTERGLOW_SECONDS * TPS);
    if (tau < p.from - 1 || fade <= 0) return;
    const front = Math.min(tau, impact);
    const back = Math.max(p.from - 1, front - FLAME_LOOKBACK_SECONDS * TPS * fade);
    for (let nozzle = 0; nozzle < p.mounts.length; nozzle++) {
      const head = projectileAt(p, front, nozzle);
      const tail = projectileAt(p, back, nozzle);
      drawFlamePuffs(head, tail, SHOTS.vulcan, p.id * 13 + nozzle, fade);
    }
  }

  function drawProjectiles() {
    for (const p of projectiles.values()) {
      if (p.by?.kind === 'vulcan' && p.mounts) {
        drawVulcanFlames(p);
        continue;
      }
      if (tau < p.from - 1 || tau > p.to + 2) continue;
      const head = projectileAt(p, tau);
      if (!head) continue;
      const kind = p.by ? p.by.kind : '';
      if (p.kind === 'missile') {
        // a Sentry Missile is its own projectile: drawn along its flight,
        // over the smoke it trails
        const back = projectileAt(p, Math.max(p.from - 1, tau - 0.6)) || head;
        const facing = (Math.atan2(head.x - back.x, head.z - back.z) * 1800) / Math.PI;
        screen();
        ctx.save();
        ctx.lineCap = 'round';
        const start = project(back.x,back.z,back.y), end = project(head.x,head.z,head.y);
        const g = ctx.createLinearGradient(start.x,start.y,end.x,end.y);
        g.addColorStop(0, 'rgba(160,160,160,0)');
        g.addColorStop(1, 'rgba(200,200,200,0.5)');
        ctx.strokeStyle = g;
        ctx.lineWidth = Math.max(2, 1.6 * view.s);
        ctx.beginPath();
        ctx.moveTo(start.x,start.y);
        ctx.lineTo(end.x,end.y);
        ctx.stroke();
        ctx.restore();
        const pose = resetPose(p.team);
        place(head.x,head.z,facing,1,head.y);
        Sprites.drawUnit(ctx, 'sentry_missile', pose, 1);
        continue;
      }
      const look = SHOTS[kind] || DEFAULT_SHOT;
      // a shot in the air casts a shadow, away from the sun by its height
      if (head.y > 1) {
        place(head.x + head.y * AIR_SHADOW[0], head.z + head.y * AIR_SHADOW[1]);
        ctx.globalAlpha = 0.2;
        ctx.fillStyle = '#000';
        ctx.beginPath();
        ctx.arc(0, 0, Math.max(0.5, (look.length || look.size || look.head * 2) * 0.4), 0, Math.PI * 2);
        ctx.fill();
        ctx.globalAlpha = 1;
      }
      SHOT_STYLES[look.style](p, head, look);
    }
  }

  // Where a shot was `ago` seconds since, and the facing it flies on.
  function flight(p, head, ago) {
    const back = projectileAt(p, Math.max(p.from - 1, tau - ago * TPS)) || head;
    const facing = (Math.atan2(head.x - back.x, head.z - back.z) * 1800) / Math.PI;
    return [back, facing];
  }
  function streak(from, to, colour, tail, width, alpha = 1) {
    screen();
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = alpha;
    ctx.lineCap = 'round';
    const start = project(from.x,from.z,from.y), end = project(to.x,to.z,to.y);
    const g = ctx.createLinearGradient(start.x,start.y,end.x,end.y);
    g.addColorStop(0, tail);
    g.addColorStop(1, colour);
    ctx.strokeStyle = g;
    ctx.lineWidth = Math.max(1, width * view.s);
    ctx.beginPath();
    ctx.moveTo(start.x,start.y);
    ctx.lineTo(end.x,end.y);
    ctx.stroke();
    ctx.restore();
  }
  // A trail of smoke puffs behind a shot, older puffs wider and fainter.
  function smokeTrail(p, head, scale) {
    for (let j = 1; j <= 5; j++) {
      const at = projectileAt(p, Math.max(p.from - 1, tau - j * 1.6));
      if (!at || at === head) continue;
      place(at.x,at.z,0,1,at.y);
      ctx.globalAlpha = 0.16 * (1 - j / 6);
      ctx.fillStyle = '#c8c8c8';
      ctx.beginPath();
      ctx.arc(0, 0, scale * (0.8 + j * 0.45), 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
  }
  function drawFlamePuffs(head, tail, look, seed, fade = 1) {
    const rnd = random(seed + Math.floor(tau * 3));
    for (let j = 0; j < 6; j++) {
      const f = j / 6;
      const x = head.x + (tail.x - head.x) * f + (rnd() - 0.5) * look.size * 0.3;
      const z = head.z + (tail.z - head.z) * f + (rnd() - 0.5) * look.size * 0.3;
      place(x,z,0,1,head.y+(tail.y-head.y)*f);
      Sprites.glow(ctx, 0, 0, look.size * (0.5 + f * 0.6), j < 2 ? '#fff1b0' : look.colour, 0.75 * (1 - f * 0.7) * fade);
    }
  }
  const SHOT_STYLES = {
    bolt(p, head, look) {
      const [tail] = flight(p, head, look.trail / 40 / TPS);
      const far = look.tail ? look.tail.replace('#', '') : null;
      streak(tail, head, look.colour, far ? `rgba(${parseInt(far.slice(0, 2), 16)},${parseInt(far.slice(2, 4), 16)},${parseInt(far.slice(4, 6), 16)},0)` : 'rgba(255,255,255,0)', look.width);
      if (look.tail) streak(tail, head, look.tail, 'rgba(255,255,255,0)', look.width * 0.45, 0.8);
      place(head.x,head.z,0,1,head.y);
      Sprites.glow(ctx, 0, 0, look.head * 3, look.core || look.colour, 1);
      ctx.fillStyle = '#ffffff';
      ctx.beginPath();
      ctx.arc(0, 0, look.head * 0.5, 0, Math.PI * 2);
      ctx.fill();
    },
    shell(p, head, look) {
      const [tail, facing] = flight(p, head, 0.25);
      if (look.smoke) smokeTrail(p, head, look.smoke);
      streak(tail, head, look.sparks, 'rgba(255,255,255,0)', 0.35);
      place(head.x,head.z,facing,1,head.y);
      Sprites.glow(ctx, 0, 0, look.head * 2.4, look.colour, 0.9);
      ctx.fillStyle = '#3a3f47';
      ctx.beginPath();
      ctx.ellipse(0, 0, look.head * 0.32, look.head * 0.62, 0, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = look.colour;
      ctx.beginPath();
      ctx.ellipse(0, -look.head * 0.3, look.head * 0.2, look.head * 0.25, 0, 0, Math.PI * 2);
      ctx.fill();
    },
    missile(p, head, look) {
      const [, facing] = flight(p, head, 0.3);
      smokeTrail(p, head, look.smoke);
      const L = look.length, W = look.width;
      place(head.x,head.z,facing,1,head.y);
      Sprites.glow(ctx, 0, L * 0.55, W * 2.2, look.flame, 0.9);
      ctx.fillStyle = '#d9dde3';
      ctx.strokeStyle = '#0a0c0f';
      ctx.lineWidth = 0.12;
      ctx.beginPath();
      ctx.moveTo(0, -L / 2);
      ctx.lineTo(W / 2, -L / 2 + W);
      ctx.lineTo(W / 2, L / 2);
      ctx.lineTo(-W / 2, L / 2);
      ctx.lineTo(-W / 2, -L / 2 + W);
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = TEAMS[p.team] ? TEAMS[p.team].accent : '#888';
      ctx.fillRect(-W / 2, -L / 2 + W, W, W * 0.5);
      ctx.fillStyle = '#3a3f47';
      for (const s of [-1, 1]) {
        ctx.beginPath();
        ctx.moveTo(s * W / 2, L / 2 - W);
        ctx.lineTo(s * W * 1.1, L / 2);
        ctx.lineTo(s * W / 2, L / 2);
        ctx.closePath();
        ctx.fill();
      }
    },
    flame(p, head, look) {
      const [tail] = flight(p, head, FLAME_LOOKBACK_SECONDS);
      drawFlamePuffs(head, tail, look, p.id * 13);
    },
    orb(p, head, look) {
      const [tail] = flight(p, head, 0.15);
      streak(tail, head, look.ring, 'rgba(255,255,255,0)', look.size * 0.25, 0.7);
      place(head.x,head.z,0,1,head.y);
      Sprites.glow(ctx, 0, 0, look.size * 1.4, look.colour, 0.9);
      ctx.strokeStyle = look.ring;
      ctx.lineWidth = Math.max(0.15, look.size * 0.06);
      ctx.beginPath();
      ctx.arc(0, 0, look.size * 0.45, tau * 0.7, tau * 0.7 + Math.PI * 1.4);
      ctx.stroke();
      ctx.fillStyle = '#ffffff';
      ctx.beginPath();
      ctx.arc(0, 0, look.size * 0.18, 0, Math.PI * 2);
      ctx.fill();
    },
  };

  function shieldAt(sh, tau2) {
    const s = slot(sh, tau2);
    if (!s) return null;
    const [i, f] = s;
    return {
      x: lerp(sh.X, i, f, sh.n), z: lerp(sh.Z, i, f, sh.n), r: lerp(sh.Rad, i, f, sh.n),
      e: sh.E[i], max: sh.Emax[i], active: sh.Act[i] > 0,
    };
  }

  function drawShields() {
    for (const sh of shields) {
      const s = shieldAt(sh, tau);
      if (!s) continue;
      const T = TEAMS[sh.team] || TEAMS[0];
      const frac = s.max > 0 ? Math.max(0, Math.min(1, s.e / s.max)) : 0;
      if (sh.source === 'contraption') {
        place(s.x, s.z);
        Sprites.shieldGenerator(ctx, T, tau / TPS);
      }
      screen();
      const {x:cx,y:cy} = project(s.x,s.z);
      if (camera) {
        ctx.save();
        ctx.translate(cx,cy);
        ctx.scale(1,camera.rise);
        ctx.translate(-cx,-cy);
      }
      const r = s.r * view.s;
      ctx.save();
      if (!s.active) {
        ctx.setLineDash([6, 6]);
        ctx.strokeStyle = `rgba(${T.rgb},0.3)`;
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.arc(cx, cy, r, 0, Math.PI * 2);
        ctx.stroke();
        ctx.restore();
        if (camera) ctx.restore();
        continue;
      }
      const g = ctx.createRadialGradient(cx, cy, r * 0.2, cx, cy, r);
      g.addColorStop(0, `rgba(${T.rgb},0.02)`);
      g.addColorStop(0.85, `rgba(${T.rgb},${0.05 + 0.07 * frac})`);
      g.addColorStop(1, `rgba(${T.rgb},${0.12 + 0.16 * frac})`);
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.fill();
      // the hexagonal skin
      ctx.clip();
      ctx.strokeStyle = `rgba(${T.rgb},${0.05 + 0.06 * frac})`;
      ctx.lineWidth = 1;
      const hex = 7 * view.s;
      if (hex > 4) {
        ctx.beginPath();
        const h = hex * Math.sqrt(3) / 2;
        for (let row = -Math.ceil(r / h) - 1; row <= Math.ceil(r / h) + 1; row++) {
          for (let col = -Math.ceil(r / (hex * 3)) - 1; col <= Math.ceil(r / (hex * 3)) + 1; col++) {
            const hx = cx + col * hex * 3 + (row % 2 ? hex * 1.5 : 0);
            const hy = cy + row * h;
            for (let k = 0; k < 6; k++) {
              const a = (k * Math.PI) / 3;
              const px = hx + Math.cos(a) * hex;
              const py = hy + Math.sin(a) * hex;
              if (k === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
            }
            ctx.closePath();
          }
        }
        ctx.stroke();
      }
      ctx.restore();
      const shimmer = 0.5 + 0.2 * Math.sin(tau / TPS * 2 + sh.id);
      ctx.strokeStyle = `rgba(${T.rgb},${(0.35 + 0.45 * frac) * shimmer + 0.15})`;
      ctx.lineWidth = Math.max(1, 0.5 * view.s);
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.stroke();
      // energy left, as an arc on the rim
      ctx.strokeStyle = `rgba(${T.rgb},0.9)`;
      ctx.lineWidth = Math.max(2, 0.9 * view.s);
      ctx.beginPath();
      ctx.arc(cx, cy, r + Math.max(3, 1.2 * view.s), -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * frac);
      ctx.stroke();
      if (camera) ctx.restore();
    }
  }

  // ---------------------------------------------------------- the effects
  function burst(x, z, age, life, radius, colour, seed, debris = 0) {
    if (age < 0 || age > life) return;
    const k = age / life;
    place(x, z);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    const core = radius * (0.4 + 0.8 * Sprites.ease(Math.min(1, k * 3)));
    const g = ctx.createRadialGradient(0, 0, 0, 0, 0, core);
    g.addColorStop(0, `rgba(255,255,240,${1 - k})`);
    g.addColorStop(0.35, colour);
    g.addColorStop(1, 'rgba(0,0,0,0)');
    ctx.globalAlpha = Math.max(0, 1 - k * 1.1);
    ctx.fillStyle = g;
    ctx.beginPath();
    ctx.arc(0, 0, core, 0, Math.PI * 2);
    ctx.fill();
    ctx.globalAlpha = Math.max(0, 0.8 - k);
    ctx.strokeStyle = colour;
    ctx.lineWidth = radius * 0.12 * (1 - k);
    ctx.beginPath();
    ctx.arc(0, 0, radius * (0.6 + 1.6 * k), 0, Math.PI * 2);
    ctx.stroke();
    if (debris) {
      const rnd = random(seed);
      ctx.fillStyle = '#ffd9a0';
      ctx.globalAlpha = Math.max(0, 1 - k);
      for (let i = 0; i < debris; i++) {
        const a = rnd() * Math.PI * 2;
        const v = radius * (1 + rnd() * 2.2);
        const d = v * Sprites.ease(Math.min(1, k * 1.5));
        const sz = radius * 0.06 * (1 + rnd());
        ctx.fillRect(Math.sin(a) * d - sz / 2, -Math.cos(a) * d - sz / 2, sz, sz);
      }
    }
    ctx.restore();
  }

  function smoke(x, z, age, life, radius, seed) {
    if (age < 0 || age > life) return;
    const k = age / life;
    const rnd = random(seed + 99);
    place(x, z);
    for (let i = 0; i < 5; i++) {
      const a = rnd() * Math.PI * 2;
      const d = radius * 0.6 * rnd() * (0.4 + k);
      const r = radius * (0.5 + 0.9 * k) * (0.6 + rnd() * 0.5);
      ctx.globalAlpha = 0.35 * (1 - k);
      ctx.fillStyle = '#2b2b2e';
      ctx.beginPath();
      ctx.arc(Math.sin(a) * d, -Math.cos(a) * d - k * radius * 0.6, r, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
  }

  // A weapon that strikes at range without a projectile draws its blow from
  // the attacker to the target, after the effect the game plays for it:
  //   lightning: a jagged arc (FX_TeslaCrab_Attack, FX_ThunderboltAttack:
  //              lightning #3b5ad9 and #6d83dd, electric #77fffc);
  //   laser:     a straight beam over a glow (efx_2013_mech_rongdian_rays:
  //              rings #3f78ff; efx_2014_mech_gangqiu_RayEffect: white);
  //   control:   a beam and a chain (ControllBeam: #0021ff, #3200ff, chain
  //              #ff00a0);
  //   sweep:     a violet ray (Kraken_Laser: trails #bc35ff, #ac88ff).
  const BEAMS = {
    vortex: { style: 'lightning', outer: '#6d83dd', inner: '#e8f6ff', end: '#77fffc', width: 1.0, life: 0.25 },
    raiden: { style: 'lightning', outer: '#3b5ad9', inner: '#e8f6ff', end: '#77fffc', width: 1.8, life: 0.35 },
    melting_point: { style: 'laser', outer: '#3f78ff', inner: '#ffffff', width: 2.4, life: 0.3 },
    steel_ball: { style: 'laser', outer: '#ffffff', inner: '#ffffff', width: 1.0, life: 0.15 },
    hacker: { style: 'control', outer: '#3200ff', inner: '#9fb6ff', chain: '#ff00a0', width: 1.2, life: 0.5 },
    abyss: { style: 'laser', outer: '#bc35ff', inner: '#f1e0ff', width: 2.0, life: 0.4 },
  };
  function beam(from, to, age, look, seed) {
    if (age > look.life) return;
    const k = 1 - age / look.life;
    const ax = from.x, az = from.z, bx = to.x, bz = to.z;
    const len = Math.hypot(bx - ax, bz - az);
    const pts = [[ax, az]];
    if (look.style === 'lightning') {
      // a new jag every frame of the arc's life
      const rnd = random(seed * 31 + Math.floor(age * 30));
      const nx = -(bz - az) / (len || 1), nz = (bx - ax) / (len || 1);
      const steps = Math.max(2, Math.round(len / 3));
      for (let i = 1; i < steps; i++) {
        const f = i / steps;
        const off = (rnd() - 0.5) * 2.4;
        pts.push([ax + (bx - ax) * f + nx * off, az + (bz - az) * f + nz * off]);
      }
    }
    pts.push([bx, bz]);
    screen();
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    const path = () => {
      ctx.beginPath();
      pts.forEach(([x,z],i) => {
        const t = i / (pts.length-1);
        const at = project(x,z,(from.y || 0)*(1-t)+(to.y || 0)*t);
        if (i) ctx.lineTo(at.x,at.y);
        else ctx.moveTo(at.x,at.y);
      });
    };
    path();
    ctx.globalAlpha = 0.5 * k;
    ctx.strokeStyle = look.outer;
    ctx.lineWidth = Math.max(2, look.width * view.s);
    ctx.stroke();
    path();
    ctx.globalAlpha = k;
    ctx.strokeStyle = look.inner;
    ctx.lineWidth = Math.max(1, look.width * 0.3 * view.s);
    ctx.stroke();
    if (look.chain) {
      path();
      ctx.setLineDash([Math.max(2, view.s * 1.2), Math.max(2, view.s * 0.8)]);
      ctx.lineDashOffset = -age * 60 * view.s;
      ctx.strokeStyle = look.chain;
      ctx.lineWidth = Math.max(1, look.width * 0.35 * view.s);
      ctx.stroke();
      ctx.setLineDash([]);
    }
    ctx.restore();
    place(bx,bz,0,1,to.y);
    Sprites.glow(ctx, 0, 0, look.width * 2.5, look.end || look.outer, k);
    place(ax,az,0,1,from.y);
    Sprites.glow(ctx, 0, 0, look.width * 1.6, look.outer, k * 0.8);
  }

  function drawEffects(numbers) {
    const start = firstCue(tau - LONGEST_EFFECT);
    for (let i = start; i < cues.length; i++) {
      const c = cues[i];
      if (c.t > tau + 1) break;
      const age = (tau - c.t) / TPS;
      switch (c.k) {
        case 'battle_skill_resolved': {
          if (age < 0 || age > 0.9) break;
          const x = c.x / 100, z = c.z / 100;
          if (c.interrupted_by != null) shieldRipple(c.interrupted_by, x, z, age, c.seed);
          else if (c.radius > 0) splashRing(x, z, c.radius / 100, age, c.team === 0 ? '#74ceff' : '#ff897c');
          break;
        }
        case 'gone': {
          if (age < 0) break;
          const x = c.x / 100;
          const z = c.z / 100;
          if (c.s) {
            shieldRipple(c.s, x, z, age, c.seed);
            break;
          }
          if (c.intercepted) { burst(x, z, age, 0.35, 2.5, '#ffffff', c.seed, 6); break; }
          const kind = c.by ? c.by.kind : '';
          if (c.splash > 0 && kind !== 'arclight') splashRing(x, z, c.splash, age, splashColour(c.by));
          if (kind === 'sledgehammer') { smoke(x, z, age, 1.6, 4.5, c.seed); burst(x, z, age, 0.55, 5, '#ff8a2a', c.seed, 10); }
          else if (kind === 'anti_armor_turret') { smoke(x, z, age, 1.6, 4, c.seed); burst(x, z, age, 0.6, 4.5, '#ff7a2a', c.seed, 10); }
          else if (kind === 'arclight') arcSplash(x, z, age, c.seed, c.splash || ARCLIGHT_SPLASH);
          else if (kind === 'marksman') burst(x, z, age, 0.35, 3.2, Sprites.GLOW.marksman, c.seed, 6);
          else if (kind === 'wasp') burst(x, z, age, 0.3, 2.0, '#ffcf40', c.seed, 4);
          else {
            // the rest burst as their shot looks: a missile or a shell with
            // smoke, a ball of light in its own colour, fuel as fire
            const look = SHOTS[kind] || DEFAULT_SHOT;
            if (look.style === 'missile' || look.style === 'shell') {
              const r = look.style === 'missile' ? look.length * 0.7 : look.head * 3.5;
              smoke(x, z, age, 1.4, r, c.seed);
              burst(x, z, age, 0.5, r, '#ff9a3a', c.seed, 8);
            } else if (look.style === 'orb') burst(x, z, age, 0.45, look.size * 1.4, look.colour, c.seed, 8);
            else if (look.style === 'flame') burst(x, z, age, 0.5, look.size * 0.8, look.colour, c.seed, 6);
            else burst(x, z, age, 0.25, Math.max(1.6, look.head * 2.5), look.core || look.colour, c.seed, 3);
          }
          break;
        }
        case 'hit': {
          if (age < 0 || age > 0.9) break;
          if (c.p === undefined && c.by) {
            const by = ref(c.by);
            const at = placeOf(c.at, c.t);
            const from = placeOf(c.by, c.t);
            if (c.spin) {
              // a spin whirls about its unit, and rings what it reaches there
              if (c.whirl && from) whirlwind(from.x, from.z, c.ring || 0, age, c.seed);
              if (c.ring && from) splashRing(from.x, from.z, c.ring, age, '#ffc46b');
              break;
            }
            const mount = Sprites.weaponMuzzles(by?.kind, c.slot)?.[0];
            if (from && mount) {
              const offset = muzzleOffset(mount, unitAt(by, Math.min(Math.max(c.t, by.from), by.to)).turret);
              const k = unitScale(by, c.t);
              from.x += offset.x * k; from.z += offset.z * k;
            }
            if (by && at && from && BEAMS[by.kind]) beam(from, at, age, BEAMS[by.kind], c.seed);
            else if (by && at && by.what === 'unit') slash(at.x, at.z, age, by.kind, c.seed, by.team);
            if (c.ring && at) splashRing(at.x, at.z, c.ring, age, splashColour(by));
          }
          if (numbers) {
            const at = placeOf(c.at, c.t);
            if (at) numbers.push([at.x, at.z, age, c.n, c.seed, at.y]);
          }
          break;
        }
        case 'die': {
          if (age < 0) break;
          const u = c.unit;
          const r = Math.max(2.5, (u ? u.radius : 3) * 1.5);
          const x = c.x / 100;
          const z = c.z / 100;
          smoke(x, z, age, 2.4, r * 1.1, c.seed);
          burst(x, z, age, 0.9, r, '#ff9a3a', c.seed, 14);
          burst(x, z, age - 0.08, 0.6, r * 0.6, '#fff1b0', c.seed + 1);
          break;
        }
        case 'fall': {
          if (age < 0) break;
          const b = c.building;
          const r = Math.max(6, b ? Math.max(b.width, b.depth) * 0.7 : 8);
          const x = c.x / 100;
          const z = c.z / 100;
          smoke(x, z, age, 3, r * 1.2, c.seed);
          for (let j = 0; j < 3; j++) {
            const rnd = random(c.seed * 7 + j);
            burst(x + (rnd() - 0.5) * r, z + (rnd() - 0.5) * r, age - j * 0.18, 1.1, r * (0.7 + 0.3 * rnd()), '#ff8f2e', c.seed + j, 12);
          }
          break;
        }
        case 'shield_down': {
          if (age < 0 || age > 1.2) break;
          const sh = ref(`s${c.s}`);
          const last = sh ? sh.n - 1 : 0;
          const r = sh ? sh.Rad[last] : 20;
          const T = TEAMS[sh ? sh.team : 0];
          screen();
          const k = age / 1.2;
          ctx.save();
          ctx.globalCompositeOperation = 'lighter';
          ctx.strokeStyle = `rgba(${T.rgb},${1 - k})`;
          ctx.lineWidth = Math.max(1, 1.5 * view.s * (1 - k));
          ctx.beginPath();
          const center = project(c.x/100,c.z/100);
          const radius = r * view.s * (1 + 0.15 * k);
          ctx.ellipse(center.x,center.y,radius,radius*(camera?.rise ?? 1),0,0,Math.PI*2);
          ctx.stroke();
          const rnd = random(c.seed);
          ctx.fillStyle = `rgba(${T.rgb},${0.8 * (1 - k)})`;
          for (let j = 0; j < 40; j++) {
            const a = rnd() * Math.PI * 2;
            const d = r * (0.9 + 0.35 * k * rnd());
            const point = project(c.x/100+Math.sin(a)*d,c.z/100+Math.cos(a)*d);
            ctx.fillRect(point.x-2,point.y-2,4,4);
          }
          ctx.restore();
          break;
        }
        default:
      }
    }
  }

  function shieldRipple(id, x, z, age, seed) {
    const life = 0.6;
    if (age > life) return;
    const sh = ref(`s${id}`);
    const T = TEAMS[sh ? sh.team : 0];
    const k = age / life;
    place(x, z);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 1 - k;
    ctx.strokeStyle = `rgba(${T.rgb},1)`;
    ctx.lineWidth = 0.5;
    for (let j = 0; j < 2; j++) {
      ctx.beginPath();
      const r = 2 + 9 * Sprites.ease(Math.min(1, k + j * 0.25));
      for (let h = 0; h < 6; h++) {
        const a = (h * Math.PI) / 3 + seed;
        const px = Math.cos(a) * r;
        const py = Math.sin(a) * r;
        if (h === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
      }
      ctx.closePath();
      ctx.stroke();
    }
    Sprites.glow(ctx, 0, 0, 5, `rgba(${T.rgb},1)`, 1 - k);
    ctx.restore();
  }

  // The ground a splash covers, its radius the one its weapon's skill held
  // when it fired: an edge running out to it, then holding as it and a
  // faint wash inside it fade. A dark line under the edge lets it read over
  // a white hull as well as the ground.
  function splashRing(x, z, radius, age, colour) {
    const life = 0.6;
    if (age < 0 || age > life) return;
    const out = Sprites.ease(Math.min(1, age / 0.15));
    const fade = 1 - Sprites.ease(age / life);
    const r = radius * (0.25 + 0.75 * out);
    place(x, z);
    ctx.save();
    ctx.globalAlpha = 0.35 * fade;
    ctx.lineWidth = 0.9;
    ctx.strokeStyle = '#0b0d10';
    ctx.beginPath();
    ctx.arc(0, 0, r, 0, Math.PI * 2);
    ctx.stroke();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 0.14 * fade;
    ctx.fillStyle = colour;
    ctx.fill();
    ctx.globalAlpha = 0.9 * fade;
    ctx.lineWidth = 0.4;
    ctx.strokeStyle = colour;
    ctx.stroke();
    ctx.restore();
  }
  // A Rhino's Whirlwind about it, out to `radius`, after
  // efx_2018_mech_xiniu_rotate: a warm swirl (#ffe1b0 at 0.39) turning for
  // 0.75 s, white blade arcs cutting round it clockwise for 0.58 s, orange
  // sparks (#ffa13a) flung out for a second.
  function whirlwind(x, z, radius, age, seed) {
    if (age < 0 || age > 1) return;
    const r = Math.max(radius, 8);
    const rnd = random(seed);
    place(x, z);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    if (age < 0.75) {
      const k = age / 0.75;
      const fade = 1 - Sprites.ease(k);
      const g = ctx.createRadialGradient(0, 0, r * 0.15, 0, 0, r * (0.6 + 0.4 * Sprites.ease(Math.min(1, k * 4))));
      g.addColorStop(0, 'rgba(255,225,176,0.39)');
      g.addColorStop(0.7, 'rgba(255,225,176,0.18)');
      g.addColorStop(1, 'rgba(255,225,176,0)');
      ctx.globalAlpha = fade;
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(0, 0, r, 0, Math.PI * 2);
      ctx.fill();
      // the swirl's arms, curling out as it turns
      ctx.strokeStyle = '#ffe1b0';
      ctx.lineCap = 'round';
      const turn = age * 14;
      for (let i = 0; i < 6; i++) {
        const a0 = turn + (i * Math.PI) / 3;
        ctx.globalAlpha = 0.35 * fade;
        ctx.lineWidth = r * 0.05;
        ctx.beginPath();
        for (let j = 0; j <= 12; j++) {
          const f = j / 12;
          const a = a0 + f * 1.6;
          const d = r * (0.2 + 0.75 * f);
          if (j === 0) ctx.moveTo(Math.sin(a) * d, -Math.cos(a) * d);
          else ctx.lineTo(Math.sin(a) * d, -Math.cos(a) * d);
        }
        ctx.stroke();
      }
    }
    if (age < 0.58) {
      // the blades: white arcs at their own radii, sweeping on clockwise
      const k = age / 0.58;
      const fade = 1 - k;
      ctx.strokeStyle = '#ffffff';
      ctx.lineCap = 'round';
      for (let i = 0; i < 8; i++) {
        const d = r * (0.45 + 0.5 * rnd());
        const a = rnd() * Math.PI * 2 + age * 16;
        const span = 0.6 + 0.6 * rnd();
        ctx.globalAlpha = (i % 4 === 1 ? 0.5 : 1) * fade;
        ctx.lineWidth = Math.max(0.3, r * 0.035 * fade);
        ctx.beginPath();
        ctx.arc(0, 0, d, a - Math.PI / 2 - span, a - Math.PI / 2);
        ctx.stroke();
      }
    }
    // sparks thrown out from the blades' edge
    ctx.fillStyle = '#ffa13a';
    for (let i = 0; i < 24; i++) {
      const a = rnd() * Math.PI * 2;
      const d = r * (0.4 + 0.5 * rnd()) + age * (5 + 10 * rnd());
      ctx.globalAlpha = Math.max(0, 1 - age);
      const sz = 0.5 * (1 - age * 0.5);
      ctx.fillRect(Math.sin(a) * d - sz / 2, -Math.cos(a) * d - sz / 2, sz, sz);
    }
    ctx.restore();
  }

  // A splash takes its weapon's colour: its shot's, its beam's, else its
  // side's.
  function splashColour(by) {
    if (!by) return '#ffe08a';
    const shot = SHOTS[by.kind];
    if (shot) return shot.core || shot.colour || shot.flame;
    const beamLook = BEAMS[by.kind];
    if (beamLook) return beamLook.outer;
    return (TEAMS[by.team] || TEAMS[0]).accent;
  }

  // An Arclight's shot bursting where it lands, after
  // efx_2016_mech_huguang_behit: a white flash in a wide dark-red glow
  // (#804040), white rings running out over its splash, pink sparks
  // (#ffaeae) thrown outward and grey smoke left behind.
  function arcSplash(x, z, age, seed, radius) {
    if (age < 3) smoke(x, z, age, 3, radius * 0.8, seed);
    const life = 0.5;
    if (age > life) return;
    const k = age / life;
    const out = Sprites.ease(Math.min(1, age / 0.25));
    const fade = 1 - Sprites.ease(k);
    const rnd = random(seed);
    place(x, z);
    Sprites.glow(ctx, 0, 0, radius * 1.6, '#804040', 0.8 * fade);
    Sprites.glow(ctx, 0, 0, radius * 0.7, '#ffffff', age < 0.2 ? 1 - age / 0.2 : 0);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.strokeStyle = '#ffffff';
    for (const [scale, width] of [[1, 0.5], [0.55, 0.3]]) {
      ctx.globalAlpha = fade * 0.9;
      ctx.lineWidth = width;
      ctx.beginPath();
      ctx.arc(0, 0, radius * scale * (0.3 + 0.7 * out), 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.strokeStyle = '#ffaeae';
    ctx.lineCap = 'round';
    ctx.lineWidth = 0.25;
    for (let j = 0; j < 10; j++) {
      const a = rnd() * Math.PI * 2;
      const d0 = radius * (0.2 + 0.9 * out) * (0.6 + 0.4 * rnd());
      ctx.globalAlpha = fade;
      ctx.beginPath();
      ctx.moveTo(Math.sin(a) * d0, -Math.cos(a) * d0);
      ctx.lineTo(Math.sin(a) * (d0 + 1.6), -Math.cos(a) * (d0 + 1.6));
      ctx.stroke();
    }
    ctx.restore();
  }

  // A melee blow where it landed: a rhino's blade cuts an arc, a crawler's
  // drill throws sparks, a sandworm's jaws snap shut with 3-claw arcs.
  function slash(x, z, age, kind, seed, team) {
    const bite = ACTIONS[kind]?.biteScale;
    const life = bite ? 0.4 : 0.3;
    if (age > life) return;
    const k = age / life;
    place(x, z, (seed * 1373) % 3600);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 1 - k;
    const glow = Sprites.GLOW[kind] || '#ffffff';
    if (kind === 'rhino') {
      ctx.strokeStyle = glow;
      ctx.lineWidth = 1.2 * (1 - k);
      ctx.beginPath();
      ctx.arc(0, 0, 5 + 3 * k, -2.2, -0.6);
      ctx.stroke();
      ctx.strokeStyle = '#ffffff';
      ctx.lineWidth = 0.4 * (1 - k);
      ctx.stroke();
    } else if (bite) {
      const sc = bite;
      const rnd = random(seed);
      // efx_2023_sandworm_attack: expanding bite shockwave, three 120-degree
      // saw-claw arcs, and flying amber stone sparks
      ctx.strokeStyle = '#ffa347';
      ctx.lineWidth = 1.1 * sc * (1 - k);
      ctx.beginPath();
      ctx.arc(0, 0, (2.2 + 6.4 * Sprites.ease(k)) * sc, 0, Math.PI * 2);
      ctx.stroke();
      for (let i = 0; i < 3; i++) {
        const a = (i * Math.PI * 2) / 3;
        ctx.strokeStyle = i === 0 ? glow : '#ffd38a';
        ctx.lineWidth = 0.85 * sc * (1 - k);
        ctx.beginPath();
        ctx.arc(Math.cos(a) * 1.8 * sc, Math.sin(a) * 1.8 * sc, (3.2 + 3.0 * k) * sc, a - 0.55, a + 0.55);
        ctx.stroke();
      }
      ctx.strokeStyle = '#ffbb66';
      ctx.lineWidth = 0.25 * sc;
      ctx.beginPath();
      for (let j = 0; j < 7; j++) {
        const a = rnd() * Math.PI * 2;
        const d = (1.0 + 4.8 * k * (0.4 + rnd())) * sc;
        ctx.moveTo(Math.cos(a) * d * 0.45, Math.sin(a) * d * 0.45);
        ctx.lineTo(Math.cos(a) * d, Math.sin(a) * d);
      }
      ctx.stroke();
    } else {
      const rnd = random(seed);
      ctx.strokeStyle = glow;
      ctx.lineWidth = 0.18;
      ctx.beginPath();
      for (let j = 0; j < 6; j++) {
        const a = rnd() * Math.PI * 2;
        const d = 0.6 + 2.4 * k * (0.5 + rnd());
        ctx.moveTo(Math.sin(a) * d * 0.4, -Math.cos(a) * d * 0.4);
        ctx.lineTo(Math.sin(a) * d, -Math.cos(a) * d);
      }
      ctx.stroke();
    }
    Sprites.glow(ctx, 0, 0, ACTIONS[kind]?.biteGlow ?? 3, glow, 1 - k);
    ctx.restore();
  }

  // ----------------------------------------------------------- overlays
  function drawBars(bars) {
    if (!options.life) return;
    screen();
    for (const [x, z, r, life, max, team, building, height] of bars) {
      const w = Math.max(building ? 26 : 14, Math.min(60, r * 2 * view.s));
      const h = building ? 4 : 3;
      const anchor = project(x,z,height);
      const px = anchor.x - w / 2;
      const py = anchor.y - r * view.s - (building ? 10 : 7);
      const frac = Math.max(0, Math.min(1, life / max));
      ctx.fillStyle = 'rgba(0,0,0,0.6)';
      ctx.fillRect(px - 1, py - 1, w + 2, h + 2);
      ctx.fillStyle = frac > 0.5 ? TEAMS[team].accent : frac > 0.25 ? '#f2b33d' : '#ff5a4a';
      ctx.fillRect(px, py, w * frac, h);
    }
  }

  function drawNumbers(numbers) {
    screen();
    ctx.save();
    ctx.textAlign = 'center';
    ctx.font = '600 11px system-ui, sans-serif';
    for (const [x, z, age, n, seed, y] of numbers) {
      const anchor = project(x,z,y);
      const k = age / 0.9;
      const jitter = ((seed * 37) % 11) - 5;
      ctx.globalAlpha = 1 - k * k;
      ctx.fillStyle = '#000';
      ctx.fillText(String(n), anchor.x + jitter + 1, anchor.y - 10 - k * 22 + 1);
      ctx.fillStyle = '#ffe9a8';
      ctx.fillText(String(n), anchor.x + jitter, anchor.y - 10 - k * 22);
    }
    ctx.restore();
  }

  // ---------------------------------------------------------------- frame
  function frame() {
    if (camera && !leadIn.sized3d) fitFormations();
    Sprites.setScale(1 / (view.s * view.dpr));
    const leadState = LeadIn.sample(leadIn, cursor);
    drawGround();
    if (!leadState) {
      drawDecals();
      drawTerrains();
      place(0, 0);
      for (const d of deployments) SkillPreview.draw(ctx, d, tau, TPS, TEAMS[d.team], view.s);
      for (const d of deployments) SkillPreview.drawStrike(ctx, d, tau, TPS, TEAMS[d.team], view.s);
    }
    const bars = [];
    const numbers = options.damage ? [] : null;
    drawBuildings(bars);
    if (leadState) {
      const h = leadHelpers();
      LeadIn.draw(ctx, leadState, h, false);
      drawShields();
      LeadIn.draw(ctx, leadState, h, true);
      if (camera) renderer.paint(ctx,camera);
      screen();
      LeadIn.drawOverlay(ctx, leadState, h);
      if (ctx === canvasCtx) syncDeployTechs(leadState, h.ui, 1);
    } else {
      if (ctx === canvasCtx) {
        const fadeTicks = Math.max(1, Math.round(0.4 * TPS));
        const combatFade = leadIn.active && cursor < 1 + fadeTicks
          ? Math.max(0, 1 - Math.max(0, cursor - 1) / fadeTicks)
          : 0;
        syncDeployTechs(null, HudFrame.uiScale(naturalFitScale()), combatFade);
      }
      drawUndergroundWakes();
      drawUnits(false, bars);
      if (camera) {
        drawUnits(true,bars);
        renderer.paint(ctx,camera);
      }
      drawShields();
      drawProjectiles();
      drawEffects(numbers);
      if (!camera) drawUnits(true, bars);
      drawTerrains(true);
      screen();
    }
    drawBars(bars);
    if (!leadState && numbers) drawNumbers(numbers);
    if (!leadState) drawHover();
    if(cursor>LAST) {
      const targets=coreViews.map(v=>{
        const r=v.track.getBoundingClientRect();
        return {x:r.left,y:r.top,w:r.width,h:r.height};
      });
      ScoreSettlement.draw(ctx,settlement,(cursor-LAST)/TPS,
        p=>camera ? project(p.x/100,p.z/100,p.y/100) : ({x:sx(p.x/100),y:sy(p.z/100)-p.y/100*view.s}),targets,TEAMS,view.w,view.h,
        HudFrame.uiScale(naturalFitScale()));
    }
  }

  // --------------------------------------------------------------- the HUD
  const clock = document.getElementById('clock');
  const seek = document.getElementById('seek');
  const playButton = document.getElementById('play');
  const coreViews = [0,1].map(i=>({
    panel:document.getElementById(`core-${i}`),
    frame:document.getElementById(`core-frame-${i}`),
    name:document.getElementById(`core-name-${i}`),
    value:document.getElementById(`core-value-${i}`),
    track:document.getElementById(`core-track-${i}`),
    fill:document.getElementById(`core-fill-${i}`),
  }));
  function resizeHud() {
    const scale=HudFrame.uiScale(naturalFitScale());
    document.getElementById('scoreboard').style.setProperty('--hud-scale',String(scale));
    for(const side of [0,1])document.getElementById(`unit-roster-${side}`).style.setProperty('--hud-scale',String(scale));
    for(const side of [0,1])document.getElementById(`arsenal-${side}`).style.setProperty('--hud-scale',String(scale));
    for(const side of [0,1])document.getElementById(`deploy-panel-${side}`).style.setProperty('--hud-scale',String(scale));
    for (const [i,v] of coreViews.entries()) {
      const width=Math.max(80,v.panel.getBoundingClientRect().width/scale);
      const cards=v.panel.querySelector('.core-cards');
      const shape=HudFrame.outline(width,cards.offsetWidth);
      cards.style.transform=`scale(${shape.cardScale})`;
      v.frame.setAttribute('viewBox',`0 0 ${width} 56`);
      v.frame.innerHTML=HudFrame.border(width,`core-border-${i}`,shape);
    }
    const middle=document.getElementById('battle-frame');
    const width=Math.max(80,document.getElementById('battle-clock').getBoundingClientRect().width/scale);
    middle.setAttribute('viewBox',`0 0 ${width} 30`);
    middle.innerHTML=HudFrame.center(width);
  }
  if(typeof ResizeObserver!=='undefined') {
    const observer=new ResizeObserver(resizeHud);
    coreViews.forEach(v=>{
      observer.observe(v.panel);
      observer.observe(v.panel.querySelector('.core-cards'));
    });
    observer.observe(document.getElementById('battle-clock'));
  }
  function renderTowerCards(core,side){
    const icon=(group,id)=>`<img src="${towerAssets.images[towerAssets[group][id]]}" alt="" draggable="false">`;
    const data=core.tower_cards||{energy:[],blueprints:[]};
    const active=(rows,id)=>rows.some(row=>row.id===id&&row.active===true);
    const attack=active(data.blueprints,401)?2:active(data.blueprints,4)?1:0;
    const defense=active(data.blueprints,501)?2:active(data.blueprints,5)?1:0;
    const cards=document.getElementById(`core-${side}`).querySelector('.core-cards');
    cards.querySelectorAll('.tower-menu').forEach(menu=>menu.remove());
    for(const kind of ['energy','blueprints']){
      const rows=data[kind],menu=document.createElement('div');menu.className='tower-menu';
      const button=document.createElement('button');button.type='button';button.className=`tower-summary ${kind}`;
      const title=kind==='energy'?'Energy Tower skills':'Research Center blueprints';
      button.setAttribute('aria-label',kind==='energy'?`${title}: Enhanced Range ${active(rows,5)?'active':'inactive'}, High Mobility ${active(rows,6)?'active':'inactive'}`:`${title}: attack level ${attack}, defense level ${defense}`);
      button.setAttribute('aria-controls',`tower-list-${kind}-${side}`);
      if(kind==='energy'){
        button.innerHTML=[5,6].map(id=>`<span class="tower-symbol ${active(rows,id)?'active':''}">${icon('energy',id)}</span>`).join('');
      }else{
        button.innerHTML=[[4,attack],[5,defense]].map(([id,level])=>`<span class="tower-symbol ${level?'active':''}">${icon('blueprints',level===2?(id===4?401:501):id)}</span>`).join('');
      }
      const list=document.createElement('section');list.id=`tower-list-${kind}-${side}`;list.className='officer-list tower-list';list.setAttribute('aria-label',title);
      const heading=document.createElement('h3');heading.textContent=title;list.append(heading);
      for(const row of rows){
        const item=document.createElement('article');item.classList.toggle('active',row.active);
        const name=document.createElement('b');name.textContent=row.name;
        const label=document.createElement('span');label.className='tower-choice-name';label.innerHTML=icon(kind,row.id);label.append(name);
        const price=document.createElement('span');price.className='tower-price';
        price.setAttribute('aria-label',`${row.supply} supply`);
        const supplyIcon=document.getElementById(`supply-card-${side}`).querySelector('svg').cloneNode(true);
        const maskId=`tower-supply-${side}-${kind}-${row.id}`;
        supplyIcon.querySelector('mask').id=maskId;
        supplyIcon.querySelector('[mask]').setAttribute('mask',`url(#${maskId})`);
        supplyIcon.setAttribute('aria-hidden','true');
        const amount=document.createElement('span');amount.textContent=String(row.supply);
        price.append(supplyIcon,amount);
        item.append(label,price);list.append(item);
      }
      if(!rows.length){const empty=document.createElement('p');empty.textContent='No activations';list.append(empty);}
      menu.append(button,list);cards.insertBefore(menu,cards.querySelector('.supply-card'));
    }
  }
  function clearDeployTechs() {
    if (deployTechStrips.size) {
      deployTechStrips.clear();
      deployTechLayer.replaceChildren();
    }
    if (!deployTechLayer.hidden) deployTechLayer.hidden = true;
  }

  function syncDeployTechs(leadState, ui, combatAlpha = 1) {
    if (!leadState && combatAlpha <= 0.01) {
      clearDeployTechs();
      return;
    }
    const rawInfos = leadState
      ? leadState.formations.map((fs) => {
          const info = LeadIn.formationTechs(leadIn, leadState, fs);
          return info ? { ...info, key: fs.f.i } : null;
        }).filter(Boolean)
      : LeadIn.combatTechs(leadIn, (u) => unitAt(u, tau));
    if (!rawInfos.length) {
      clearDeployTechs();
      return;
    }
    const alphaScale = leadState ? 1 : combatAlpha;
    const badgeSize = Math.round(Math.max(14, Math.min(22, 17 * ui)));
    const activeKeys = new Set();
    for (const info of rawInfos) {
      const items = info.items.filter((item) => rosterAssets.images[rosterAssets.techs[item.id]?.icon]);
      if (!items.length) continue;
      activeKeys.add(info.key);
      const sig = items.map((x) => x.id).join(',');
      let entry = deployTechStrips.get(info.key);
      if (!entry) {
        const el = document.createElement('div');
        el.className = `deploy-formation-techs ${info.team ? 'red' : 'blue'}`;
        deployTechLayer.append(el);
        entry = { el, sig: '', badges: new Map(), size: 0, left: '', top: '', opacity: '' };
        deployTechStrips.set(info.key, entry);
      }
      if (entry.sig !== sig) {
        entry.sig = sig;
        entry.badges.clear();
        const nodes = [];
        for (const item of items) {
          const tech = rosterAssets.techs[item.id];
          const src = tech && rosterAssets.images[tech.icon];
          if (!src) continue;
          const badge = document.createElement('div');
          badge.className = 'deploy-formation-tech-badge';
          const img = document.createElement('img');
          img.src = src;
          img.alt = '';
          img.draggable = false;
          badge.append(img);
          entry.badges.set(item.id, badge);
          nodes.push(badge);
        }
        entry.el.replaceChildren(...nodes);
      }
      for (const item of items) {
        const badge = entry.badges.get(item.id);
        if (!badge) continue;
        badge.classList.toggle('new', item.isNew);
        badge.classList.toggle('charging', item.state === 'charging');
        badge.classList.toggle('activating', item.state === 'activating');
      }
      if (entry.size !== badgeSize) {
        entry.size = badgeSize;
        entry.el.style.setProperty('--deploy-tech-size', `${badgeSize}px`);
      }
      const anchor = project(info.anchor.x,info.anchor.z);
      const left = `${anchor.x.toFixed(1)}px`;
      const top = `${anchor.y.toFixed(1)}px`;
      const opacity = (info.alpha * alphaScale).toFixed(3);
      if (entry.left !== left) { entry.left = left; entry.el.style.left = left; }
      if (entry.top !== top) { entry.top = top; entry.el.style.top = top; }
      if (entry.opacity !== opacity) { entry.opacity = opacity; entry.el.style.opacity = opacity; }
    }
    for (const [idx, entry] of deployTechStrips) {
      if (!activeKeys.has(idx)) {
        entry.el.remove();
        deployTechStrips.delete(idx);
      }
    }
    deployTechLayer.hidden = deployTechStrips.size === 0;
  }

  const DEPLOY_COLLAPSED_ROWS = 5;
  function syncDeployToggle(st, total) {
    const showBar = total > DEPLOY_COLLAPSED_ROWS || st.expanded;
    st.bar.hidden = !showBar;
    if (!showBar) return;
    if (st.expanded) {
      st.toggle.textContent = `Less (${total}) \u25B4`;
      st.toggle.title = 'Show up to 5 actions';
    } else {
      st.toggle.textContent = `More (${DEPLOY_COLLAPSED_ROWS}/${total}) \u25BE`;
      st.toggle.title = 'Show more actions or scroll above';
    }
  }
  function pinDeployLogBottom(st) {
    st.log.scrollTop = st.log.scrollHeight;
  }
  const deployLogPanels = [0, 1].map((side) => {
    const panel = document.getElementById(`deploy-panel-${side}`);
    const log = document.getElementById(`deploy-log-${side}`);
    const bar = document.getElementById(`deploy-bar-${side}`);
    const toggle = document.getElementById(`deploy-toggle-${side}`);
    const st = { panel, log, bar, toggle, expanded: false, userBrowsing: false, count: 0 };
    log.addEventListener('scroll', () => {
      st.userBrowsing = (log.scrollHeight - log.clientHeight - log.scrollTop) > 10;
    });
    panel.addEventListener('mouseleave', () => {
      st.userBrowsing = false;
      pinDeployLogBottom(st);
    });
    toggle.addEventListener('click', () => {
      st.expanded = !st.expanded;
      panel.classList.toggle('expanded', st.expanded);
      toggle.setAttribute('aria-expanded', String(st.expanded));
      syncDeployToggle(st, st.count);
      if (!st.userBrowsing) pinDeployLogBottom(st);
    });
    if (typeof ResizeObserver === 'function') {
      new ResizeObserver(() => {
        if (!st.userBrowsing) pinDeployLogBottom(st);
      }).observe(log);
    }
    return st;
  });

  function syncDeployLog(side, leadState, playEntry) {
    const st = deployLogPanels[side];
    const log = st.log;
    const items = leadState ? leadState.done[side] : (leadIn && leadIn.active ? leadIn.tracks[side] : []);
    st.panel.hidden = !items.length;
    if (!items.length) {
      if (st.count) {
        st.count = 0;
        st.userBrowsing = false;
        log.replaceChildren();
      }
      st.bar.hidden = true;
      return;
    }
    const prevCount = st.count;
    while (log.children.length > items.length) log.lastElementChild.remove();
    items.forEach((e, idx) => {
      let li = log.children[idx];
      if (!li || li._entry !== e) {
        const info = LeadIn.describe(e, NAMES, rosterAssets.techs);
        li = document.createElement('li');
        li._entry = e;
        li._placeholder = info.placeholder;
        const tag = document.createElement('span');
        tag.className = 'deploy-tag';
        tag.textContent = info.tag;
        const label = document.createElement('span');
        label.className = 'deploy-label';
        label.textContent = info.label;
        li.append(tag, label);
        if (info.delta) {
          const d = document.createElement('span');
          d.className = 'deploy-delta';
          d.textContent = info.delta;
          li.append(d);
        }
        if (log.children[idx]) log.children[idx].replaceWith(li);
        else log.append(li);
      }
      const active = playEntry === e;
      const done = leadState ? (!active && leadState.completed[side].includes(e)) : true;
      const cls = (active ? 'active' : done ? 'done' : '') + (li._placeholder ? ' placeholder' : '');
      if (li.className !== cls) li.className = cls;
    });
    st.count = items.length;
    syncDeployToggle(st, items.length);
    if (!st.userBrowsing && (prevCount !== items.length || !st.panel.matches(':hover'))) {
      pinDeployLogBottom(st);
    }
  }

  function resetHud() {
    panelsVisibleUntil = -Infinity;
    clearDeployTechs();
    for (const st of deployLogPanels) {
      st.expanded = false;
      st.userBrowsing = false;
      st.count = 0;
      st.panel.classList.remove('expanded');
      st.toggle.setAttribute('aria-expanded', 'false');
      st.panel.hidden = true;
      st.bar.hidden = true;
      st.log.replaceChildren();
    }
    const tip=document.getElementById('roster-tooltip');tip.hidden=true;
    for(const side of [0,1])UnitRoster.render(document.getElementById(`roster-list-${side}`),data.rosters[side],rosterAssets,side,tip);
    for(const side of [0,1]){
      const width=Math.max(122,...data.rosters[side].map(entry=>UnitRoster.geometry(entry.techs.length).width));
      const arsenal=data.arsenals[side];
      const hasArsenal=Boolean(arsenal.skills.length||arsenal.equipment.length);
      document.getElementById(`arsenal-${side}`).style.setProperty('--roster-offset',String(width+20));
      document.getElementById(`deploy-panel-${side}`).style.setProperty('--deploy-offset',String(width+20+(hasArsenal?58:0)));
      ArsenalPanel.render(document.getElementById(`arsenal-content-${side}`),arsenal,arsenalAssets,side,tip);
    }
    seek.min = String(START);
    seek.max = String(END);
    document.getElementById('previous-round').disabled = roundIndex === 0;
    document.getElementById('next-round').disabled = roundIndex === rounds.length-1;
    document.getElementById('previous-round').hidden = rounds.length < 2;
    document.getElementById('next-round').hidden = rounds.length < 2;
    document.getElementById('battle-round').textContent=`Round ${data.round}`;
    for (const [i,v] of coreViews.entries()) {
      const core=data.cores[i];
      v.name.textContent=HudFrame.displayName(core.name);
      const length=Array.from(new Intl.Segmenter(undefined,{granularity:'grapheme'}).segment(v.name.textContent)).length;
      v.name.style.setProperty('--name-length',String(Math.max(1,length)));
      v.name.title=core.name;
      v.name.setAttribute('aria-label',core.name);
      const supply=document.getElementById(`supply-card-${i}`);
      const investment=core.supply+data.rosters[i].reduce((sum,row)=>sum+(row.investment_supply??0),0);
      document.getElementById(`supply-value-${i}`).textContent=`${core.supply}/${investment}`;
      supply.setAttribute('aria-label',`${core.name}: ${core.supply} supply available, ${investment} effective investment`);
      supply.title='Available supply / effective investment (available supply + held formation values + researched technology costs)';
      renderTowerCards(core,i);
      const officers=core.officers || [];
      const list=document.getElementById(`officer-list-${i}`);
      document.getElementById(`officer-count-${i}`).textContent=String(officers.length);
      document.getElementById(`officer-button-${i}`).setAttribute('aria-label',`${core.name}: ${officers.length} officers`);
      list.setAttribute('aria-label',`${core.name} officers`);
      list.replaceChildren();
      for(const officer of officers){
        const card=document.createElement('article');
        const name=document.createElement('h3');name.textContent=officer.name;
        const effect=document.createElement('p');effect.textContent=officer.effect;
        card.append(name,effect);list.append(card);
      }
      if(!officers.length){const empty=document.createElement('p');empty.textContent='No officers';list.append(empty);}
      v.panel.classList.toggle('unknown',core.begin===null || core.maximum===null);
      v.track.setAttribute('aria-label',`${core.name} reactor core`);
    }
  }
  resetHud();

  function pointerNearPanels(panels, side) {
    if (!panelPointer) return false;
    const {x,y} = panelPointer;
    // Use the fitted deployment bounds even after the camera moves or zooms.
    const left = side === 0;
    const boundary = left ? Math.min(...data.regions.map(r=>r.x0)) : Math.max(...data.regions.map(r=>r.x1));
    const edge = view.w/2 + boundary/100 * naturalFitScale();
    if (left ? x >= edge : x <= edge) return false;
    return panels.some(panel=>{
      const list = panel.firstElementChild;
      if (panel.hidden || !list.childElementCount) return false;
      const box = list.getBoundingClientRect();
      // The slide animates only X. Anchor the hit area to the resting column.
      const inner = left ? panel.offsetLeft + box.width : panel.offsetLeft + panel.offsetWidth - box.width;
      return y >= box.top && y < box.bottom && (left ? x < inner : x >= inner);
    });
  }

  function frameTime(frame) {
    const tenths = Math.round((frame - 1) * 10 / TPS);
    const sign = tenths < 0 ? '-' : '';
    const abs = Math.abs(tenths);
    return `${sign}${Math.floor(abs / 600)}:${((abs % 600) / 10).toFixed(1).padStart(4, '0')}`;
  }

  function updateHud() {
    const leadState = LeadIn.sample(leadIn, cursor);
    clock.textContent = `${frameTime(cursor)} / ${frameTime(END)}`;
    clock.title = leadState ? `Deploy ${Math.floor(cursor - START)} / ${leadIn.ticks}` : `Tick ${Math.floor(tau)} / ${LAST}`;
    document.getElementById('battle-time').textContent = frameTime(leadState ? cursor : tau);
    const ending=ScoreSettlement.sample(settlement,(cursor-LAST)/TPS);
    const sidePanels=[0,1].map(i=>[
      document.getElementById(`unit-roster-${i}`),
      document.getElementById(`arsenal-${i}`),
      document.getElementById(`deploy-panel-${i}`),
    ]);
    const focused=sidePanels.flat().some(panel=>panel.contains(document.activeElement));
    const hoveredDeploy=deployLogPanels.some(st=>!st.panel.hidden&&!st.panel.classList.contains('panels-hidden')&&st.panel.matches(':hover'));
    const now = performance.now();
    if (focused || hoveredDeploy || sidePanels.some((panels,i)=>pointerNearPanels(panels.slice(0,2),i))) panelsVisibleUntil = Infinity;
    else if (panelsVisibleUntil === Infinity) panelsVisibleUntil = now + PANEL_LINGER_MS;
    const hidePanels=!options.panels&&!leadState&&(cursor-1)/TPS>=3&&now>=panelsVisibleUntil;
    for (const [i,v] of coreViews.entries()) {
      const arsenal=data.arsenals[i];
      for(const panel of sidePanels[i]){
        if(hidePanels&&!panel.classList.contains('panels-hidden'))document.getElementById('roster-tooltip').hidden=true;
        panel.classList.toggle('panels-hidden',hidePanels);
        panel.inert=hidePanels;
        panel.setAttribute('aria-hidden',String(hidePanels));
      }
      document.getElementById(`arsenal-${i}`).hidden=!arsenal.skills.length&&!arsenal.equipment.length;
      const core=data.cores[i], known=core.begin!==null;
      const playEntry=leadState?.playing?.[i]?.entry||null;
      const supplyCard=document.getElementById(`supply-card-${i}`);
      const liveSupply=LeadIn.supplyAt(leadIn,leadState,i)??core.supply;
      const investment=core.supply+data.rosters[i].reduce((sum,row)=>sum+(row.investment_supply??0),0);
      document.getElementById(`supply-value-${i}`).textContent=`${liveSupply}/${investment}`;
      supplyCard.classList.toggle('deploy-active',Boolean(playEntry&&playEntry.spent>0));
      syncDeployLog(i,leadState,playEntry);
      const roster=document.getElementById(`roster-list-${i}`);
      const refreshTail=Math.round(0.6*TPS);
      for(const row of roster.querySelectorAll('.unit-drawer')){
        const kind=row.dataset.unitKind;
        row.classList.toggle('deploy-active',Boolean(playEntry&&(playEntry.unit===kind||playEntry.formations.some(f=>f.kind===kind))));
        let drawerRefresh=false;
        for(const tech of row.querySelectorAll('.unit-tech')){
          const id=Number(tech.dataset.techId);
          const taken=leadState?leadIn.tracks[i].find(e=>e.action==='upgrade_technology'&&e.unit===kind&&e.tech===id):null;
          const igniteAt=taken?taken.from+taken.ticks*0.45:0;
          const pending=Boolean(taken&&leadState.t<igniteAt);
          const refreshing=Boolean(taken&&leadState.t>=igniteAt&&leadState.t<taken.to+refreshTail);
          if(refreshing)drawerRefresh=true;
          tech.classList.toggle('deploy-pending',pending);
          tech.classList.toggle('deploy-active',Boolean(taken&&playEntry===taken&&leadState.t<igniteAt));
          tech.classList.toggle('deploy-refresh',refreshing);
        }
        row.classList.toggle('deploy-refresh',drawerRefresh);
        const invest=row.querySelector('.formation-investment');
        if(invest)invest.classList.toggle('deploy-refresh',drawerRefresh);
      }
      const damage=ending.damage[i];
      const value=known?core.begin-damage:null;
      v.fill.style.filter=`brightness(${1+ending.flash[i]*1.5})`;
      v.fill.style.width=known && core.maximum>0?`${Math.max(0,Math.min(100,100*value/core.maximum))}%`:'0%';
      v.value.textContent=known?String(value):'—';
      if (known && core.maximum!==null) {
        v.track.setAttribute('aria-valuemin',String(Math.min(0,value)));
        v.track.setAttribute('aria-valuemax',String(core.maximum));
        v.track.setAttribute('aria-valuenow',String(value));
      } else {
        v.track.removeAttribute('aria-valuenow');
        v.track.removeAttribute('aria-valuemax');
      }
    }
    seek.value = String(cursor);
    document.getElementById('seek-progress').style.width=`${100*(cursor-START)/Math.max(1,END-START)}%`;
    playButton.classList.toggle('playing',playing);
    playButton.setAttribute('aria-label',playing?'Pause':'Play');
  }

  // the timeline's marks: deployment steps and who died when
  function drawMarks() {
    const marks = document.getElementById('marks');
    const dpr = window.devicePixelRatio || 1;
    marks.width = Math.round(marks.clientWidth * dpr);
    marks.height = Math.round(marks.clientHeight * dpr);
    const c = marks.getContext('2d');
    c.scale(dpr, dpr);
    const w = marks.clientWidth;
    const h = marks.clientHeight;
    const total = Math.max(1, END - START);
    const xAt = (t) => ((t - START) / total) * w;
    if (leadIn.active) {
      const split = xAt(1);
      c.fillStyle = 'rgba(130,192,255,.12)';
      c.fillRect(0, 0, split, h);
      c.fillStyle = 'rgba(216,236,255,.55)';
      c.fillRect(split, 0, 1, h);
      const tall = Math.max(0, h / 2 - 2);
      for (const team of [0, 1]) {
        for (const e of leadIn.tracks[team]) {
          const x = xAt(e.from);
          const spanW = Math.max(1, (e.ticks / total) * w);
          const y = team === 0 ? h / 2 + 2 : h / 2 - 2 - tall;
          c.fillStyle = `rgba(${TEAMS[team].rgb},${LeadIn.ANIMATED.has(e.action) ? 0.25 : 0.14})`;
          c.fillRect(x, y, spanW, tall);
          c.fillStyle = `rgba(${TEAMS[team].rgb},${LeadIn.ANIMATED.has(e.action) ? 0.85 : 0.45})`;
          c.fillRect(x, y, 1, tall);
        }
      }
    }
    if(END>LAST){
      const x=xAt(LAST);
      c.fillStyle='rgba(255,211,129,.2)';c.fillRect(x,0,w-x,h);
      c.fillStyle='rgba(255,211,129,.65)';c.fillRect(x,0,1,h);
    }
    for (const d of decals) {
      const team = d.unit ? d.unit.team : d.building ? d.building.team : 0;
      const x = xAt(d.t);
      c.fillStyle = `rgba(${TEAMS[team].rgb},${d.k === 'fall' ? 1 : 0.55})`;
      const tall = Math.max(0, h / 2 - 2);
      if (team === 0) c.fillRect(x, h / 2 + 2, d.k === 'fall' ? 2 : 1, tall);
      else c.fillRect(x, h / 2 - 2 - tall, d.k === 'fall' ? 2 : 1, tall);
    }
  }

  // ------------------------------------------------------------- hovering
  const tooltip = document.getElementById('tooltip');
  function pick(px, py) {
    const offset = delta(px-view.w/2,py-view.h/2);
    const x = view.x+offset.x, z = view.z+offset.z;
    let best = null;
    let bestD = Infinity;
    for (const u of units) {
      const s = unitAt(u, tau);
      if (!s) continue;
      const anchor = project(s.x,s.z,u.air ? s.y : u.radius*unitScale(u)*.65);
      const d = Math.hypot(anchor.x-px,anchor.y-py)/view.s;
      const reach = Math.max(u.radius * (camera ? unitScale(u) : 1) * 1.2, 8 / view.s);
      if (d < reach && d < bestD) { best = { o: u, state: s }; bestD = d; }
    }
    if (!best) {
      for (const b of buildings) {
        if (!slot(b, tau)) continue;
        if (Math.abs(b.x - x) < Math.max(b.width * 0.6, 5) && Math.abs(b.z - z) < Math.max(b.depth * 0.6, 5)) best = { o: b };
      }
    }
    return best;
  }
  function drawHover() {
    if (!hover || !pointer) { tooltip.hidden = true; return; }
    const o = hover.o;
    let lines;
    if (o.what === 'unit') {
      const s = unitAt(o, tau);
      if (!s) { tooltip.hidden = true; return; }
      screen();
      ctx.strokeStyle = 'rgba(255,255,255,0.8)';
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      const anchor = project(s.x,s.z,o.air ? s.y : o.radius*unitScale(o)*.65);
      ctx.arc(anchor.x, anchor.y, Math.max(8, o.radius * (camera ? unitScale(o) : 1) * 1.4 * view.s), 0, Math.PI * 2);
      ctx.stroke();
      const name = NAMES[o.kind] || o.kind;
      const aim = s.aim > 0 ? `unit ${s.aim}` : s.aim < 0 ? `building ${-s.aim}` : 'nothing';
      let motionText = MOTION[s.motion] || s.motion;
      if (o.underground) {
        const ug = undergroundState(o, tau, s);
        if (ug.burrow >= 0) motionText = 'burrowing';
        else if (ug.emerge >= 0) motionText = 'emerging';
        else if (ug.underground > 0.5) motionText = s.motion === 1 ? 'moving underground' : 'underground';
      }
      lines = [
        `<b>${name}</b>${o.level == null ? '' : ` · Lv.${o.level}`} <span class="dim">#${o.id} · ${TEAMS[o.team].name}</span>`,
        `life ${Math.round(s.life)} / ${o.maxLife}${s.shield > 0 ? ` · shield ${Math.round(s.shield)}` : ''}`,
        `${motionText} · aiming at ${aim}`,
        `<span class="dim">x ${s.x.toFixed(1)} · z ${s.z.toFixed(1)}${o.air ? ` · height ${s.y.toFixed(0)}` : ''}</span>`,
      ];
    } else {
      const s = slot(o, tau);
      if (!s) { tooltip.hidden = true; return; }
      const name = NAMES[o.kind] || o.kind;
      lines = [
        `<b>${name}</b> <span class="dim">#${o.id} · ${TEAMS[o.team].name}</span>`,
        `life ${Math.round(o.L[s[0]])} / ${o.maxLife}`,
      ];
    }
    tooltip.innerHTML = lines.join('<br>');
    tooltip.hidden = false;
    const x = Math.min(pointer[0] + 16, window.innerWidth - tooltip.offsetWidth - 8);
    const y = Math.min(pointer[1] + 16, window.innerHeight - tooltip.offsetHeight - 70);
    tooltip.style.left = `${x}px`;
    tooltip.style.top = `${y}px`;
  }

  // -------------------------------------------------------------- control
  function setTau(value) {
    cursor = Math.max(START, Math.min(END, value));
    tau = Math.max(1, Math.min(LAST, cursor));
    updateHud();
  }

  // Render the same frame through the vector context, including the ground.
  // CSS pixels are the SVG viewBox; device pixel density does not affect it.
  function snapshot(value = Math.floor(cursor)) {
    if (!Number.isInteger(value) || value < START || value > END) throw new RangeError(`frame must be an integer from ${START} to ${END}`);
    playing = false;
    setTau(value);
    const previous = [ctx, ground, view.dpr, hover, camera];
    const svg = new SnapshotContext();
    try {
      camera = null;
      ctx = svg;
      ground = vectorGround || (vectorGround = makeGround(true));
      view.dpr = 1;
      hover = null;
      frame();
      const stage = value < 1 ? `deployment frame ${value - START + 1}` : value > LAST ? `settlement frame ${value - LAST}` : `tick ${value}`;
      const title = `${document.title} · round ${data.round} · ${stage}`;
      return svg.snapshot(title, view.w, view.h);
    } finally {
      [ctx, ground, view.dpr, hover, camera] = previous;
      frame(); updateHud();
    }
  }
  exportButton.addEventListener('click', () => {
    if (camera) {
      playing = false;
      setTau(Math.floor(cursor));
      frame();
      const link = document.createElement('a');
      link.href = canvas.toDataURL('image/png');
      link.download = `mechcore-round-${data.round}-frame-${cursor}.png`;
      link.click();
      return;
    }
    const svg = snapshot();
    const url = URL.createObjectURL(new Blob([svg], { type: 'image/svg+xml' }));
    const link = document.createElement('a');
    link.href = url;
    const stage = cursor < 1 ? `deploy-${Math.floor(cursor - START + 1)}` : cursor > LAST ? `settlement-frame-${Math.floor(cursor - LAST)}` : `tick-${tau}`;
    link.download = `${document.title.replace(/ · mechcore player$/, '').replace(/[^a-zA-Z0-9_.-]/g, '_')}-round-${data.round}-${stage}.svg`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  });
  const speedSelect = document.getElementById('speed');
  const SPEEDS = Array.from(speedSelect.options, option => Number(option.value));
  function setSpeed(value) {
    speed = value;
    speedSelect.value = String(value);
  }
  const autoplay = document.getElementById('opt-autoplay');
  if (rounds.length < 2) autoplay.closest('label').remove();
  const roundSelect = document.getElementById('round');
  roundSelect.hidden = !isMultiRound;
  (isLive ? liveMeta : rounds).forEach((round, i) => {
    const option = document.createElement('option');
    option.value = String(i);
    option.textContent = `Round ${round.round}`;
    roundSelect.append(option);
  });
  const pendingRounds = new Map();
  function fetchRound(index) {
    if (rounds[index]) return Promise.resolve(rounds[index]);
    if (pendingRounds.has(index)) return pendingRounds.get(index);
    const promise = fetch(`/api/round/${index}`)
      .then((response) => {
        if (!response.ok) {
          throw new Error(`round ${index} failed (${response.status})`);
        }
        return response.json();
      })
      .then((timeline) => {
        rounds[index] = timeline;
        pendingRounds.delete(index);
        return timeline;
      })
      .catch((error) => {
        pendingRounds.delete(index);
        throw error;
      });
    pendingRounds.set(index, promise);
    return promise;
  }
  function applyRound(index) {
    roundIndex = index;
    desiredRound = index;
    roundSelect.value = String(index);
    data = rounds[index];
    TPS = data.ticks_per_second;
    LAST = data.ticks;
    settlement=ScoreSettlement.prepare(data);
    END=LAST+Math.ceil(settlement.duration*TPS);
    CLIPS = data.clips || [];
    LONGEST_EFFECT = 3 * TPS;
    ({ byRef, units, buildings, projectiles, shields, terrains, deployments, cues, decals, fallen } = tracks());
    leadIn = LeadIn.prepare(data, units);
    START = leadIn.start;
    tau = 1;
    cursor = START;
    hover = null;
    pointer = null;
    ground = makeGround();
    vectorGround = undefined;
    resetHud();
    fit(); drawMarks(); frame(); updateHud();
  }
  function selectRound(index) {
    if (!Number.isInteger(index) || index < 0 || index >= rounds.length) throw new RangeError('unknown round');
    desiredRound = index;
    if (rounds[index]) {
      if (resumeAfterLoad) playing = true;
      resumeAfterLoad = false;
      applyRound(index);
      return;
    }
    roundSelect.value = String(index);
    if (playing) {
      resumeAfterLoad = true;
      playing = false;
    }
    const label = document.getElementById('battle-round');
    if (label && liveMeta && liveMeta[index]) {
      label.textContent = `Round ${liveMeta[index].round}…`;
    }
    return fetchRound(index).then(() => {
      if (desiredRound !== index) return;
      const resume = resumeAfterLoad;
      resumeAfterLoad = false;
      applyRound(index);
      if (resume) playing = true;
    }).catch((error) => {
      if (desiredRound === index) {
        desiredRound = roundIndex;
        resumeAfterLoad = false;
        if (label && liveMeta && liveMeta[index]) {
          label.textContent = `Round ${liveMeta[index].round} unavailable`;
        }
        roundSelect.value = String(roundIndex);
      }
      console.error(error);
    });
  }
  roundSelect.addEventListener('change', () => selectRound(Number(roundSelect.value)));
  document.getElementById('previous-round').addEventListener('click',()=>{
    if(desiredRound>0)selectRound(desiredRound-1);
  });
  document.getElementById('next-round').addEventListener('click',()=>{
    if(desiredRound+1<rounds.length)selectRound(desiredRound+1);
  });
  if (isLive && rounds.length > 1) {
    (async () => {
      for (let i = 1; i < rounds.length; i++) {
        if (rounds[i]) continue;
        try {
          await fetchRound(i);
        } catch (error) {
          console.error(`prefetch round ${i}:`, error);
        }
      }
    })();
  }
  const settings=document.getElementById('display-settings');
  const controls=document.getElementById('controls');
  let controlsActiveAt=performance.now();
  function showControls(){
    controlsActiveAt=performance.now();
    controls.classList.remove('inactive');
  }
  window.addEventListener('pointermove',showControls);
  window.addEventListener('pointermove',e=>{
    panelPointer=e.pointerType==='touch'?null:{x:e.clientX,y:e.clientY};
  });
  document.documentElement.addEventListener('pointerleave',()=>{panelPointer=null;});
  window.addEventListener('blur',()=>{panelPointer=null;});
  window.addEventListener('pointerdown',showControls);
  window.addEventListener('keydown',showControls);
  controls.addEventListener('focusin',showControls);
  window.addEventListener('pointerdown',e=>{
    if(!settings.contains(e.target))settings.open=false;
  });

  playButton.addEventListener('click', () => {
    resumeAfterLoad = false;
    if (!playing && cursor >= END) setTau(START);
    playing = !playing;
  });
  seek.addEventListener('input', () => setTau(Number(seek.value)));
  speedSelect.addEventListener('change', () => setSpeed(Number(speedSelect.value)));
  document.getElementById('fit').addEventListener('click', fit);
  const fullscreenButton = document.getElementById('fullscreen');
  let fullscreenPending = false;
  function syncFullscreen() {
    const active = Boolean(document.fullscreenElement);
    const label = active ? 'Exit fullscreen' : 'Enter fullscreen';
    fullscreenButton.hidden = !active && !document.fullscreenEnabled;
    fullscreenButton.classList.toggle('active', active);
    fullscreenButton.setAttribute('aria-label', label);
    fullscreenButton.title = label + ' (F)';
  }
  async function toggleFullscreen() {
    if (fullscreenButton.hidden || fullscreenPending) return;
    fullscreenPending = true;
    try {
      if (document.fullscreenElement) await document.exitFullscreen();
      else await document.documentElement.requestFullscreen();
    } catch (error) {
      fullscreenButton.title = error.message;
    } finally {
      fullscreenPending = false;
    }
  }
  syncFullscreen();
  document.addEventListener('fullscreenchange', syncFullscreen);
  fullscreenButton.addEventListener('click', toggleFullscreen);
  for (const key of ['life', 'damage', 'panels']) {
    const box = document.getElementById(`opt-${key}`);
    box.checked = options[key];
    box.addEventListener('change', () => { options[key] = box.checked; updateHud(); });
  }
  const cameraKeys = new Set();
  const cameraShortcuts = new Set(['w', 'a', 's', 'd', 't', 'g']);
  const clampZoom = scale => Math.max(0.3, Math.min(40, scale));
  function moveCamera(keys, dt) {
    const x = Number(keys.has('d')) - Number(keys.has('a'));
    const z = Number(keys.has('w')) - Number(keys.has('s'));
    const distance = 0.65 * view.h * dt / Math.max(1, Math.hypot(x, z));
    const move = delta(x * distance, -z * distance);
    view.x += move.x;
    view.z += move.z;
    const zoom = Number(keys.has('t')) - Number(keys.has('g'));
    if (zoom) view.s = clampZoom(view.s * 2 ** (zoom * dt));
  }
  window.addEventListener('keyup', e => cameraKeys.delete(e.key.toLowerCase()));
  window.addEventListener('blur', () => cameraKeys.clear());
  window.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && document.fullscreenElement) {
      if (!e.repeat) toggleFullscreen();
      return;
    }
    if(e.key==='Escape' && settings.open){settings.open=false;settings.querySelector('summary').focus();return;}
    if(e.key===' ' && e.target instanceof HTMLInputElement && e.target.type==='checkbox') return;
    if (e.target instanceof HTMLInputElement && e.target.type !== 'checkbox' && e.target.type !== 'range') return;
    if (e.target instanceof HTMLSelectElement) return;
    const key = e.key.toLowerCase();
    if (cameraShortcuts.has(key)) {
      if (e.ctrlKey || e.metaKey || e.altKey || e.target.isContentEditable) return;
      if (!e.repeat && !cameraKeys.has(key)) {
        // Give even a tap between animation frames one frame of movement.
        moveCamera(new Set([key]), 1 / 60);
        cameraKeys.add(key);
      }
      e.preventDefault();
      return;
    }
    const step = e.shiftKey ? TPS : 1;
    switch (e.key) {
      case 'v': case 'V':
        if (e.ctrlKey || e.metaKey || e.altKey || e.repeat || e.target.isContentEditable) return;
        setMode(!camera);
        break;
      case 'r': case 'R':
        if (e.ctrlKey || e.metaKey || e.altKey || e.repeat || e.target.isContentEditable) return;
        fit();
        break;
      case 'f': case 'F':
        if (e.ctrlKey || e.metaKey || e.altKey || e.repeat || fullscreenButton.hidden) return;
        toggleFullscreen();
        break;
      case ' ': playButton.click(); break;
      case 'ArrowRight': playing = false; setTau(Math.floor(cursor) + step); break;
      case 'ArrowLeft': playing = false; setTau(Math.ceil(cursor) - step); break;
      case 'Home': setTau(START); break;
      case 'End': setTau(END); break;
      case '+': case '=': setSpeed(SPEEDS[Math.min(SPEEDS.length - 1, SPEEDS.indexOf(speed) + 1)]); break;
      case '-': case '_': setSpeed(SPEEDS[Math.max(0, SPEEDS.indexOf(speed) - 1)]); break;
      default: return;
    }
    e.preventDefault();
  });

  canvas.addEventListener('contextmenu', e => { if (camera) e.preventDefault(); });
  const pointers = new Map();
  let pinch = null;
  canvas.addEventListener('pointerdown', (e) => {
    canvas.setPointerCapture(e.pointerId);
    pointers.set(e.pointerId, [e.clientX, e.clientY]);
    canvas.classList.add('dragging');
    if (pointers.size === 2) {
      const [a, b] = [...pointers.values()];
      pinch = { d: Math.hypot(a[0] - b[0], a[1] - b[1]), s: view.s };
    }
  });
  canvas.addEventListener('pointermove', (e) => {
    pointer = [e.clientX, e.clientY];
    const last = pointers.get(e.pointerId);
    if (last) {
      if (pointers.size === 1) {
        const dx=e.clientX-last[0], dy=e.clientY-last[1];
        if (camera && (e.shiftKey || (e.buttons & 2))) {
          camera.dragOrbit(dx,dy);
        } else {
          const move = delta(dx,dy);
          view.x -= move.x;
          view.z -= move.z;
        }
      }
      pointers.set(e.pointerId, [e.clientX, e.clientY]);
      if (pointers.size === 2 && pinch) {
        const [a, b] = [...pointers.values()];
        view.s = clampZoom(pinch.s * Math.hypot(a[0] - b[0], a[1] - b[1]) / pinch.d);
      }
    }
    hover = pointers.size ? null : pick(e.clientX, e.clientY);
  });
  const release = (e) => {
    pointers.delete(e.pointerId);
    if (pointers.size < 2) pinch = null;
    if (!pointers.size) canvas.classList.remove('dragging');
  };
  canvas.addEventListener('pointerup', release);
  canvas.addEventListener('pointercancel', release);
  canvas.addEventListener('pointerleave', () => { pointer = null; hover = null; });
  canvas.addEventListener('wheel', (e) => {
    e.preventDefault();
    const dx=e.clientX-view.w/2, dy=e.clientY-view.h/2;
    const before = delta(dx,dy);
    view.s = clampZoom(view.s * Math.exp(-e.deltaY * 0.0015));
    const after = delta(dx,dy);
    view.x += before.x-after.x;
    view.z += before.z-after.z;
  }, { passive: false });

  window.addEventListener('resize', () => { resize(); fit(); drawMarks(); });
  resize();
  fit();
  if (window.location?.hash === '#3d') setMode(true);
  drawMarks();

  let then = performance.now();
  let hudAt = 0;
  function tick(now) {
    const dt = Math.min(0.1, (now - then) / 1000);
    then = now;
    if (cameraKeys.size) moveCamera(cameraKeys, dt);
    controls.classList.toggle('inactive',now-controlsActiveAt>2000 && !settings.open && !controls.matches(':hover, :focus-within'));
    if (playing && cursor >= END) {
      if (autoplay.checked && roundIndex + 1 < rounds.length) selectRound(roundIndex + 1);
      else playing = false;
    } else if (playing) {
      cursor=Math.max(START,Math.min(END,cursor+dt*TPS*speed));
      tau=Math.max(1,Math.min(LAST,cursor));
    }
    try {
      // A paused mesh pass can be expensive on software WebGL. The HUD
      // still has its own wall-clock timers for panel and control fades.
      const key = camera && !playing ? [roundIndex,cursor,view.w,view.h,view.dpr,view.x,view.z,
        view.s,camera.yaw,camera.pitch,options.life,options.damage,pointer,hover] : null;
      if (!key || !pausedFrame || key.some((value,i)=>value!==pausedFrame[i])) frame();
      pausedFrame = key;
      if (now - hudAt > 100 || cursor >= END || !playing) { updateHud(); hudAt = now; }
    } finally {
      requestAnimationFrame(tick);
    }
  }
  requestAnimationFrame(tick);

  // For a reader of the page who wants the state, and for checking it.
  window.player = {
    get data() { return data; }, get units() { return units; },
    get buildings() { return buildings; }, get projectiles() { return projectiles; },
    get shields() { return shields; },
    get deployments() { return deployments; },
    rounds, selectRound, get roundIndex() { return roundIndex; },
    seek: (t) => setTau(t), play: () => { playing = true; }, pause: () => { playing = false; },
    get tau() { return tau; }, view, fit, snapshot,
    get startTick() { return START; }, get playhead() { return cursor; }, get endTick() { return END; },
  };
})();
