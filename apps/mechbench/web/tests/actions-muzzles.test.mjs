import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert/strict';

const source = (name) => readFileSync(new URL(`../public/player/${name}.js`, import.meta.url), 'utf8');
const privateManifestJson = readFileSync(new URL('../public/player/manifest.json', import.meta.url), 'utf8');
const referenceCatalog = JSON.parse(readFileSync(new URL('../../../../packs/reference/data/units.json', import.meta.url), 'utf8'));

// Built-in sprite units that define bespoke weapon muzzle mounts in sprites.js.
const BUILTIN_RANGED_MUZZLES = [
  ['marksman', 'main', 0], ['arclight', 'main', 0], ['sledgehammer', 'main', 0],
  ['mustang', 'main', 0], ['fire_badger', 'main', 0], ['sabertooth', 'main', 0],
  ['tarantula', 'main', 0], ['scorpion', 'main', 0], ['typhoon', 'main', 0],
  ['farseer', 'main', 0], ['hound', 'main', 0], ['vulcan', 'main', 0],
  ['war_factory', 'main', 0], ['wraith', 'main', 0], ['mountain', 'main', 0],
  ['fang', 'main', 0], ['wasp', 'main', 0], ['phoenix', 'main', 0],
  ['void_eye', 'main', 0], ['vortex', 'main', 0], ['steel_ball', 'main', 0],
  ['stormcaller', 'main', 0], ['hacker', 'main', 0], ['phantom_ray', 'main', 0],
  ['centurion', 'main', 0], ['fortress', 'main', 0], ['melting_point', 'main', 0],
  ['overlord', 'main', 0], ['raiden', 'main', 0], ['abyss', 'main', 0],
];

function loadRuntime() {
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

function encodeConst(value, count) {
  return count > 1 ? [value, String(count - 1)] : [value];
}

function makeBaseTimeline(overrides = {}) {
  return {
    schema: 'mechcore.timeline',
    schema_version: 2,
    producer: 'simulator',
    round: 1,
    ticks_per_second: 20,
    ticks: 60,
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

const near = (a, b, eps = 1e-4, msg = '') => assert.ok(
  Math.abs(a - b) <= eps,
  `${msg ? `${msg}: ` : ''}expected ${a} ≈ ${b} (±${eps})`,
);

test('weaponMuzzles covers every non-melee ranged/beam unit and combat building with valid mounts', () => {
  const { Sprites } = loadRuntime();
  const validFrames = new Set(['body', 'turret', 'weapon']);

  for (const [kind, skillKey, weaponIdx] of BUILTIN_RANGED_MUZZLES) {
    const mounts = Sprites.weaponMuzzles(kind, skillKey, weaponIdx, 0, 0);
    assert.ok(Array.isArray(mounts) && mounts.length > 0, `${kind} must expose main muzzle mount`);
    for (const m of mounts) {
      assert.ok(validFrames.has(m.frame), `${kind} invalid frame ${m.frame}`);
      assert.ok(Number.isFinite(m.pivot[0]) && Number.isFinite(m.pivot[1]), `${kind} finite pivot`);
      assert.ok(Number.isFinite(m.tip[0]) && Number.isFinite(m.tip[1]), `${kind} finite tip`);
      assert.ok(Number.isFinite(m.height), `${kind} finite 3D muzzle height`);
    }
  }

  for (const [kind, u] of Object.entries(referenceCatalog.units)) {
    const mounts = Sprites.weaponMuzzles(kind, 'main', u.attack.weapons.indices[0], 0, 0);
    assert.equal(mounts, undefined, `reference unit ${kind} gracefully falls back to default muzzle`);
  }

  for (const bKind of ['anti_armor_turret', 'rapid_fire_turret', 'interceptor', 'energy_tower']) {
    const mounts = Sprites.weaponMuzzles(bKind, null, 0, 0, 0);
    assert.ok(Array.isArray(mounts) && mounts.length === 1, `${bKind} must expose muzzle mount`);
    assert.ok(validFrames.has(mounts[0].frame));
    assert.ok(Number.isFinite(mounts[0].height), `${bKind} finite 3D muzzle height`);
  }

  // Distinct multi-skill and multi-weapon mounts
  const vulcanMain = Sprites.weaponMuzzles('vulcan', 'main', 0, 0, 0);
  const vulcanBombL = Sprites.weaponMuzzles('vulcan', 'incendiary_bomb', 2, 1, 0);
  const vulcanBombR = Sprites.weaponMuzzles('vulcan', 'sticky_oil_bomb', 3, 1, 0);
  assert.equal(vulcanMain.length, 2);
  assert.equal(vulcanBombL.length, 1);
  assert.equal(vulcanBombR.length, 1);
  assert.ok(vulcanBombL[0].tip[0] < 0 && vulcanBombR[0].tip[0] > 0);

  const mpMain = Sprites.weaponMuzzles('melting_point', 'main', 0, 0, 0);
  const mpEmpL = Sprites.weaponMuzzles('melting_point', 'electromagnetic_barrage', 5, 1, 0);
  const mpEmpR = Sprites.weaponMuzzles('melting_point', 'electromagnetic_barrage', 6, 1, 0);
  const mpLegs = [1, 2, 3, 4].map((w) => Sprites.weaponMuzzles('melting_point', 'energy_diffraction', w, w, 0)[0]);
  assert.equal(mpMain[0].frame, 'turret');
  assert.equal(mpEmpL[0].frame, 'turret');
  assert.ok(mpEmpL[0].tip[0] < 0 && mpEmpR[0].tip[0] > 0);
  assert.equal(new Set(mpLegs.map((m) => m.tip.join(','))).size, 4);
  assert.ok(mpLegs.every((m) => m.frame === 'body'));

  const wfCorners = [0, 1, 2, 3].map((w) => Sprites.weaponMuzzles('war_factory', 'main', w, w, 0)[0]);
  assert.equal(new Set(wfCorners.map((m) => m.pivot.join(','))).size, 4);
  assert.ok(wfCorners.every((m) => m.frame === 'weapon'));

  const sabSideL = Sprites.weaponMuzzles('sabertooth', 'secondary_armament', 4, 1, 0)[0];
  const sabSideR = Sprites.weaponMuzzles('sabertooth', 'secondary_armament', 5, 2, 0)[0];
  assert.equal(sabSideL.frame, 'weapon');
  near(sabSideL.pivot[0], -10.4, 1e-4, 'sabertooth left side turret x');
  near(sabSideR.pivot[0], 10.4, 1e-4, 'sabertooth right side turret x');
  near(sabSideL.tip[1], -4.65, 1e-4, 'sabertooth side barrel length');

  const wraithAll = Array.from({ length: 8 }, (_, w) => Sprites.weaponMuzzles('wraith', 'main', w, w, 0)[0]);
  assert.ok(wraithAll.every((m) => m.frame === 'weapon'));
  assert.equal(new Set(wraithAll.map((m) => m.pivot.map((v) => v.toFixed(2)).join(','))).size, 8);
  near(wraithAll[0].tip[1], -2.6, 1e-4, 'wraith ventral barrel tip');
  near(wraithAll[0].height, -1.95, 1e-4, 'wraith ventral barrel height');

  const mtnW3 = Sprites.weaponMuzzles('mountain', 'main', 3, 0, 0)[0];
  assert.equal(mtnW3.frame, 'weapon');
  assert.equal(mtnW3.pivotFrame, 'turret');
  near(mtnW3.height, 32.87, 1e-4, 'mountain w3 cannon height');

  assert.equal(Sprites.weaponMuzzles('centurion', 'melee_mode', 0, 1, 0), undefined);
  assert.equal(Sprites.weaponMuzzles('centurion', 'main', 0, 0, 0, 'default')[0].frame, 'turret');
  assert.ok(Sprites.weaponMuzzles('centurion', 'main', 0, 0, 0, 'dual')[0].tip[0] > 0);
  assert.ok(Sprites.weaponMuzzles('centurion', 'dual_wield', 2, 1, 0, 'dual')[0].tip[0] < 0);

  const rf0 = Sprites.weaponMuzzles('rapid_fire_turret', null, 0, 0, 0)[0];
  const rf1 = Sprites.weaponMuzzles('rapid_fire_turret', null, 0, 0, 1)[0];
  assert.ok(rf0.tip[0] < 0 && rf1.tip[0] > 0);
});

test('player projects pivoted turret, independent weapon_rotations, and building muzzles to exact impact', () => {
  const N = 40;
  const timeline = makeBaseTimeline({
    ticks: N,
    units: [
      {
        id: 1,
        original_team: 0,
        kind: 'farseer',
        air: false,
        level: 1,
        radius: 500,
        max_life: 5000,
        skills: [{ slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [0] }],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(0, N), y: encodeConst(0, N), z: encodeConst(0, N),
          body: encodeConst(0, N), // North
          turret: encodeConst(900, N), // East
          life: encodeConst(5000, N),
          motion: encodeConst(2, N),
          weapon_rotations: [],
        }],
        teams: [{ from: 1, to: N, team: 0 }],
        attack_cycles: [],
        skill_states: [],
        skill_targets: [],
        lock_targets: [],
      },
      {
        id: 2,
        original_team: 0,
        kind: 'war_factory',
        air: false,
        level: 1,
        radius: 2500,
        max_life: 25000,
        skills: [
          { slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [0] },
          { slot: 1, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [1] },
        ],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(10000, N), y: encodeConst(0, N), z: encodeConst(0, N),
          body: encodeConst(0, N), // North
          turret: null, // War Factory has no single turret track
          life: encodeConst(25000, N),
          motion: encodeConst(2, N),
          weapon_rotations: [
            { slot: 0, weapon_index: 0, rotation: encodeConst(2700, N) }, // West (-90 deg)
            { slot: 1, weapon_index: 1, rotation: encodeConst(1800, N) }, // South
          ],
        }],
        teams: [{ from: 1, to: N, team: 0 }],
        attack_cycles: [],
        skill_states: [],
        skill_targets: [],
        lock_targets: [],
      },
      {
        id: 3,
        original_team: 0,
        kind: 'vulcan',
        air: false,
        level: 1,
        radius: 1000,
        max_life: 20000,
        skills: [
          { slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [0, 1] },
          { slot: 1, skill_key: 'incendiary_bomb', tech_key: 'incendiary_bomb', kind: 'projectile', melee: false, weapon_indices: [2, 3] },
        ],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(-10000, N), y: encodeConst(0, N), z: encodeConst(0, N),
          body: encodeConst(0, N),
          turret: encodeConst(0, N),
          life: encodeConst(20000, N),
          motion: encodeConst(2, N),
          weapon_rotations: [],
        }],
        teams: [{ from: 1, to: N, team: 0 }],
        attack_cycles: [],
        skill_states: [],
        skill_targets: [],
        lock_targets: [],
      },
    ],
    buildings: [
      {
        id: 10,
        team: 0,
        kind: 'anti_armor_turret',
        group: 'turret',
        x: 0, z: -10000, width: 2400, depth: 2400,
        max_life: 10000,
        from: 1, to: N,
        life: encodeConst(10000, N),
        weapon_rotations: [{ slot: 0, weapon_index: 0, rotation: encodeConst(900, N) }],
      },
    ],
    projectiles: [
      // Farseer projectile (pivot [0,-7.4] in body North -> (0, +7.4); tip [0,-2.6] in turret East -> (+2.6, 0))
      {
        id: 101, team: 0, owner: { kind: 'unit', id: 1 }, skill_slot: 0, weapon_index: 0,
        fired_tick: 10, from: 10, to: 19,
        x: [1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000],
        y: encodeConst(100, 10),
        z: encodeConst(0, 10),
      },
      // War Factory weapon 0 projectile (corner [-13.5,-14.8] in body North -> (-13.5, +14.8); tip [0,-4] West -> (-4, 0))
      {
        id: 102, team: 0, owner: { kind: 'unit', id: 2 }, skill_slot: 0, weapon_index: 0,
        fired_tick: 12, from: 12, to: 21,
        x: [9000, -1000, -1000, -1000, -1000, -1000, -1000, -1000, -1000, -1000],
        y: encodeConst(100, 10),
        z: encodeConst(0, 10),
      },
      // Anti-Armor Turret projectile (turret East 900, tip [0, -15.2] -> (+15.2, 0) at scale 1)
      {
        id: 103, team: 0, owner: { kind: 'building', id: 10 }, skill_slot: 0, weapon_index: 0,
        fired_tick: 14, from: 14, to: 23,
        x: [1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000],
        y: encodeConst(500, 10),
        z: encodeConst(-10000, 10),
      },
      // Vulcan main flame (3001) vs Incendiary Bomb (3002)
      {
        id: 104, team: 0, owner: { kind: 'unit', id: 3 }, skill_slot: 0, weapon_index: 0,
        fired_tick: 15, from: 15, to: 20,
        x: encodeConst(-10000, 6), y: encodeConst(100, 6), z: [1000, 1000, 1000, 1000, 1000, 1000],
      },
      {
        id: 105, team: 0, owner: { kind: 'unit', id: 3 }, skill_slot: 1, weapon_index: 3,
        fired_tick: 18, from: 18, to: 27,
        x: encodeConst(-10000, 10), y: encodeConst(500, 10), z: [1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000],
      },
    ],
    events: [
      { kind: 'projectile_released', tick: 10, subject: { kind: 'projectile', id: 101 }, source: { kind: 'unit', id: 1 }, skill_slot: 0, weapon_index: 0, splash: 0 },
      { kind: 'projectile_removed', tick: 20, subject: { kind: 'projectile', id: 101 }, x: 10000, y: 100, z: 0, intercepted: false },
      { kind: 'projectile_released', tick: 12, subject: { kind: 'projectile', id: 102 }, source: { kind: 'unit', id: 2 }, skill_slot: 0, weapon_index: 0, splash: 0 },
      { kind: 'projectile_removed', tick: 22, subject: { kind: 'projectile', id: 102 }, x: 0, y: 100, z: 0, intercepted: false },
      { kind: 'projectile_released', tick: 14, subject: { kind: 'projectile', id: 103 }, source: { kind: 'building', id: 10 }, skill_slot: 0, weapon_index: 0, splash: 0 },
      { kind: 'projectile_removed', tick: 24, subject: { kind: 'projectile', id: 103 }, x: 10000, y: 500, z: -10000, intercepted: false },
      { kind: 'projectile_released', tick: 15, subject: { kind: 'projectile', id: 104 }, source: { kind: 'unit', id: 3 }, skill_slot: 0, weapon_index: 0, splash: 0 },
      { kind: 'projectile_removed', tick: 21, subject: { kind: 'projectile', id: 104 }, x: -10000, y: 100, z: 6000, intercepted: false },
      { kind: 'projectile_released', tick: 18, subject: { kind: 'projectile', id: 105 }, source: { kind: 'unit', id: 3 }, skill_slot: 1, weapon_index: 3, splash: 1500 },
      { kind: 'projectile_removed', tick: 28, subject: { kind: 'projectile', id: 105 }, x: -10000, y: 500, z: 10000, intercepted: false },
    ],
  });

  const player = bootPlayer(timeline);
  player.view.s = 3; // scale = 1 (2.2 / 3 < 1)

  // 1. Farseer pivoted turret (pivot [0, -4.4] North -> (0, +4.4); tip [-2.94, -3.10] East -> (+3.10, +2.94))
  const pFarseer = player.projectiles.get(101);
  const fLaunch = player.sampleProjectile(pFarseer, 9);
  near(fLaunch.x, 3.10, 1e-4, 'farseer muzzle x');
  near(fLaunch.z, 7.34, 1e-4, 'farseer muzzle z');
  const fLaunch3d = player.sampleProjectile(pFarseer, 9, 0, true);
  near(fLaunch3d.y, 10.30, 1e-4, 'farseer 3D muzzle height');
  const fImpact = player.sampleProjectile(pFarseer, 20);
  near(fImpact.x, 100, 1e-4, 'farseer impact x');
  near(fImpact.z, 0, 1e-4, 'farseer impact z');
  const fImpact3d = player.sampleProjectile(pFarseer, 20, 0, true);
  near(fImpact3d.y, 1, 1e-4, 'farseer 3D impact height converges cleanly');

  // 2. War Factory independent weapon_rotations + corner mount
  const wf = player.units[1];
  const wfPose = player.samplePose(wf, 12);
  near(wfPose.turret, (2700 * Math.PI) / 1800, 1e-4, 'war_factory turret follows firing weapon 0');
  assert.equal(wfPose.fireWeapon, 0);
  assert.equal(wfPose.weaponRotations.size, 2);

  const pWf = player.projectiles.get(102);
  const wfLaunch = player.sampleProjectile(pWf, 11);
  // War Factory front-left side-pod turret pivot [-25.0, -0.5] (+0.5 z) + [0, -11.4] rotated West (-11.4 x)
  near(wfLaunch.x, 100 - 25.0 - 11.4, 1e-4, 'war_factory side-pod turret + west barrel x');
  near(wfLaunch.z, 0.5, 1e-4, 'war_factory side-pod turret z');
  const wfImpact = player.sampleProjectile(pWf, 22);
  near(wfImpact.x, 0, 1e-4, 'war_factory impact x');
  near(wfImpact.z, 0, 1e-4, 'war_factory impact z');

  // 3. Anti-Armor Turret building muzzle
  const pTurret = player.projectiles.get(103);
  const tLaunch = player.sampleProjectile(pTurret, 13);
  near(tLaunch.x, 15.2, 1e-4, 'anti_armor_turret east muzzle x');
  near(tLaunch.z, -100, 1e-4, 'anti_armor_turret muzzle z');
  const tLaunch3d = player.sampleProjectile(pTurret, 13, 0, true);
  near(tLaunch3d.y, 5 + 11.04, 1e-4, 'anti_armor_turret 3D muzzle height');
  const tImpact = player.sampleProjectile(pTurret, 24);
  near(tImpact.x, 100, 1e-4, 'anti_armor_turret impact x');
  near(tImpact.z, -100, 1e-4, 'anti_armor_turret impact z');

  // 4. Vulcan dual flame (3001) vs single-mount incendiary missile (3002)
  const pFlame = player.projectiles.get(104);
  const pBomb = player.projectiles.get(105);
  assert.equal(pFlame.mounts.length, 2);
  assert.equal(pBomb.mounts.length, 1);
  const nozzle0 = player.sampleProjectile(pFlame, 14, 0);
  const nozzle1 = player.sampleProjectile(pFlame, 14, 1);
  near(nozzle0.x, -100 - 11.28, 1e-4, 'vulcan left nozzle x');
  near(nozzle1.x, -100 + 11.28, 1e-4, 'vulcan right nozzle x');
  const bombLaunch = player.sampleProjectile(pBomb, 17);
  near(bombLaunch.x, -100 + 6.33, 1e-4, 'vulcan weapon 3 bomb pod x');
  near(bombLaunch.z, 5.94, 1e-4, 'vulcan weapon 3 bomb pod z');

  // Snapshots across flight and impact render cleanly with no NaN/Infinity
  for (const tick of [10, 12, 15, 19, 24]) {
    const svg = player.snapshot(tick);
    assert.doesNotMatch(svg, /NaN|Infinity/);
  }
});

test('player drives Centurion punch, Rhino Whirlwind spin, and beam/direct attack_cycles cleanly', () => {
  const N = 60;
  const timeline = makeBaseTimeline({
    ticks: N,
    units: [
      {
        id: 1,
        original_team: 0,
        kind: 'centurion',
        air: false,
        level: 1,
        radius: 1000,
        max_life: 15000,
        skills: [
          { slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_mode: 'normal', weapon_indices: [0], timing: { prepare_ms: 100, attack_point_ms: 100, backswing_ms: 0, cooling_ms: 100 } },
          { slot: 1, skill_key: 'melee_mode', tech_key: 'melee_mode', kind: 'direct', melee: true, weapon_mode: 'normal', preemptive: true, weapon_indices: [0], timing: { prepare_ms: 100, attack_point_ms: 800, backswing_ms: 200, cooling_ms: 0 } },
        ],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(-5000, N), y: encodeConst(0, N), z: encodeConst(0, N),
          body: encodeConst(900, N), turret: encodeConst(900, N),
          life: encodeConst(15000, N), motion: encodeConst(2, N),
          weapon_rotations: [],
        }],
        teams: [{ from: 1, to: N, team: 0 }],
        preemptive: [{ slot: 1, skill_key: 'melee_mode', from: 5, to: N, ready_tick: 15 }],
        attack_cycles: [
          { slot: 1, sequence: 0, attack_index: 0, start_tick: 20, impact_tick: 24, end_tick: 30, interval_ticks: 32, cancelled: false, target: { kind: 'unit', id: 4 } },
        ],
        skill_states: [{ slot: 1, from: 20, to: 23, status: 'prepare' }],
        skill_targets: [],
        lock_targets: [],
      },
      {
        id: 2,
        original_team: 0,
        kind: 'rhino',
        air: false,
        level: 1,
        radius: 1000,
        max_life: 18000,
        skills: [
          { slot: 0, skill_key: 'main', kind: 'direct', melee: true, weapon_indices: [0, 1] },
          { slot: 1, skill_key: 'whirlwind', tech_key: 'whirlwind', kind: 'around', melee: true, weapon_indices: [] },
        ],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(0, N), y: encodeConst(0, N), z: encodeConst(0, N),
          body: encodeConst(0, N), turret: null,
          life: encodeConst(18000, N), motion: encodeConst(2, N),
          weapon_rotations: [],
        }],
        teams: [{ from: 1, to: N, team: 0 }],
        attack_cycles: [
          { slot: 1, attack_index: 0, start_tick: 10, impact_tick: 23, end_tick: 36, cancelled: false, target: { kind: 'unit', id: 4 } },
        ],
        skill_states: [],
        skill_targets: [],
        lock_targets: [],
      },
      {
        id: 3,
        original_team: 0,
        kind: 'melting_point',
        air: false,
        level: 1,
        radius: 1500,
        max_life: 30000,
        skills: [
          { slot: 0, skill_key: 'main', kind: 'laser', melee: false, weapon_indices: [0] },
          { slot: 1, skill_key: 'energy_diffraction', tech_key: 'energy_diffraction', kind: 'laser', melee: false, weapon_indices: [1] },
        ],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(5000, N), y: encodeConst(0, N), z: encodeConst(0, N),
          body: encodeConst(0, N), turret: encodeConst(450, N),
          life: encodeConst(30000, N), motion: encodeConst(2, N),
          weapon_rotations: [],
        }],
        teams: [{ from: 1, to: N, team: 0 }],
        attack_cycles: [
          { slot: 1, attack_index: 0, start_tick: 15, impact_tick: 18, end_tick: 32, cancelled: false, target: { kind: 'unit', id: 4 } },
        ],
        skill_states: [{ slot: 1, from: 15, to: 17, status: 'prepare' }],
        skill_targets: [],
        lock_targets: [],
      },
      {
        id: 4,
        original_team: 1,
        kind: 'fortress',
        air: false,
        level: 1,
        radius: 1500,
        max_life: 40000,
        skills: [{ slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [0, 3] }],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(0, N), y: encodeConst(0, N), z: encodeConst(5000, N),
          body: encodeConst(1800, N), turret: encodeConst(1800, N),
          life: encodeConst(40000, N), motion: encodeConst(0, N),
          weapon_rotations: [],
        }],
        teams: [{ from: 1, to: N, team: 1 }],
        attack_cycles: [],
        skill_states: [],
        skill_targets: [],
        lock_targets: [],
      },
    ],
    events: [
      { kind: 'damage', tick: 18, source: { kind: 'unit', id: 3 }, target: { kind: 'unit', id: 4 }, skill_slot: 1, amount: 500, splash: 0 },
      { kind: 'damage', tick: 23, source: { kind: 'unit', id: 2 }, target: { kind: 'unit', id: 4 }, skill_slot: 1, amount: 800, splash: 1500 },
      { kind: 'damage', tick: 24, source: { kind: 'unit', id: 1 }, target: { kind: 'unit', id: 4 }, skill_slot: 1, amount: 1200, splash: 0 },
    ],
  });

  const player = bootPlayer(timeline);
  const [centurion, rhino, mp] = player.units;

  // Centurion preemptive transition blend (ticks 5..15 -> 50% at tick 10) and
  // melee lance thrust phase driven by catalog timing (800ms / 1000ms -> impact at 0.80)
  const cMid = player.samplePose(centurion, 10);
  assert.equal(cMid.mode, 'melee');
  assert.ok(cMid.modeBlend > 0.45 && cMid.modeBlend < 0.65, `centurion mid transition modeBlend=${cMid.modeBlend}`);
  const cPrep = player.samplePose(centurion, 21);
  assert.equal(cPrep.attacking, true);
  assert.equal(cPrep.mode, 'melee');
  assert.equal(cPrep.modeBlend, 1);
  assert.ok(cPrep.chargeIn < 0.2, `centurion prepare chargeIn=${cPrep.chargeIn}`);
  const cHit = player.samplePose(centurion, 24);
  assert.ok(cHit.strike > 0.72 && cHit.strike < 0.88, `centurion strike=${cHit.strike}`);
  assert.equal(cHit.fireAge, Infinity);

  // Rhino whirlwind spin driven by attack_cycles
  const rSpin = player.samplePose(rhino, 23);
  assert.ok(rSpin.spin > 0.3 && rSpin.spin < 0.6, `rhino spin=${rSpin.spin}`);

  // Melting Point laser beam cycle drives both strike & fireAge/fireWeapon/fireSkillKey
  const mpBeam = player.samplePose(mp, 20);
  assert.ok(mpBeam.strike > 0 && mpBeam.strike < 1, `melting_point beam strike=${mpBeam.strike}`);
  assert.equal(mpBeam.fireSkillKey, 'energy_diffraction');
  assert.equal(mpBeam.fireWeapon, 1);
  assert.ok(mpBeam.fireAge < 0.25, `melting_point beam fireAge=${mpBeam.fireAge}`);

  // 2D SVG rendering across beam, spin, and lance thrust ticks produces clean finite SVG
  for (const tick of [18, 23, 24]) {
    const svg = player.snapshot(tick);
    assert.doesNotMatch(svg, /NaN|Infinity/);
  }

  // 3D Centurion dual-wield and melee lance/shield modes change the rig relative to rest
  const { Sprites, Scene3D, Models3D } = loadRuntime();
  const rig = new Scene3D.Rig();
  const drawCent = (overrides) => {
    rig.clear();
    Models3D.draw(rig, { kind: 'centurion', air: false }, Object.assign(Sprites.pose(), overrides), 0, 0, 0, 0, 1, 100);
    return rig.batches.map((b) => b.data.slice(0, b.count * 20));
  };
  const centRest = drawCent({});
  assert.notDeepEqual(drawCent({ mode: 'dual', modeBlend: 1 }), centRest, '3D centurion dual-wield must add second autocannon');
  assert.notDeepEqual(drawCent({ mode: 'melee', modeBlend: 1, strike: 0.76 }), centRest, '3D centurion melee lance must change rig');
});

test('player renders continuous Hacker control beams without damage events and Abyss horizontal vs vertical sweeps', () => {
  const N = 60;
  const makeUnit = (id, kind, team, x, z, extra = {}) => ({
    id, original_team: team, kind, air: kind === 'abyss', level: 1,
    radius: kind === 'abyss' ? 2000 : 1000, max_life: 10000,
    skills: [],
    spans: [{
      from: 1, to: N, rebirth_count: 0,
      x: encodeConst(x, N), y: encodeConst(kind === 'abyss' ? 7000 : 0, N), z: encodeConst(z, N),
      body: encodeConst(0, N), turret: encodeConst(0, N),
      life: encodeConst(10000, N), motion: encodeConst(2, N),
      weapon_rotations: [],
    }],
    teams: [{ from: 1, to: N, team }],
    controls: [],
    attack_cycles: [],
    skill_states: [],
    skill_targets: [],
    lock_targets: [],
    ...extra,
  });

  // 1. Hacker control beam without ANY damage events
  const hackerTimeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'hacker', 0, 0, -5000, {
        skills: [
          { slot: 0, skill_key: 'main', kind: 'control_beam', melee: false, weapon_indices: [4] },
          { slot: 1, skill_key: 'multi_control', tech_key: 'multi_control', kind: 'control_beam', melee: false, weapon_indices: [0] },
        ],
        skill_states: [
          { slot: 0, status: 'attack', from: 10, to: 30 },
          { slot: 1, status: 'attack', from: 10, to: 30 },
        ],
        skill_targets: [
          { slot: 0, from: 10, to: 30, target: { kind: 'unit', id: 2 } },
          { slot: 1, from: 10, to: 30, target: { kind: 'unit', id: 3 } },
        ],
      }),
      makeUnit(2, 'crawler', 1, -1500, 2000, {
        controls: [{ from: 10, to: 30, progress: encodeConst(5000, 21), sources: [{ kind: 'unit', id: 1 }] }],
      }),
      makeUnit(3, 'crawler', 1, 1500, 2000, {
        controls: [{ from: 10, to: 30, progress: encodeConst(3000, 21), sources: [{ kind: 'unit', id: 1 }] }],
      }),
    ],
    events: [],
  });
  const hPlayer = bootPlayer(hackerTimeline);
  const svgIdle = hPlayer.snapshot(5);
  const svgBeam = hPlayer.snapshot(20);
  assert.doesNotMatch(svgBeam, /NaN|Infinity/);
  assert.match(svgBeam, /#ff00a0/, 'active Hacker control beam must render magenta chain stroke');
  assert.doesNotMatch(svgIdle, /#ff00a0/, 'idle Hacker must not render control beam');
  // Verify all 5 Hacker control claw tips are distinct and ordered by native weapon index (0..4):
  // left outer (-10), left inner (-4.6), right inner (+4.6), right outer (+8.2), center claw (0, -9).
  const { Sprites } = loadRuntime();
  const clawTips = [0, 1, 2, 3, 4].map((w) => Sprites.weaponMuzzles('hacker', w === 4 ? 'main' : 'multi_control', w, 0, 0)[0]);
  assert.ok(clawTips[0].tip[0] < clawTips[1].tip[0] && clawTips[1].tip[0] < 0);
  assert.ok(clawTips[3].tip[0] > clawTips[2].tip[0] && clawTips[2].tip[0] > 0);
  assert.equal(clawTips[4].tip[0], 0, '5th middle control claw must sit on centerline');
  assert.ok(clawTips[4].tip[1] < -5, '5th middle control claw tip must extend forward past the core');
  // Base Hacker without multi_control emits 5 converging beams (center + 4 auxiliary side claws).
  const baseHackerTimeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'hacker', 0, 0, -5000, {
        skills: [{ slot: 0, skill_key: 'main', kind: 'control_beam', melee: false, weapon_indices: [4] }],
        skill_states: [{ slot: 0, status: 'attack', from: 10, to: 30 }],
        skill_targets: [{ slot: 0, from: 10, to: 30, target: { kind: 'unit', id: 2 } }],
      }),
      makeUnit(2, 'crawler', 1, 0, 2000),
    ],
    events: [],
  });
  const baseHackerSvg = bootPlayer(baseHackerTimeline).snapshot(20);
  assert.doesNotMatch(baseHackerSvg, /NaN|Infinity/);
  const magentaChains = (baseHackerSvg.match(/stroke="#ff00a0"/g) || []).length;
  assert.equal(magentaChains, 5, `base Hacker must emit 5 converging beams from all 5 claw tips, got ${magentaChains}`);
  // Damaged unit on flip tick (ctrlProg > life): control overlay on HP bar must clamp to remaining HP edge.
  const clampTimeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'hacker', 0, 0, -5000, {
        skills: [{ slot: 0, skill_key: 'main', kind: 'control_beam', melee: false, weapon_indices: [4] }],
        skill_states: [{ slot: 0, status: 'attack', from: 10, to: 30 }],
        skill_targets: [{ slot: 0, from: 10, to: 30, target: { kind: 'unit', id: 2 } }],
      }),
      makeUnit(2, 'crawler', 1, 0, 2000, {
        max_life: 250,
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(0, N), y: encodeConst(0, N), z: encodeConst(2000, N),
          body: encodeConst(1800, N), life: encodeConst(150, N), max_life: encodeConst(250, N),
          motion: encodeConst(0, N), weapon_rotations: [],
        }],
        controls: [{ from: 10, to: 30, progress: encodeConst(600, 21), sources: [{ kind: 'unit', id: 1 }] }],
      }),
    ],
    events: [],
  });
  const clampSvg = bootPlayer(clampTimeline).snapshot(20);
  const paths = [...clampSvg.matchAll(/<path[^>]*>/g)].map((m) => m[0]);
  const ctlIdx = paths.findIndex((p) => p.includes('fill="#a86bff"'));
  assert.ok(ctlIdx >= 1, 'control progress overlay must draw on damaged unit HP bar');
  const barWidth = (path) => {
    const xs = [...path.matchAll(/[ML](-?\d+(?:\.\d+)?) /g)].map((m) => Number(m[1]));
    return Math.max(...xs) - Math.min(...xs);
  };
  const hpW = barWidth(paths[ctlIdx - 1]);
  const ctlW = barWidth(paths[ctlIdx]);
  assert.ok(Math.abs(ctlW - hpW) < 1e-3, `clamped control bar (${ctlW}) must match remaining HP width (${hpW}), never overflow`);

  // 2. Abyss Horizontal vs Vertical runtime SweepStroke geometry + opposing shield clipping
  const makeAbyssTimeline = (start, end, withShield = false) => makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'abyss', 0, 0, -10000, {
        skills: [{
          slot: 0, skill_key: 'main', kind: 'sweep', melee: false, weapon_mode: 'normal', weapon_indices: [3],
          timing: { prepare_ms: 0, attack_point_ms: 0, backswing_ms: 0, cooling_ms: 0 },
        }],
        attack_cycles: [{
          slot: 0, sequence: 0, start_tick: 10, impact_tick: 12, attacking_end_tick: 49, end_tick: 49,
          interval_ticks: 80, attack_index: 0, target: { kind: 'unit', id: 2 },
          sweep: { start, end, width: 1000, duration_ticks: 40, targets_air: false, crosses_shields: false },
        }],
      }),
      makeUnit(2, 'crawler', 1, 0, 5000),
    ],
    shields: withShield ? [{
      id: 1, team: 1, source: 'owner_advanced', round_policy: 'remove',
      from: 1, to: N,
      x: encodeConst(0, N), z: encodeConst(5000, N), radius: encodeConst(3000, N),
      energy: encodeConst(10000, N), max_energy: encodeConst(10000, N), active: encodeConst(1, N),
    }] : [],
    events: [],
  });
  const horizPlayer = bootPlayer(makeAbyssTimeline([-8000, 5000], [8000, 5000]));
  const windupSvg = horizPlayer.snapshot(10);
  const horizSvg = horizPlayer.snapshot(30);
  const vertSvg = bootPlayer(makeAbyssTimeline([0, -3000], [0, 13000])).snapshot(30);
  const shieldedSvg = bootPlayer(makeAbyssTimeline([-8000, 5000], [8000, 5000], true)).snapshot(30);
  assert.doesNotMatch(windupSvg, /#bc35ff/, 'Abyss must not emit sweep beam during Before wind-up prior to impact_tick');
  assert.doesNotMatch(horizSvg, /NaN|Infinity/);
  assert.doesNotMatch(vertSvg, /NaN|Infinity/);
  assert.doesNotMatch(shieldedSvg, /NaN|Infinity/);
  assert.match(horizSvg, /#bc35ff/, 'Abyss horizontal sweep must draw violet plasma strip');
  assert.match(vertSvg, /#bc35ff/, 'Abyss vertical sweep must draw violet plasma strip');
  assert.notEqual(horizSvg, vertSvg, 'Horizontal and Vertical sweeps must produce distinct laser paths');
  assert.match(shieldedSvg, /#74d8ff/, 'Sweep hitting opposing energy shield must clip onto shield shell with cyan flare');

  // 3. Steel Ball twin concurrent lasers + Void Eye dynamic UnitSpan.domain under EMP
  const twinAndEmpTimeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'steel_ball', 0, 0, -3000, {
        air: false,
        skills: [{
          slot: 0, skill_key: 'main', kind: 'laser', melee: false, weapon_mode: 'normal', weapon_indices: [0, 1],
          timing: { prepare_ms: 400, attack_point_ms: 0, backswing_ms: 0, cooling_ms: 0 },
        }],
      }),
      makeUnit(2, 'void_eye', 1, 0, 3000, {
        air: true,
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(0, N), y: encodeConst(4000, N), z: encodeConst(3000, N),
          body: encodeConst(1800, N), turret: encodeConst(1800, N),
          life: encodeConst(10000, N), motion: encodeConst(0, N),
          domain: [1, String(19), -1, String(39)],
          weapon_rotations: [],
        }],
        tech_disabled: [{ from: 21, to: N }],
      }),
    ],
    events: [
      { kind: 'damage', tick: 15, source: { kind: 'unit', id: 1 }, target: { kind: 'unit', id: 2 }, skill_slot: 0, amount: 300, splash: 0 },
    ],
  });
  const twinPlayer = bootPlayer(twinAndEmpTimeline);
  const svgTwin = twinPlayer.snapshot(15);
  assert.doesNotMatch(svgTwin, /NaN|Infinity/);
  const whiteBeams = (svgTwin.match(/stroke="#ffffff"/g) || []).length;
  assert.ok(whiteBeams >= 2, `Steel Ball must emit twin concurrent laser beams, got ${whiteBeams}`);
  const svgLanded = twinPlayer.snapshot(25);
  assert.doesNotMatch(svgLanded, /NaN|Infinity/);
  assert.notEqual(svgTwin, svgLanded, 'EMP landing must transition Void Eye from air to ground layer');
});

test('Centurion 3-stage melee transformation and 4-move pile-bunker choreography anchor impact at 0.80', () => {
  const { Sprites, SnapshotContext, Scene3D, Models3D } = loadRuntime();

  // 1. Kinematic phase invariants (`Sprites.centurionState`)
  const rest = Sprites.centurionState(Sprites.pose());
  assert.equal(rest.isMelee, false);
  assert.equal(rest.showGun, true);
  assert.equal(rest.armHeld, false);
  assert.equal(rest.rackUnfold, 0);
  assert.equal(rest.shieldArm, 0);
  assert.equal(rest.piston, 0);

  // Three-stage `TransToMelee` / `DoubleTransToMelee` progression
  const s1 = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 0.2, dualRanged: true }));
  assert.equal(s1.showGun, true);
  assert.equal(s1.dualDrop, true);
  assert.ok(s1.gunDrop > 0.3 && s1.gunDrop < 1);
  assert.equal(s1.armHeld, false);

  const s2 = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 0.45 }));
  assert.equal(s2.showGun, false);
  assert.equal(s2.armHeld, false);
  assert.ok(s2.rackSwing > 0.5 && s2.rackUnfold > 0.5, 'Stage 2 swings and unfolds folded back pile-bunker');
  assert.ok(s2.shieldArm > 0.3 && s2.shieldArm < 1, 'Stage 2 sweeps kite shield onto left arm');

  const s3 = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 0.8 }));
  assert.equal(s3.armHeld, true, 'Stage 3 hands unfolded pile-bunker to right arm');
  assert.equal(s3.shieldArm, 1);
  assert.ok(s3.piston > 0.4, 'Stage 3 performs brief chamber test-fire pulse around 0.80');

  const idle = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 1 }));
  assert.equal(idle.armHeld, true);
  assert.equal(idle.armSettle, 1);
  assert.equal(idle.piston, 0);
  assert.equal(idle.torsoYaw, 0);

  // 4-move strike rotation anchored strictly at catalog impact phase 0.80
  for (const move of [0, 3]) {
    const w = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 1, strike: 0.54, strikeIndex: move }));
    const hit = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 1, strike: 0.8, strikeIndex: move }));
    const rec = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 1, strike: 0.92, strikeIndex: move }));
    assert.ok(w.windup > 0.99 && w.piston === 0 && w.torsoYaw > 0.3, `move ${move} winds torso right with stake retracted`);
    assert.equal(hit.drive, 1, `move ${move} peaks drive strictly at 0.80`);
    assert.equal(hit.piston, 1, `move ${move} fires pile-bunker piston to 1.0 strictly at 0.80`);
    assert.ok(hit.torsoYaw < -0.8, `move ${move} twists torso hard left on thrust`);
    assert.equal(rec.piston, 0, `move ${move} retracts pile-bunker stake by 0.92`);
  }

  const sweepHit = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 1, strike: 0.8, strikeIndex: 1 }));
  assert.equal(sweepHit.cleaveFlash, 1);
  assert.ok(sweepHit.piston > 0 && sweepHit.piston < 0.3);

  const bashWind = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 1, strike: 0.54, strikeIndex: 2 }));
  const bashHit = Sprites.centurionState(Object.assign(Sprites.pose(), { mode: 'melee', modeBlend: 1, strike: 0.8, strikeIndex: 2 }));
  assert.ok(bashWind.torsoYaw < -0.5, 'shield bash winds torso left');
  assert.ok(bashHit.torsoYaw > 0.9 && bashHit.bashFlash === 1 && bashHit.piston === 0, 'shield bash drives torso hard right with shield impact at 0.80');

  // 2. Both 2D sprite and 3D rig produce distinct finite frames across transition & strikes
  const rig = new Scene3D.Rig();
  const draw2D = (ov) => {
    const c = new SnapshotContext();
    Sprites.setScale(0.1);
    Sprites.drawUnit(c, 'centurion', Object.assign(Sprites.pose(), ov), 11);
    return c.snapshot('centurion');
  };
  const draw3D = (ov) => {
    rig.clear();
    Models3D.draw(rig, { kind: 'centurion', air: false }, Object.assign(Sprites.pose(), ov), 0, 0, 0, 0, 1, 100);
    assert.equal(rig.depth, 0);
    return rig.batches.map((b) => Array.from(b.data.slice(0, b.count * 20)));
  };

  const svgT1 = draw2D({ mode: 'melee', modeBlend: 0.2, dualRanged: true });
  const svgT2 = draw2D({ mode: 'melee', modeBlend: 0.45 });
  const svgIdle = draw2D({ mode: 'melee', modeBlend: 1 });
  const svgM0 = draw2D({ mode: 'melee', modeBlend: 1, strike: 0.8, strikeIndex: 0 });
  const svgM2 = draw2D({ mode: 'melee', modeBlend: 1, strike: 0.8, strikeIndex: 2 });
  for (const s of [svgT1, svgT2, svgIdle, svgM0, svgM2]) assert.doesNotMatch(s, /NaN|Infinity/);
  assert.notEqual(svgT1, svgT2, 'Stage 1 gun toss and Stage 2 unfold differ in 2D');
  assert.notEqual(svgT2, svgIdle, 'Stage 2 unfold and MeleeIdle differ in 2D');
  assert.notEqual(svgM0, svgM2, 'Horizontal thrust and shield bash differ in 2D');
  assert.match(svgM0, /#e2a829/, '2D pile-bunker includes yellow-black hazard breech detail');

  const r3Idle = draw3D({ mode: 'melee', modeBlend: 1 });
  const r3End = draw3D({ mode: 'melee', modeBlend: 1, strike: 1, strikeIndex: 0 });
  assert.deepEqual(r3Idle, r3End, '3D Centurion returns cleanly to MeleeIdle at strike=1.0');
  for (const ov of [
    { mode: 'melee', modeBlend: 0.2, dualRanged: true },
    { mode: 'melee', modeBlend: 0.45 },
    { mode: 'melee', modeBlend: 0.8 },
    { mode: 'melee', modeBlend: 1, strike: 0.8, strikeIndex: 0 },
    { mode: 'melee', modeBlend: 1, strike: 0.8, strikeIndex: 1 },
    { mode: 'melee', modeBlend: 1, strike: 0.8, strikeIndex: 2 },
    { mode: 'melee', modeBlend: 1, strike: 0.8, strikeIndex: 3 },
  ]) {
    const batches = draw3D(ov);
    assert.ok(batches.every((arr) => arr.every(Number.isFinite)), '3D Centurion matrices stay finite');
  }

  // 3. Player timeline integration: Centurion with Dual Wield entering preemptive melee
  const N = 80;
  const makeTestUnit = (id, kind, team, x, z, extra = {}) => ({
    id, original_team: team, kind, air: false, level: 1,
    radius: 1000, max_life: 10000,
    skills: [],
    spans: [{
      from: 1, to: N, rebirth_count: 0,
      x: encodeConst(x, N), y: encodeConst(0, N), z: encodeConst(z, N),
      body: encodeConst(0, N), turret: encodeConst(0, N),
      life: encodeConst(10000, N), motion: encodeConst(2, N),
      weapon_rotations: [],
    }],
    teams: [{ from: 1, to: N, team }],
    controls: [],
    attack_cycles: [],
    skill_states: [],
    skill_targets: [],
    lock_targets: [],
    ...extra,
  });
  const centTimeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeTestUnit(1, 'centurion', 0, 0, -2000, {
        skills: [
          { slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_mode: 'normal', weapon_indices: [0], timing: { prepare_ms: 100, attack_point_ms: 100, backswing_ms: 0, cooling_ms: 100 } },
          { slot: 1, skill_key: 'dual_wield', tech_key: 'dual_wield', kind: 'projectile', melee: false, weapon_mode: 'side_arm', weapon_indices: [1], timing: { prepare_ms: 100, attack_point_ms: 100, backswing_ms: 0, cooling_ms: 100 } },
          { slot: 2, skill_key: 'melee_mode', tech_key: 'melee_mode', kind: 'direct', melee: true, weapon_mode: 'normal', weapon_indices: [0], timing: { prepare_ms: 0, attack_point_ms: 800, backswing_ms: 200, cooling_ms: 0 } },
        ],
        preemptive: [{ slot: 2, skill_key: 'melee_mode', from: 10, to: N, ready_tick: 40 }],
        attack_cycles: [{ slot: 2, start_tick: 45, impact_tick: 61, end_tick: 65, sequence: 0, interval_ticks: 32 }],
      }),
      makeTestUnit(2, 'fortress', 1, 0, 2000),
    ],
    events: [],
  });
  const pl = bootPlayer(centTimeline);
  const svgDual = pl.snapshot(5);
  const svgTransDrop = pl.snapshot(15);
  const svgTransUnfold = pl.snapshot(24);
  const svgHit = pl.snapshot(61);
  for (const s of [svgDual, svgTransDrop, svgTransUnfold, svgHit]) assert.doesNotMatch(s, /NaN|Infinity/);
  assert.notEqual(svgDual, svgTransDrop, 'Dual-wield gun toss animates continuously during preemptive transition');
  assert.notEqual(svgTransDrop, svgTransUnfold, 'Preemptive transition unfolds pile-bunker in Stage 2');
  assert.match(svgHit, /#ffbb55/, 'Melee impact frame renders pile-bunker muzzle shockwave at impact_tick');
});

test('trajectory collinearity: Mountain pivotFrame, Overlord point-blank clamp, vertical climb facing, Centurion EMP fallback, Wraith hull stability', () => {
  const N = 50;
  const makeUnit = (id, kind, team, x, z, extra = {}) => ({
    id, original_team: team, kind, air: kind === 'overlord' || kind === 'wraith', level: 1,
    radius: 1000, max_life: 20000,
    skills: [],
    spans: [{
      from: 1, to: N, rebirth_count: 0,
      x: encodeConst(x, N), y: encodeConst(kind === 'overlord' || kind === 'wraith' ? 7000 : 0, N), z: encodeConst(z, N),
      body: encodeConst(0, N), turret: encodeConst(0, N),
      life: encodeConst(20000, N), motion: encodeConst(2, N),
      weapon_rotations: [],
    }],
    teams: [{ from: 1, to: N, team }],
    controls: [], attack_cycles: [], skill_states: [], skill_targets: [], lock_targets: [],
    ...extra,
  });

  const timeline = makeBaseTimeline({
    ticks: N,
    units: [
      // 1. Mountain: body North (0), turret East (900), standalone w3 aimed South (1800)
      makeUnit(1, 'mountain', 0, 0, 0, {
        skills: [{ slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [3, 4, 5, 6] }],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(0, N), y: encodeConst(0, N), z: encodeConst(0, N),
          body: encodeConst(0, N), turret: encodeConst(900, N),
          life: encodeConst(20000, N), motion: encodeConst(2, N),
          weapon_rotations: [{ slot: 0, weapon_index: 3, rotation: encodeConst(1800, N) }],
        }],
      }),
      // 2. Overlord: air unit firing point-blank at target 20m North (shorter than 32.21m barrel)
      makeUnit(2, 'overlord', 0, 0, 0, {
        skills: [{ slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [2, 3] }],
      }),
      // 3. Red Farseer: facing South (1800), vertical climb pre_flight_height on first 4 ticks
      makeUnit(3, 'farseer', 1, 0, 10000, {
        skills: [{ slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [0] }],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(0, N), y: encodeConst(0, N), z: encodeConst(10000, N),
          body: encodeConst(1800, N), turret: encodeConst(1800, N),
          life: encodeConst(20000, N), motion: encodeConst(2, N),
          weapon_rotations: [],
        }],
      }),
      // 4. Centurion with dual_wield EMP-disabled at ticks 20..35
      makeUnit(4, 'centurion', 0, -5000, 0, {
        skills: [
          { slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_mode: 'normal', weapon_indices: [0] },
          { slot: 1, skill_key: 'dual_wield', tech_key: 'dual_wield', kind: 'projectile', melee: false, weapon_mode: 'side_arm', weapon_indices: [2] },
        ],
        tech_disabled: [{ from: 20, to: 35 }],
      }),
      // 5. Wraith with turret: null and independent ventral weapon_rotations
      makeUnit(5, 'wraith', 0, 5000, 0, {
        skills: [{ slot: 0, skill_key: 'main', kind: 'projectile', melee: false, weapon_indices: [0, 1, 2, 3, 4, 5, 6, 7] }],
        spans: [{
          from: 1, to: N, rebirth_count: 0,
          x: encodeConst(5000, N), y: encodeConst(7000, N), z: encodeConst(0, N),
          body: encodeConst(0, N), turret: null,
          life: encodeConst(20000, N), motion: encodeConst(2, N),
          weapon_rotations: [{ slot: 0, weapon_index: 2, rotation: encodeConst(1200, N) }],
        }],
      }),
    ],
    projectiles: [
      // Mountain w3 shot (201, delta-encoded coordinates)
      {
        id: 201, team: 0, owner: { kind: 'unit', id: 1 }, skill_slot: 0, weapon_index: 3,
        fired_tick: 10, from: 10, to: 19,
        x: encodeConst(-225, 10), y: encodeConst(0, 10), z: [0, -2000, -2000, -2000, -2000, -2000, -2000, -2000, -2000, -2000],
      },
      // Overlord point-blank shot (202): target at z=+20m (2000 cm), delta-encoded +360 cm/tick
      {
        id: 202, team: 0, owner: { kind: 'unit', id: 2 }, skill_slot: 0, weapon_index: 2,
        fired_tick: 10, from: 10, to: 15,
        x: encodeConst(0, 6), y: [7000, -1200, -1200, -1200, -1200, -1200], z: [200, 360, 360, 360, 360, 360],
      },
      // Red Farseer vertical-climb missile (203): first 4 ticks rise vertically at x=0, z=10000, then fly South to z=0
      {
        id: 203, team: 1, owner: { kind: 'unit', id: 3 }, skill_slot: 0, weapon_index: 0,
        fired_tick: 10, from: 10, to: 19,
        x: encodeConst(0, 10),
        y: [0, 800, 800, 800, 0, -400, -400, -400, -600, -500],
        z: [10000, 0, 0, 0, -2000, -2000, -2000, -2000, -1000, -1000],
      },
      // Centurion pre-EMP shot (204, tick 5) & during-EMP shot (205, tick 25)
      {
        id: 204, team: 0, owner: { kind: 'unit', id: 4 }, skill_slot: 0, weapon_index: 0,
        fired_tick: 5, from: 5, to: 14,
        x: encodeConst(-5000, 10), y: encodeConst(100, 10), z: [1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000],
      },
      {
        id: 205, team: 0, owner: { kind: 'unit', id: 4 }, skill_slot: 0, weapon_index: 0,
        fired_tick: 25, from: 25, to: 34,
        x: encodeConst(-5000, 10), y: encodeConst(100, 10), z: [1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000],
      },
    ],
    events: [
      { kind: 'projectile_released', tick: 10, subject: { kind: 'projectile', id: 201 }, source: { kind: 'unit', id: 1 }, skill_slot: 0, weapon_index: 3, splash: 0 },
      { kind: 'projectile_removed', tick: 20, subject: { kind: 'projectile', id: 201 }, x: -225, y: 0, z: -20000, intercepted: false },
      { kind: 'projectile_released', tick: 10, subject: { kind: 'projectile', id: 202 }, source: { kind: 'unit', id: 2 }, skill_slot: 0, weapon_index: 2, splash: 0 },
      { kind: 'projectile_removed', tick: 16, subject: { kind: 'projectile', id: 202 }, x: 0, y: 0, z: 2000, intercepted: false },
      { kind: 'projectile_released', tick: 10, subject: { kind: 'projectile', id: 203 }, source: { kind: 'unit', id: 3 }, skill_slot: 0, weapon_index: 0, splash: 0 },
      { kind: 'projectile_removed', tick: 20, subject: { kind: 'projectile', id: 203 }, x: 0, y: 0, z: 0, intercepted: false },
      { kind: 'projectile_released', tick: 5, subject: { kind: 'projectile', id: 204 }, source: { kind: 'unit', id: 4 }, skill_slot: 0, weapon_index: 0, splash: 0 },
      { kind: 'projectile_removed', tick: 15, subject: { kind: 'projectile', id: 204 }, x: -5000, y: 100, z: 10000, intercepted: false },
      { kind: 'projectile_released', tick: 25, subject: { kind: 'projectile', id: 205 }, source: { kind: 'unit', id: 4 }, skill_slot: 0, weapon_index: 0, splash: 0 },
      { kind: 'projectile_removed', tick: 35, subject: { kind: 'projectile', id: 205 }, x: -5000, y: 100, z: 10000, intercepted: false },
    ],
  });

  const player = bootPlayer(timeline);
  player.view.s = 3; // scale = 1

  // 1. Mountain pivotFrame:'turret' -> pivot [-28.31, 2.25] rotated East = (-2.25, +28.31), tip [0,-25.80] rotated South = (0, -25.80)
  const mtnShot = player.projectiles.get(201);
  const mtnLaunch = player.sampleProjectile(mtnShot, 9, 0, true);
  near(mtnLaunch.x, -2.25, 1e-4, 'mountain w3 pivotFrame:turret x');
  near(mtnLaunch.z, 28.31 - 25.80, 1e-4, 'mountain w3 pivotFrame:turret z');
  near(mtnLaunch.y, 32.87, 1e-4, 'mountain w3 3D muzzle height');

  // 2. Overlord point-blank clamp: never spawns beyond target or flies backwards
  const ovShot = player.projectiles.get(202);
  const ov0 = player.sampleProjectile(ovShot, 9, 0, true);
  const ovMid = player.sampleProjectile(ovShot, 12.5, 0, true);
  const ovEnd = player.sampleProjectile(ovShot, 16, 0, true);
  assert.ok(ov0.z < ovEnd.z, `point-blank Overlord launch z=${ov0.z} must stay behind impact z=${ovEnd.z}`);
  assert.ok(ov0.z < ovMid.z && ovMid.z < ovEnd.z, `point-blank Overlord flight must advance monotonically (${ov0.z} -> ${ovMid.z} -> ${ovEnd.z})`);
  assert.ok(ov0.y < 70, `Overlord 3D chin cannon launch y=${ov0.y} must sit below hull altitude 70`);

  // 3. Red Farseer vertical climb never snaps facing to 0° North
  const fsShot = player.projectiles.get(203);
  const [, climbFacing] = player.sampleFlight(fsShot, 10, 0.3, false);
  const southDiff = Math.abs((((climbFacing - 1800) % 3600) + 5400) % 3600 - 1800);
  assert.ok(southDiff < 150, `Red Farseer climbing missile must face South (~1800), got ${climbFacing}`);

  // 4. Centurion EMP-disabled dual_wield falls back to default single-rifle muzzle x=+6.25
  const preEmp = player.sampleProjectile(player.projectiles.get(204), 4);
  const duringEmp = player.sampleProjectile(player.projectiles.get(205), 24);
  near(preEmp.x, -50 + 7.60, 1e-4, 'Centurion pre-EMP dual_wield main muzzle x');
  near(duringEmp.x, -50 + 6.25, 1e-4, 'Centurion EMP-disabled main muzzle falls back to default x');

  // 5. Wraith pose keeps turret=0 while exposing weaponRotations
  const wraith = player.units[4];
  const wPose = player.samplePose(wraith, 12);
  assert.equal(wPose.turret, 0, 'Wraith hull pose.turret must remain 0');
  assert.ok(wPose.weaponRotations instanceof Map && wPose.weaponRotations.has(2), 'Wraith must expose weaponRotations');
});

test('Raiden coil 2 lightning, Abyss 2D draw order over air sprite, and directional melee VFX heading', () => {
  const N = 40;
  const makeUnit = (id, kind, team, x, z, extra = {}) => ({
    id, original_team: team, kind, air: kind === 'raiden' || kind === 'abyss', level: 1,
    radius: 1000, max_life: 20000,
    skills: [],
    spans: [{
      from: 1, to: N, rebirth_count: 0,
      x: encodeConst(x, N), y: encodeConst(kind === 'raiden' || kind === 'abyss' ? 7000 : 0, N), z: encodeConst(z, N),
      body: encodeConst(0, N), turret: encodeConst(0, N),
      life: encodeConst(20000, N), motion: encodeConst(2, N),
      weapon_rotations: [],
    }],
    teams: [{ from: 1, to: N, team }],
    controls: [], attack_cycles: [], skill_states: [], skill_targets: [], lock_targets: [],
    ...extra,
  });

  // 1. Raiden 3-target lightning cycles coils 0, 1, and central coil 2 ([0, -8.4])
  const { Sprites } = loadRuntime();
  const coil2 = Sprites.weaponMuzzles('raiden', 'main', 2, 0, 0)[0];
  near(coil2.tip[0], 0, 1e-4, 'raiden central coil 2 x');
  near(coil2.tip[1], -8.4, 1e-4, 'raiden central coil 2 d');
  const raidenTimeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'raiden', 0, 0, -4000, {
        skills: [{ slot: 0, skill_key: 'main', kind: 'direct', melee: false, weapon_indices: [0, 1, 2] }],
      }),
      makeUnit(2, 'crawler', 1, -2000, 4000),
      makeUnit(3, 'crawler', 1, 0, 4000),
      makeUnit(4, 'crawler', 1, 2000, 4000),
    ],
    events: [
      { kind: 'damage', tick: 15, source: { kind: 'unit', id: 1 }, target: { kind: 'unit', id: 2 }, skill_slot: 0, amount: 400, splash: 0 },
      { kind: 'damage', tick: 15, source: { kind: 'unit', id: 1 }, target: { kind: 'unit', id: 3 }, skill_slot: 0, amount: 400, splash: 0 },
      { kind: 'damage', tick: 15, source: { kind: 'unit', id: 1 }, target: { kind: 'unit', id: 4 }, skill_slot: 0, amount: 400, splash: 0 },
    ],
  });
  const raidenSvg = bootPlayer(raidenTimeline).snapshot(15);
  assert.doesNotMatch(raidenSvg, /NaN|Infinity/);

  // 2. Abyss 2D sweep draws beam AFTER air units (so iris beam origin is never buried under hull)
  const abyssTimeline = makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'abyss', 0, 0, -5000, {
        skills: [{ slot: 0, skill_key: 'main', kind: 'sweep', melee: false, weapon_indices: [3] }],
        attack_cycles: [{
          slot: 0, sequence: 0, start_tick: 10, impact_tick: 10, attacking_end_tick: 30, end_tick: 30,
          interval_ticks: 60, attack_index: 0, target: { kind: 'unit', id: 2 },
          sweep: { start: [-4000, 4000], end: [4000, 4000], width: 1000, duration_ticks: 20, targets_air: false, crosses_shields: false },
        }],
      }),
      makeUnit(2, 'crawler', 1, 0, 4000),
    ],
  });
  const abyssSvg = bootPlayer(abyssTimeline).snapshot(20);
  const defsEnd = abyssSvg.indexOf('</defs>');
  const body = defsEnd >= 0 ? abyssSvg.slice(defsEnd) : abyssSvg;
  const hullIdx = body.lastIndexOf('fill="#e6e9ee"'); // Abyss white hull armor
  const sweepIdx = body.indexOf('stroke="#bc35ff"'); // Abyss violet sweep laser
  assert.ok(hullIdx > 0 && sweepIdx > hullIdx, `2D sweep beam (${sweepIdx}) must paint over air unit hull (${hullIdx})`);

  // 3. Directional melee VFX rotates along attacker -> target heading (East vs West differ)
  const makeMeleeTimeline = (attackerX) => makeBaseTimeline({
    ticks: N,
    units: [
      makeUnit(1, 'centurion', 0, attackerX, 0, {
        skills: [{ slot: 0, skill_key: 'melee_mode', kind: 'direct', melee: true, weapon_indices: [0] }],
      }),
      makeUnit(2, 'fortress', 1, 0, 0),
    ],
    events: [
      { kind: 'damage', tick: 15, source: { kind: 'unit', id: 1 }, target: { kind: 'unit', id: 2 }, skill_slot: 0, amount: 1000, splash: 0 },
    ],
  });
  const eastSvg = bootPlayer(makeMeleeTimeline(-3000)).snapshot(15);
  const westSvg = bootPlayer(makeMeleeTimeline(3000)).snapshot(15);
  assert.match(eastSvg, /#ff9513/);
  assert.match(westSvg, /#ff9513/);
  const extractLancePaths = (svg) => [...svg.matchAll(/<path[^>]*stroke="#ff9513"[^>]*>/g)]
    .map((m) => m[0])
    .join('|');
  const eastPaths = extractLancePaths(eastSvg);
  const westPaths = extractLancePaths(westSvg);
  assert.ok(eastPaths.length > 0 && westPaths.length > 0, 'both melee frames must render lance thrust path');
  assert.notEqual(eastPaths, westPaths, 'Directional melee lance VFX must align with attacker->target heading');
});
