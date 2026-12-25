import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  loadPlayerAssets,
  resetPlayerAssetsCache,
} from '../src/player/assets.ts';

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const refUnits = JSON.parse(read('./fixtures/reference/data/units.json'));
const refTechs = JSON.parse(read('./fixtures/reference/data/technologies.json'));
const refSkills = JSON.parse(read('./fixtures/reference/data/commander_skills.json'));
const refOfficers = JSON.parse(read('./fixtures/reference/data/officers.json'));
const refMeta = JSON.parse(read('./fixtures/reference/data/meta.json'));

function makeReferenceCatalog() {
  return {
    schema_version: 1,
    build: 'reference-0.1.0',
    units: refUnits.units,
    technologies: refTechs.technologies ?? {
      trooper: {
        reinforced_plating: {
          id: 11001,
          name: 'Reinforced Plating',
          supply: 200,
          localization: { en: 'Reinforced Plating', zh: '强化护甲' },
        },
      },
    },
    commander_skills: refSkills.commander_skills ?? {
      tactical_strike: {
        id: 50001,
        localization: { en: 'Tactical Strike', zh: '战术打击' },
      },
    },
    officers: refOfficers.officers ?? {},
    energy_tower_skills: refMeta.energy_tower_skills ?? {},
    blueprints: refMeta.blueprints ?? {},
  };
}

function makeElement(tag = 'div', id = '') {
  const children = [];
  const attrs = new Map();
  const classSet = new Set();
  const listeners = new Map();
  const el = {
    tagName: tag.toUpperCase(),
    id,
    textContent: '',
    innerHTML: '',
    value: '0',
    checked: false,
    disabled: false,
    hidden: false,
    width: 800,
    height: 600,
    clientWidth: 800,
    clientHeight: 600,
    offsetWidth: 120,
    offsetHeight: 24,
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
    getBoundingClientRect() { return { left: 0, top: 0, width: 200, height: 40, right: 200, bottom: 40 }; },
    getContext() {
      return new Proxy({}, {
        get(target, prop) {
          if (prop in target) return target[prop];
          if (prop === 'createRadialGradient' || prop === 'createLinearGradient') {
            return () => ({ addColorStop() {} });
          }
          if (prop === 'createPattern') return () => ({});
          if (prop === 'measureText') return () => ({ width: 20 });
          return () => {};
        },
      });
    },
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

test('loadPlayerAssets degrades gracefully on HTTP 404 and synthesizes catalog fallbacks', async () => {
  resetPlayerAssetsCache();
  const requested = [];
  const fetch404 = async (url) => {
    requested.push(String(url));
    return {
      ok: false,
      status: 404,
      async json() {
        throw new Error('404 Not Found');
      },
    };
  };

  const catalog = makeReferenceCatalog();
  const assets = await loadPlayerAssets(catalog, { fetchImpl: fetch404, bypassCache: true });

  assert.equal(requested.length, 0);
  assert.equal(assets.source, 'fallback');
  assert.equal(assets.manifest, null);
  assert.deepEqual(assets.overlayStyles, []);
  assert.deepEqual(assets.overlayScripts, []);
  assert.deepEqual(assets.roster.images, {});
  assert.deepEqual(assets.arsenal.images, {});
  assert.deepEqual(assets.towers.energy, {});
  assert.deepEqual(assets.towers.blueprints, {});
  assert.deepEqual(assets.towers.images, {});
  assert.ok(assets.towers.names?.energy?.enhanced_range, 'tower skill name synthesized from catalog');
  assert.ok(assets.officers.supply_officer?.name, 'officer name synthesized by semantic key from catalog');
  assert.equal(assets.officers.supply_officer?.effect, '');
  assert.deepEqual(assets.codex, { units: {}, techs: {}, tags: {} });

  // Unit display names synthesized from packs/reference catalog.
  assert.equal(assets.roster.units.trooper?.name, 'Trooper');
  assert.equal(assets.roster.units.trooper?.id, refUnits.units.trooper.id);
  assert.equal(assets.roster.units.sniper?.name, 'Sniper');
  assert.equal(assets.roster.units.sniper?.portrait, '');

  // Tech labels and base supply prices synthesized from catalog by semantic key.
  const [firstUnitKind, firstUnitTechs] = Object.entries(catalog.technologies)[0] ?? ['', {}];
  const [firstTechSlug, firstTech] = Object.entries(firstUnitTechs)[0] ?? ['', null];
  if (firstTech) {
    const entry = assets.roster.techs[`${firstUnitKind}:${firstTechSlug}`];
    assert.ok(entry, 'scoped tech fallback entry synthesized');
    assert.equal(entry.base_supply, firstTech.supply);
    assert.ok(entry.name.length > 0);
  }
});

test('loadPlayerAssets preserves distinct supply costs for shared tech slugs across units without artwork', async () => {
  resetPlayerAssetsCache();
  const fetch404 = async () => ({
    ok: false,
    status: 404,
    async json() {
      throw new Error('404 Not Found');
    },
  });

  const catalog = {
    ...makeReferenceCatalog(),
    technologies: {
      trooper: {
        range_enhancement: {
          id: 90101,
          name: 'Range Enhancement',
          supply: 500,
          localization: { en: 'Range Enhancement', zh: '射程强化' },
        },
      },
      sniper: {
        range_enhancement: {
          id: 90201,
          name: 'Range Enhancement',
          supply: 300,
          localization: { en: 'Range Enhancement', zh: '射程强化' },
        },
      },
    },
  };

  const assets = await loadPlayerAssets(catalog, { fetchImpl: fetch404, bypassCache: true });

  assert.equal(assets.roster.techs['trooper:range_enhancement']?.base_supply, 500);
  assert.equal(assets.roster.techs['sniper:range_enhancement']?.base_supply, 300);
  assert.equal(assets.roster.techs['90101']?.base_supply, 500);
  assert.equal(assets.roster.techs['90201']?.base_supply, 300);
});

test('sprites, models3d, scene3d, and deployment render reference units cleanly without optional scripts', () => {
  // Intentionally OMIT sandworm-motion.js, model-sizes.js, models/*.js, and skill-icons.js.
  const runtime = vm.runInNewContext(
    ['sprites', 'snapshot', 'scene3d', 'models3d', 'deployment']
      .map((name) => read(`../public/player/${name}.js`))
      .join('\n') + '\n;({ Sprites, SnapshotContext, Scene3D, Models3D, SkillPreview });',
    { Math },
  );
  const { Sprites, SnapshotContext, Scene3D, Models3D, SkillPreview } = runtime;

  Sprites.setScale(0.1);
  for (const kind of ['trooper', 'sniper', 'gunship', 'guardian']) {
    const spec = refUnits.units[kind];
    const svgCtx = new SnapshotContext();
    Sprites.drawUnit(svgCtx, kind, Sprites.pose(), spec.collision_radius, 1);
    const svg = svgCtx.snapshot(kind);
    assert.match(svg, /<path\b/, `${kind} renders geometric SVG shape`);
    assert.match(svg, new RegExp(kind.slice(0, 2).toUpperCase()), `${kind} renders uppercase label badge`);
    assert.doesNotMatch(svg, /NaN|Infinity/, `${kind} SVG is finite`);

    const rig = new Scene3D.Rig();
    Models3D.draw(
      rig,
      { kind, radius: spec.collision_radius, air: spec.domain === 'air' },
      Sprites.pose(),
      0,
      0,
      spec.domain === 'air' ? 20 : 0,
      0,
      1,
      100,
    );
    const bounds = rig.bounds();
    assert.ok(bounds.high > bounds.low && bounds.radius > 0, `${kind} renders finite 3D geometric fallback`);
  }

  // Unknown custom skill renders fallback diamond + label badge without NativeSkillIcons.
  const skill = SkillPreview.prepare({
    key: 'orbital_pulse',
    geometry: 'circle',
    team: 0,
    x0: 0,
    z0: 0,
    x1: 0,
    z1: 0,
    radius: 3000,
    count: 1,
    start_ms: 1000,
    interval_ms: 500,
  });
  const skillCtx = new SnapshotContext();
  SkillPreview.draw(skillCtx, skill, 1, 20, { rgb: '61,141,255' }, 1);
  const skillSvg = skillCtx.snapshot('orbital_pulse');
  assert.match(skillSvg, /<path\b/);
  assert.match(skillSvg, />OP</);
  assert.doesNotMatch(skillSvg, /NaN|Infinity/);
});

test('roster, arsenal, and player.js render packs/reference battle with empty asset bundles and no broken images', () => {
  const elements = new Map();
  const getEl = (id) => {
    if (!elements.has(id)) elements.set(id, makeElement('div', id));
    return elements.get(id);
  };
  const timeline = {
    schema: 'mechcore.timeline',
    schema_version: 2,
    producer: 'simulator',
    round: 1,
    ticks_per_second: 20,
    ticks: 20,
    cores: [
      {
        seat: 'blue',
        begin: 3000,
        maximum: 3000,
        damage: 0,
        supply: 200,
        officers: [{ key: 'supply_officer' }],
        tower_cards: {
          energy: [{ key: 'enhanced_range', supply: 100, active: true }],
          blueprints: [{ key: 'attack_enhancement', supply: 200, active: false }],
        },
      },
      {
        seat: 'red',
        begin: 3000,
        maximum: 3000,
        damage: 0,
        supply: 200,
        officers: [],
        tower_cards: { energy: [], blueprints: [] },
      },
    ],
    rosters: [
      [{
        kind: 'trooper',
        count: 1,
        investment_supply: 100,
        techs: [{ key: 'reinforced_plating', active: true, activated_this_round: true }],
      }],
      [{
        kind: 'sniper',
        count: 1,
        investment_supply: 100,
        techs: [],
      }],
    ],
    arsenals: [
      { skills: [{ key: 'tactical_strike', cooldown: 0, released: false, used: false }], equipment: [] },
      { skills: [], equipment: [] },
    ],
    score_sources: [],
    field: { half_width: 40000, half_depth: 35000 },
    regions: [],
    units: [
      {
        id: 1,
        kind: 'trooper',
        original_team: 0,
        level: 1,
        air: false,
        radius: Math.round(refUnits.units.trooper.collision_radius * 100),
        max_life: refUnits.units.trooper.max_life,
        skills: [{ slot: 0, skill_key: 'main', role: 'main', kind: 'projectile', melee: false, weapon_mode: 'normal', weapon_indices: [0] }],
        teams: [{ from: 1, to: 20, team: 0 }],
        spans: [{
          from: 1,
          to: 20,
          rebirth_count: 0,
          x: [-5000, '19'],
          z: [0, '19'],
          y: [0, '19'],
          vx: [0, '19'],
          vz: [0, '19'],
          body: [0, '19'],
          turret: [0, '19'],
          life: [200, '19'],
          max_life: [200, '19'],
          motion: [0, '19'],
          move_speed: [0, '19'],
        }],
      },
      {
        id: 2,
        kind: 'sniper',
        original_team: 1,
        level: 1,
        air: false,
        radius: Math.round(refUnits.units.sniper.collision_radius * 100),
        max_life: refUnits.units.sniper.max_life,
        skills: [{ slot: 0, skill_key: 'main', role: 'main', kind: 'projectile', melee: false, weapon_mode: 'normal', weapon_indices: [0] }],
        teams: [{ from: 1, to: 20, team: 1 }],
        spans: [{
          from: 1,
          to: 20,
          rebirth_count: 0,
          x: [5000, '19'],
          z: [0, '19'],
          y: [0, '19'],
          vx: [0, '19'],
          vz: [0, '19'],
          body: [1800, '19'],
          turret: [1800, '19'],
          life: [1500, '19'],
          max_life: [1500, '19'],
          motion: [0, '19'],
          move_speed: [0, '19'],
        }],
      },
    ],
    rebirths: [],
    buildings: [],
    projectiles: [],
    shields: [],
    terrains: [],
    deployments: [],
    events: [],
    formations: [],
    statistics: [],
  };

  getEl('timeline').textContent = JSON.stringify(timeline);
  getEl('roster-assets').textContent = JSON.stringify({
    units: { trooper: { id: 1, name: 'Trooper', portrait: '' }, sniper: { id: 2, name: 'Sniper', portrait: '' } },
    techs: { 'trooper:reinforced_plating': { name: 'Reinforced Plating', effect: '', icon: '', base_supply: 200 } },
    images: {},
  });
  getEl('arsenal-assets').textContent = JSON.stringify({
    skills: { tactical_strike: { kind: 'tactical_strike', name: 'Tactical Strike', effect: '', icon: '' } },
    equipment: {},
    images: {},
  });
  getEl('tower-assets').textContent = JSON.stringify({ energy: {}, blueprints: {}, names: { energy: {}, blueprints: {} }, images: {} });
  getEl('officer-assets').textContent = JSON.stringify({
    supply_officer: { name: 'Logistics Officer', effect: 'Grants extra supply' },
  });

  const speedEl = makeElement('select', 'speed');
  speedEl.append(...['0.5', '1', '2', '4'].map((v) => Object.assign(makeElement('option'), { value: v })));
  speedEl.value = '1';
  elements.set('speed', speedEl);
  const optAutoplay = makeElement('input', 'opt-autoplay');
  optAutoplay.checked = false;
  elements.set('opt-autoplay', optAutoplay);

  const createdHtml = [];
  const makeTrackedEl = (tag) => {
    const el = makeElement(tag);
    let html = '';
    Object.defineProperty(el, 'innerHTML', {
      get() { return html; },
      set(v) { html = String(v); createdHtml.push(html); },
    });
    return el;
  };

  const document = {
    activeElement: null,
    documentElement: makeElement('html'),
    body: makeElement('body'),
    getElementById: getEl,
    createElement: makeTrackedEl,
    createElementNS: (_ns, tag) => makeTrackedEl(tag),
    addEventListener() {},
  };
  const windowObj = {
    devicePixelRatio: 1,
    innerWidth: 1280,
    innerHeight: 720,
    addEventListener() {},
  };
  windowObj.window = windowObj;

  const context = {
    document,
    window: windowObj,
    fetch: () => Promise.reject(new Error('unexpected fetch')),
    performance: { now: () => 0 },
    requestAnimationFrame: () => 0,
    cancelAnimationFrame: () => {},
    Math, Number, String, Boolean, Array, Object, Map, Set, Promise,
    RangeError, Error, Intl, Float64Array, Uint8ClampedArray, JSON, structuredClone,
    console: { ...console, error() {}, warn() {} },
    setTimeout, clearTimeout,
  };

  // Intentionally omit sandworm-motion.js, model-sizes.js, models3d.js, scene3d.js, skill-icons.js.
  const scripts = [
    'sprites', 'snapshot', 'terrain', 'deployment', 'opening',
    'spawn', 'settlement', 'hud', 'roster', 'arsenal', 'player',
  ];
  vm.runInNewContext(scripts.map((s) => read(`../public/player/${s}.js`)).join('\n'), context);

  assert.ok(windowObj.player, 'player booted cleanly without optional scripts or asset JSONs');

  // Verify roster rendered fallback portrait for trooper and tech badge without '?'
  const blueRoster = getEl('roster-list-0');
  assert.equal(blueRoster.children.length, 1);
  const trooperRow = blueRoster.children[0];
  assert.ok(
    trooperRow.children.some((c) => String(c.className || '').includes('unit-portrait-fallback')),
    'trooper roster entry uses geometric fallback portrait',
  );

  // Verify arsenal rendered fallback skill badge without '?'
  const blueArsenal = getEl('arsenal-content-0');
  assert.equal(blueArsenal.children.length, 1);
  const skillCard = blueArsenal.children[0].children[0];
  assert.ok(
    skillCard.children.some((c) => String(c.className || '').includes('arsenal-fallback-badge') && c.textContent === 'TS'),
    'arsenal skill renders TS monogram fallback',
  );

  // Verify officers looked up cleanly from officerAssets without mutating Timeline
  const officerList0 = getEl('officer-list-0');
  assert.equal(officerList0.children.length, 1);
  assert.equal(officerList0.children[0].children[0].textContent, 'Logistics Officer');
  assert.equal(officerList0.children[0].children[1].textContent, 'Grants extra supply');

  // Verify tower cards never emit broken <img src="undefined">
  assert.ok(
    createdHtml.every((h) => !h.includes('src="undefined"')),
    'tower cards never emit broken undefined img src',
  );
  assert.ok(
    createdHtml.some((h) => h.includes('tower-icon-fallback')),
    'tower cards render text fallback badges when tower-cards.json is empty',
  );
});
