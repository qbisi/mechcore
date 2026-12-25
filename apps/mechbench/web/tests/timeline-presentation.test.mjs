import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert/strict';

const source = (name) => readFileSync(new URL(`../public/player/${name}.js`, import.meta.url), 'utf8');
const privateManifestJson = readFileSync(new URL('../public/player/manifest.json', import.meta.url), 'utf8');

function load3DRuntime() {
  const scripts = [
    'sandworm-motion', 'sprites', 'snapshot', 'scene3d', 'model-sizes', 'models3d',
    'models/01-12', 'models/13-24', 'models/worm', 'models/25-2002',
  ];
  return vm.runInNewContext(
    `${scripts.map(source).join('\n')}\n({ Sprites, SnapshotContext, Scene3D, Models3D });`,
    { Math },
  );
}

function makeCanvasContext() {
  return new Proxy({}, {
    get(target, prop) {
      if (prop in target) return target[prop];
      if (prop === 'createRadialGradient' || prop === 'createLinearGradient') {
        return () => ({ addColorStop() {} });
      }
      if (prop === 'createPattern') return () => ({});
      if (prop === 'createImageData') return (w, h) => ({ data: new Uint8ClampedArray(Math.max(1, w * h * 4)) });
      if (prop === 'measureText') return () => ({ width: 20 });
      if (prop === 'getImageData') return () => ({ data: new Uint8ClampedArray(4) });
      return () => {};
    },
  });
}

function makeElement(tag = 'div', id = '') {
  const listeners = new Map();
  const children = [];
  const classSet = new Set();
  const attrs = new Map();
  const el = {
    tagName: tag.toUpperCase(),
    id,
    textContent: '',
    value: '0',
    checked: tag === 'input',
    disabled: false,
    hidden: false,
    open: false,
    width: 800,
    height: 600,
    clientWidth: 800,
    clientHeight: 600,
    offsetWidth: 160,
    offsetLeft: 0,
    scrollTop: 0,
    children,
    options: children,
    dataset: {},
    parentElement: null,
    style: {
      values: new Map(),
      setProperty(k, v) { this.values.set(k, String(v)); },
      getPropertyValue(k) { return this.values.get(k) || ''; },
    },
    classList: {
      add(...names) { names.forEach((n) => classSet.add(n)); },
      remove(...names) { names.forEach((n) => classSet.delete(n)); },
      toggle(name, force) {
        if (force === undefined) {
          if (classSet.has(name)) classSet.delete(name);
          else classSet.add(name);
        } else if (force) classSet.add(name);
        else classSet.delete(name);
      },
      contains(name) { return classSet.has(name); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.get(k) ?? null; },
    append(...nodes) {
      for (const n of nodes) {
        if (n && typeof n === 'object') {
          n.parentElement = el;
          children.push(n);
        }
      }
    },
    insertBefore(node) {
      if (node && typeof node === 'object') {
        node.parentElement = el;
        children.push(node);
      }
      return node;
    },
    replaceChildren(...nodes) {
      children.length = 0;
      el.append(...nodes);
    },
    remove() {},
    closest() { return makeElement('div'); },
    contains() { return false; },
    matches() { return false; },
    focus() {},
    querySelector() { return makeElement('div'); },
    querySelectorAll() { return []; },
    cloneNode() { return makeElement(tag, id); },
    getBoundingClientRect() { return { left: 0, top: 0, width: 200, height: 40 }; },
    getContext() { return makeCanvasContext(); },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    dispatchEvent(event) {
      for (const fn of listeners.get(event.type) || []) fn(event);
    },
  };
  return el;
}

function bootPlayer(timeline) {
  const elements = new Map();
  const getEl = (id) => {
    if (!elements.has(id)) elements.set(id, makeElement('div', id));
    return elements.get(id);
  };
  getEl('timeline').textContent = JSON.stringify(timeline);
  getEl('assets-manifest').textContent = privateManifestJson;
  getEl('roster-assets').textContent = JSON.stringify({ units: {}, techs: {}, images: {} });
  getEl('arsenal-assets').textContent = JSON.stringify({ skills: {}, equipment: {}, images: {} });
  getEl('tower-assets').textContent = JSON.stringify({ energy: {}, blueprints: {}, images: {} });
  const optAutoplay = makeElement('input', 'opt-autoplay');
  optAutoplay.checked = false;
  elements.set('opt-autoplay', optAutoplay);
  const speedEl = makeElement('select', 'speed');
  speedEl.append(...['0.5', '1', '2', '4'].map((v) => Object.assign(makeElement('option'), { value: v })));
  speedEl.value = '1';
  elements.set('speed', speedEl);

  const document = {
    activeElement: null,
    documentElement: makeElement('html'),
    body: makeElement('body'),
    getElementById: getEl,
    createElement: (tag) => makeElement(tag),
    createElementNS: (_ns, tag) => makeElement(tag),
    addEventListener() {},
  };
  const windowObj = {
    devicePixelRatio: 1,
    innerWidth: 1280,
    innerHeight: 720,
    addEventListener() {},
  };
  let now = 0;
  const context = {
    document,
    window: windowObj,
    fetch: () => Promise.reject(new Error('unexpected fetch')),
    performance: { now: () => (now += 16) },
    requestAnimationFrame: () => 0,
    cancelAnimationFrame: () => {},
    Math, Number, String, Boolean, Array, Object, Map, Set, Promise,
    RangeError, Error, Intl, Float64Array, Uint8ClampedArray, JSON, structuredClone,
    console: { ...console, error() {} },
    setTimeout, clearTimeout,
  };
  windowObj.window = windowObj;
  const scripts = [
    'sandworm-motion', 'visuals', 'sprites', 'snapshot', 'terrain', 'skill-icons', 'deployment',
    'opening', 'spawn', 'settlement', 'hud', 'roster', 'arsenal', 'player',
  ];
  vm.runInNewContext(scripts.map(source).join('\n'), context);
  return windowObj.player;
}

const encodeConst = (value, count) => (count > 1 ? [value, String(count - 1)] : [value]);

function makeBaseTimeline(overrides = {}) {
  return {
    schema: 'mechcore.timeline',
    schema_version: 2,
    producer: 'simulator',
    round: 1,
    ticks_per_second: 20,
    ticks: 100,
    cores: [
      { seat: 'blue', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
      { seat: 'red', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
    ],
    rosters: [[], []],
    arsenals: [{ skills: [], equipment: [] }, { skills: [], equipment: [] }],
    score_sources: [],
    field: { half_width: 40000, half_depth: 35000 },
    regions: [],
    units: [],
    rebirths: [],
    buildings: [],
    projectiles: [],
    shields: [],
    terrains: [],
    deployments: [],
    events: [],
    formations: [],
    statistics: [],
    ...overrides,
  };
}

function makeUnit(id, kind, team, x, z, N, extra = {}) {
  return {
    id,
    original_team: team,
    kind,
    air: false,
    level: 1,
    radius: 1000,
    max_life: 10000,
    skills: [],
    spans: [{
      from: 1,
      to: N,
      rebirth_count: 0,
      x: encodeConst(x, N),
      y: encodeConst(0, N),
      z: encodeConst(z, N),
      body: encodeConst(0, N),
      turret: encodeConst(0, N),
      life: encodeConst(10000, N),
      motion: encodeConst(2, N),
      weapon_rotations: [],
    }],
    teams: [{ from: 1, to: N, team }],
    controls: [],
    attack_cycles: [],
    skill_states: [],
    skill_targets: [],
    lock_targets: [],
    ...extra,
  };
}

const near = (a, b, eps = 1e-3, msg = '') => assert.ok(
  Math.abs(a - b) <= eps,
  `${msg ? `${msg}: ` : ''}expected ${a} ≈ ${b} (±${eps})`,
);

test('Case 1 (Centurion): EMP-immune side_arm persists under EMP, and preemptive blend is strictly causal with duration_ticks', () => {
  const N = 80;
  const timeline = makeBaseTimeline({
    ticks: N,
    rosters: [
      [{
        kind: 'centurion',
        techs: [
          { key: 'dual_wield', active: true, emp_immune: true },
          { key: 'melee_mode', active: true, emp_immune: true },
        ],
      }],
      [],
    ],
    units: [
      makeUnit(1, 'centurion', 0, 0, -2000, N, {
        skills: [
          { slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_mode: 'normal', weapon_indices: [0] },
          { slot: 1, skill_key: 'dual_wield', tech_key: 'dual_wield', kind: 'projectile', melee: false, weapon_mode: 'side_arm', weapon_indices: [2], emp_immune: true },
          { slot: 2, skill_key: 'melee_mode', tech_key: 'melee_mode', kind: 'direct', melee: true, weapon_mode: 'normal', weapon_indices: [0], emp_immune: true },
        ],
        tech_disabled: [{ from: 10, to: 25 }],
        // Truncated preemptive span (unit dies or stops at tick 35 before ready_tick 50)
        preemptive: [{ slot: 2, skill_key: 'melee_mode', from: 20, to: 35, duration_ticks: 30 }],
      }),
    ],
  });

  const player = bootPlayer(timeline);
  const u = player.units[0];

  // Before preemptive.from (tick 19.8), strictly causal: NO pre-roll into 'melee'
  const pBefore = player.samplePose(u, 19.8);
  assert.equal(pBefore.mode, 'dual', 'EMP-immune dual_wield stays in dual mode even under EMP');
  assert.equal(pBefore.emp, true);

  // Halfway through 30-tick transition (tick 20 + 15 = 35): modeBlend == 0.5 (not stretched to span length 15!)
  const pMid = player.samplePose(u, 35);
  assert.equal(pMid.mode, 'melee');
  near(pMid.modeBlend, 0.5, 0.02, 'truncated preemptive span scales by duration_ticks=30');
});

test('Case 2A (Scorpion siege_mode) & Case 2B (Sabertooth/Typhoon custom_states): causal crossfade vs FSM state tracks', () => {
  const N = 80;
  const timeline = makeBaseTimeline({
    ticks: N,
    rosters: [
      [
        { kind: 'scorpion', techs: [{ key: 'siege_mode', active: true, emp_immune: false }] },
        { kind: 'sabertooth', techs: [{ key: 'siege_mode', active: true, emp_immune: false }] },
      ],
      [],
    ],
    units: [
      makeUnit(1, 'scorpion', 0, -3000, 0, N, {
        tech_disabled: [{ from: 20, to: 40 }],
      }),
      makeUnit(2, 'sabertooth', 0, 3000, 0, N, {
        custom_states: [
          { machine: 'siege_mode_fsm', state: 'entrenched', from: 1, to: 19 },
          { machine: 'siege_mode_fsm', state: 'unpacking', from: 20, to: 39 },
          { machine: 'siege_mode_fsm', state: 'mobile', from: 40, to: N },
        ],
      }),
    ],
  });

  const player = bootPlayer(timeline);
  const scorp = player.units[0];
  const saber = player.units[1];

  // Case 2A: strictly causal 0.3s (6 tick) edge crossfade on Scorpion attackMode
  near(player.samplePose(scorp, 19.9).attackMode, 1.0, 1e-4, 'Scorpion holds full siege before EMP onset (no lookahead)');
  const scorpDropMid = player.samplePose(scorp, 23).attackMode;
  assert.ok(scorpDropMid > 0.2 && scorpDropMid < 0.8, `Scorpion ramps down causally after EMP onset, got ${scorpDropMid}`);
  near(player.samplePose(scorp, 30).attackMode, 0.0, 1e-4, 'Scorpion reaches 0 during EMP');
  const scorpRecoverMid = player.samplePose(scorp, 44).attackMode;
  assert.ok(scorpRecoverMid > 0.2 && scorpRecoverMid < 0.8, `Scorpion ramps back up causally after EMP expires, got ${scorpRecoverMid}`);
  near(player.samplePose(scorp, 50).attackMode, 1.0, 1e-4, 'Scorpion returns to 1.0 after 0.3s recovery');

  // Case 2B: Sabertooth custom_states drives siege -> siege_unpack -> default
  const sbEntrenched = player.samplePose(saber, 10);
  assert.equal(sbEntrenched.mode, 'siege');
  assert.equal(sbEntrenched.modeBlend, 1);

  const sbUnpack = player.samplePose(saber, 30);
  assert.equal(sbUnpack.mode, 'siege_unpack');
  assert.ok(sbUnpack.modeBlend > 0.4 && sbUnpack.modeBlend < 0.6, `unpacking blend mid-span=${sbUnpack.modeBlend}`);

  const sbMobile = player.samplePose(saber, 50);
  assert.equal(sbMobile.mode, 'default');

  // 3D models produce distinct finite geometry across states
  const { Sprites, Scene3D, Models3D } = load3DRuntime();
  const rig = new Scene3D.Rig();
  const draw3D = (kind, ov) => {
    rig.clear();
    Models3D.draw(rig, { kind, air: false }, Object.assign(Sprites.pose(), ov), 0, 0, 0, 0, 1, 100);
    assert.equal(rig.depth, 0);
    const out = rig.batches.map((b) => Array.from(b.data.slice(0, b.count * 20)));
    assert.ok(out.every((arr) => arr.every(Number.isFinite)), `${kind} 3D vertices stay finite`);
    return out;
  };
  assert.notDeepEqual(draw3D('scorpion', { attackMode: 0 }), draw3D('scorpion', { attackMode: 1 }), '3D Scorpion siege pitch differs');
  assert.notDeepEqual(draw3D('sabertooth', { mode: 'default' }), draw3D('sabertooth', { mode: 'siege', modeBlend: 1 }), '3D Sabertooth siege differs');
  assert.notDeepEqual(draw3D('typhoon', { mode: 'default' }), draw3D('typhoon', { mode: 'siege', modeBlend: 1 }), '3D Typhoon siege differs');
});

test('Case 3 (Rhino Whirlwind): non-interruptible fixed 1.667s spin & causal impact_tick VFX without damage events', () => {
  const N = 80;
  const timeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'rhino', 0, 0, 0, N, {
        skills: [
          { slot: 0, skill_key: 'main', kind: 'direct', melee: true, weapon_indices: [0], timing: { prepare_ms: 0, attack_point_ms: 400, backswing_ms: 200, cooling_ms: 0 } },
          { slot: 1, skill_key: 'whirlwind', tech_key: 'whirlwind', kind: 'around', melee: true, weapon_indices: [0], timing: { prepare_ms: 0, attack_point_ms: 600, backswing_ms: 0, cooling_ms: 0 } },
        ],
        tech_disabled: [{ from: 15, to: 35 }],
        attack_cycles: [
          // Whirlwind starts at tick 10, lands at tick 22 even under EMP (completed, no damage events)
          { slot: 1, sequence: 0, start_tick: 10, impact_tick: 22, end_tick: 22, interval_ticks: 40, cancelled: false },
          // Main melee strike overlaps at tick 25 — must NOT cancel Whirlwind's 1.667s follow-through!
          { slot: 0, sequence: 1, start_tick: 25, impact_tick: 33, end_tick: 37, interval_ticks: 20, cancelled: false },
        ],
      }),
    ],
    events: [],
  });

  const player = bootPlayer(timeline);
  const rhino = player.units[0];

  // Strictly causal: no lookahead before start_tick - 0.5
  assert.equal(player.samplePose(rhino, 9.0).spin, -1, 'no pre-start lookahead on Whirlwind spin');
  // Mid-spin at tick 26 (elapsed 16.5 ticks / 33.34 ticks ≈ 0.495) even though main strike started at 25 and EMP is active
  const pMid = player.samplePose(rhino, 26);
  assert.ok(pMid.spin > 0.45 && pMid.spin < 0.55, `Whirlwind continues uninterrupted during EMP/main strike, got ${pMid.spin}`);
  // Finished after 1.667s (33.34 ticks -> past tick 43)
  assert.equal(player.samplePose(rhino, 45).spin, -1, 'Whirlwind ends cleanly after 1.667s');

  // Causal fallback VFX renders blade ring at impact_tick=22 despite zero damage events
  const svgImpact = player.snapshot(23);
  assert.match(svgImpact, /#ffc46b/, 'Whirlwind impact_tick renders blade-ring VFX without damage event');
});

test('Case 4 (Wraith Land Cruiser): causal fly_transitions altitude, flyBlend, and Air pass routing', () => {
  const N = 100;
  const domainArr = Array.from({ length: N }, (_, idx) => {
    const tick = idx + 1;
    return tick >= 30 && tick < 60 ? 1 : 0;
  });
  const domainY = domainArr.map((d) => (d ? 7000 : 0));
  // Delta-encode track
  const encodeDeltas = (arr) => {
    const out = [arr[0]];
    for (let i = 1; i < arr.length; i++) out.push(arr[i] - arr[i - 1]);
    return out;
  };
  const timeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'wraith', 0, 0, 0, N, {
        air: false,
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(0, N),
          y: encodeDeltas(domainY),
          z: encodeConst(0, N),
          body: encodeConst(0, N), turret: null,
          life: encodeConst(10000, N), motion: encodeConst(2, N),
          domain: encodeDeltas(domainArr),
          weapon_rotations: [],
        }],
        fly_transitions: [
          { kind: 'ascend', from: 10, to: 30, duration: 20 },
          { kind: 'descend', from: 60, to: 80, duration: 20 },
        ],
      }),
    ],
  });

  const player = bootPlayer(timeline);
  const wraith = player.units[0];

  // Grounded before ascend.from
  const pGround = player.samplePose(wraith, 9);
  assert.equal(pGround.flyBlend, 0);
  assert.equal(pGround.altitude, 0);

  // Mid-ascent (EMP lead ticks 10..30)
  const pAsc = player.samplePose(wraith, 20);
  assert.ok(pAsc.flyBlend > 0.3 && pAsc.flyBlend < 0.7, `mid-ascent flyBlend=${pAsc.flyBlend}`);
  assert.ok(pAsc.altitude > 20 && pAsc.altitude < 50, `mid-ascent altitude=${pAsc.altitude}`);

  // Airborne plateau
  const pAir = player.samplePose(wraith, 45);
  assert.equal(pAir.flyBlend, 1);
  assert.equal(pAir.altitude, 70);

  // Mid-descent (EMP tail ticks 60..80)
  const pDesc = player.samplePose(wraith, 70);
  assert.ok(pDesc.flyBlend > 0.3 && pDesc.flyBlend < 0.7, `mid-descent flyBlend=${pDesc.flyBlend}`);

  // Returned to ground
  const pLanded = player.samplePose(wraith, 85);
  assert.equal(pLanded.flyBlend, 0);
  assert.equal(pLanded.altitude, 0);

  // Backward scrub determinism
  assert.deepEqual(player.samplePose(wraith, 20).flyBlend, pAsc.flyBlend);
  assert.doesNotMatch(player.snapshot(20), /NaN|Infinity/);
});

test('Case 5 (Fire Badger Scorching Charge): suicide_charge mode, invincible aura, and explosion_radius death blast', () => {
  const N = 60;
  const timeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'fire_badger', 0, 0, 0, N, {
        skills: [
          { slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [0] },
          { slot: 1, skill_key: 'scorching_charge', tech_key: 'scorching_charge', kind: 'suicide', melee: false, weapon_indices: [] },
        ],
        spans: [{
          from: 1, to: 30, rebirth_count: 0,
          x: encodeConst(0, 30), y: encodeConst(0, 30), z: encodeConst(0, 30),
          body: encodeConst(0, 30), turret: encodeConst(0, 30),
          life: encodeConst(10000, 30), motion: encodeConst(1, 30),
          weapon_rotations: [],
        }],
        preemptive: [{ slot: 1, skill_key: 'scorching_charge', from: 10, to: 30, ready_tick: 10, duration_ticks: 0 }],
        buffs: [{ key: 'scorching_charge', from: 10, to: 30 }],
      }),
    ],
    events: [
      { kind: 'unit_died', tick: 30, subject: { kind: 'unit', id: 1 }, x: 0, y: 0, z: 0, reason: 'suicide', explosion_radius: 4600 },
    ],
  });

  const player = bootPlayer(timeline);
  const badger = player.units[0];

  const pNormal = player.samplePose(badger, 5);
  assert.equal(pNormal.mode, 'default');
  assert.equal(pNormal.invincible, false);

  const pCharge = player.samplePose(badger, 18);
  assert.equal(pCharge.mode, 'suicide_charge', 'suicide preemptive selects suicide_charge rather than melee');
  assert.equal(pCharge.modeBlend, 1, 'duration_ticks=0 completes immediately');
  assert.equal(pCharge.invincible, true, 'scorching_charge buff drives invincible channel');

  const svgCharge = player.snapshot(18);
  assert.match(svgCharge, /#ffd15c/, 'Invincible overlay renders golden aura');

  const svgBlast = player.snapshot(33);
  assert.match(svgBlast, /#ff7a2a/, 'Suicide death explosion renders shockwave ring & fireball');
});

test('Case 6 (Raiden post_attack_chain): causal AttackA -> PreAttackA -> ReadyAttackA persists >15s across target loss and resets on rebirth', () => {
  const N = 500;
  const timeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'raiden', 0, 0, 0, N, {
        air: true,
        skills: [
          { slot: 0, skill_key: 'main', kind: 'direct', melee: false, weapon_indices: [0, 1, 2], timing: { prepare_ms: 0, attack_point_ms: 0, backswing_ms: 0, cooling_ms: 4600 } },
        ],
        spans: [
          // First life span: ticks 1..440 (fires once at tick 10, then chases target-less for >20s!)
          {
            from: 1, to: 440, rebirth_count: 0,
            x: encodeConst(0, 440), y: encodeConst(7000, 440), z: encodeConst(0, 440),
            body: encodeConst(0, 440), turret: encodeConst(0, 440),
            life: encodeConst(10000, 440), motion: encodeConst(1, 440),
            weapon_rotations: [],
          },
          // Reborn second life span: ticks 460..500 (must NOT inherit first-life ReadyAttackA!)
          {
            from: 460, to: 500, rebirth_count: 1,
            x: encodeConst(0, 41), y: encodeConst(7000, 41), z: encodeConst(0, 41),
            body: encodeConst(0, 41), turret: encodeConst(0, 41),
            life: encodeConst(10000, 41), motion: encodeConst(2, 41),
            weapon_rotations: [],
          },
        ],
        tech_disabled: [{ from: 120, to: 180 }],
        attack_cycles: [
          { slot: 0, sequence: 0, start_tick: 10, impact_tick: 10, end_tick: 10, interval_ticks: 92, cancelled: false },
        ],
      }),
    ],
  });

  const player = bootPlayer(timeline);
  const raiden = player.units[0];

  // Before first shot: strictly causal — NO future-fire lookahead!
  const pPreShot = player.samplePose(raiden, 8);
  assert.equal(pPreShot.mainImpactAge, Infinity, 'Raiden starts clean before first AttackA');
  assert.equal(pPreShot.chargeIn, Infinity, 'chargeIn never looks ahead to future shots');

  // During AttackA recoil (t = 1.0s after tick 9.5 -> tick 29.5)
  const pAttackA = player.samplePose(raiden, 29.5);
  near(pAttackA.mainImpactAge, 1.0, 0.05);

  // During PreAttackA recharge (t = 2.4s -> tick 57.5)
  const pPreAttackA = player.samplePose(raiden, 57.5);
  near(pPreAttackA.mainImpactAge, 2.4, 0.05);

  // Long chase > 15s (t = 20.0s -> tick 409.5, after EMP too!): still ReadyAttackA
  const pLongChase = player.samplePose(raiden, 409.5);
  assert.ok(pLongChase.mainImpactAge > 19.5, `Raiden stays in ReadyAttackA across >15s chase & EMP, got ${pLongChase.mainImpactAge}`);

  // After rebirth in second life span: resets cleanly!
  const pReborn = player.samplePose(raiden, 470);
  assert.equal(pReborn.mainImpactAge, Infinity, 'Rebirth resets Raiden post_attack_chain');

  // 2D & 3D render distinct finite frames for AttackA vs PreAttackA vs ReadyAttackA
  const { Sprites, SnapshotContext, Scene3D, Models3D } = load3DRuntime();
  const draw2D = (age) => {
    const c = new SnapshotContext();
    Sprites.setScale(0.1);
    Sprites.drawUnit(c, 'raiden', Object.assign(Sprites.pose(), { mainImpactAge: age }), 1);
    const svg = c.snapshot('raiden');
    assert.doesNotMatch(svg, /NaN|Infinity/);
    return svg;
  };
  assert.notEqual(draw2D(0.5), draw2D(2.4), '2D Raiden differs between AttackA and PreAttackA');
  assert.notEqual(draw2D(2.4), draw2D(3.5), '2D Raiden differs between PreAttackA and ReadyAttackA');

  const rig = new Scene3D.Rig();
  const draw3D = (age) => {
    rig.clear();
    Models3D.draw(rig, { kind: 'raiden', air: true }, Object.assign(Sprites.pose(), { mainImpactAge: age }), 0, 0, 0, 0, 1, 100);
    assert.equal(rig.depth, 0);
    const out = rig.batches.map((b) => Array.from(b.data.slice(0, b.count * 20)));
    assert.ok(out.every((arr) => arr.every(Number.isFinite)));
    return out;
  };
  assert.notDeepEqual(draw3D(0.5), draw3D(2.4), '3D Raiden differs between AttackA and PreAttackA');
  assert.notDeepEqual(draw3D(2.4), draw3D(3.5), '3D Raiden differs between PreAttackA and ReadyAttackA');
});
