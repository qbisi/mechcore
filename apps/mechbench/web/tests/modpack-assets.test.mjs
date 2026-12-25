import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  hydratePlayerAssets,
  interpolateTemplate,
  loadPlayerAssets,
  loadRawPlayerAssets,
  prettifyKey,
  renderI18nField,
  renderI18nTechField,
  resetPlayerAssetsCache,
  resolveI18nName,
  resolveI18nTechName,
} from '../src/player/assets.ts';

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const refManifest = JSON.parse(read('./fixtures/reference/assets/manifest.json'));
const refI18nEn = JSON.parse(read('./fixtures/reference/assets/i18n/en.json'));
const refI18nZh = JSON.parse(read('./fixtures/reference/assets/i18n/zh.json'));
const refUnits = JSON.parse(read('./fixtures/reference/data/units.json'));
const refTechs = JSON.parse(read('./fixtures/reference/data/technologies.json'));
const refEquips = JSON.parse(read('./fixtures/reference/data/equipments.json'));
const refSkills = JSON.parse(read('./fixtures/reference/data/commander_skills.json'));
const refOfficers = JSON.parse(read('./fixtures/reference/data/officers.json'));
const refMeta = JSON.parse(read('./fixtures/reference/data/meta.json'));

function loadVisuals() {
  return vm.runInNewContext(`${read('../public/player/visuals.js')}\n;Visuals;`, { Math });
}

function makeReferenceCatalog() {
  return {
    schema_version: 1,
    build: '1.0.0',
    units: refUnits.units,
    technologies: refTechs.technologies,
    equipments: refEquips.equipments,
    commander_skills: refSkills.commander_skills,
    officers: refOfficers.officers,
    energy_tower_skills: refMeta.energy_tower_skills,
    blueprints: refMeta.blueprints,
  };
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
    innerHTML: '',
    value: '0',
    checked: false,
    disabled: false,
    hidden: false,
    width: 800,
    height: 600,
    clientWidth: 800,
    clientHeight: 600,
    offsetWidth: 160,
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

function bootPlayerWithManifest(timeline, manifest) {
  const elements = new Map();
  const getEl = (id) => {
    if (!elements.has(id)) elements.set(id, makeElement('div', id));
    return elements.get(id);
  };
  getEl('timeline').textContent = JSON.stringify(timeline);
  if (manifest) {
    getEl('assets-manifest').textContent = JSON.stringify(manifest);
  }
  getEl('roster-assets').textContent = JSON.stringify({ units: {}, techs: {}, images: {} });
  getEl('arsenal-assets').textContent = JSON.stringify({ skills: {}, equipment: {}, images: {} });
  getEl('tower-assets').textContent = JSON.stringify({ energy: {}, blueprints: {}, names: { energy: {}, blueprints: {} }, images: {} });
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
  const scripts = [
    'visuals', 'sprites', 'snapshot', 'terrain', 'deployment',
    'opening', 'spawn', 'settlement', 'hud', 'roster', 'arsenal', 'player',
  ];
  vm.runInNewContext(scripts.map((s) => read(`../public/player/${s}.js`)).join('\n'), context);
  return windowObj.player;
}

test('5-layer visual resolution stacks defaults, entity specs, modifier tiers in strict order, and preserves runtime truth', () => {
  const Visuals = loadVisuals();

  // Layer 1: zero-manifest procedural geometric fallback
  const emptyResolver = Visuals.createResolver(null);
  const procBeam = emptyResolver.resolveUnitSkill({ unitKey: 'unknown_mech', skillKey: 'main', pathKind: 'laser' });
  assert.equal(procBeam.vfx.effectivePreset, 'builtin:beam');
  assert.equal(procBeam.vfx.params.outer, '#3f78ff');

  // Layers 2 -> 3 -> 4 using real packs/reference/assets/manifest.json
  const refResolver = Visuals.createResolver(refManifest);

  // Sniper base (Layer 3 overrides Layer 2 defaults.skills.laser)
  const sniperBase = refResolver.resolveUnitSkill({ unitKey: 'sniper', skillKey: 'main', pathKind: 'laser' });
  assert.equal(sniperBase.vfx.effectivePreset, 'builtin:beam');
  assert.equal(sniperBase.vfx.params.outer, '#38bdf8');
  assert.equal(sniperBase.vfx.params.width, 1.6);
  assert.equal(sniperBase.vfx.params.fade_s, 0.25);

  // Sniper + double_burst + long_barrel (Layer 4 tech visual_overrides merged onto Layer 3)
  const sniperBuffed = refResolver.resolveUnitSkill({
    unitKey: 'sniper',
    skillKey: 'main',
    pathKind: 'laser',
    modifiers: { technologies: ['long_barrel', 'double_burst'] },
    runtime: { start_tick: 10, end_tick: 25, radius: 12 },
  });
  assert.equal(sniperBuffed.vfx.params.outer, '#a855f7');
  assert.equal(sniperBuffed.vfx.params.width, 2.1);
  assert.equal(sniperBuffed.vfx.params.fade_s, 0.35);
  assert.equal(sniperBuffed.vfx.params.inner, '#ffffff');
  // Layer 5: runtime truth preserved unconditionally
  assert.deepEqual({ ...sniperBuffed.runtime }, { start_tick: 10, end_tick: 25, radius: 12 });

  // Tank + high_explosive adds impact_preset: builtin:explosion_ring and shifts color
  const tankHe = refResolver.resolveUnitSkill({
    unitKey: 'tank',
    skillKey: 'main',
    pathKind: 'projectile',
    modifiers: { technologies: ['high_explosive'] },
  });
  assert.equal(tankHe.vfx.effectivePreset, 'builtin:projectile');
  assert.equal(tankHe.vfx.params.color, '#f97316');
  assert.equal(tankHe.vfx.params.scale, 1.2);
  assert.equal(tankHe.vfx.params.impact_preset, 'builtin:explosion_ring');

  // Strict Layer 4 tier precedence: technologies -> equipments -> buffs, lexicographical within each tier
  const tieredManifest = {
    schema_version: 1,
    units: {
      sniper: {
        skills: {
          main: { vfx: { preset: 'builtin:beam', params: { outer: '#111111', width: 1.0 } } },
        },
      },
    },
    technologies: {
      sniper: {
        b_tech: { visual_overrides: { 'skills.main.vfx.params': { outer: '#222222', tag: 'b_tech' } } },
        a_tech: { visual_overrides: { 'skills.main.vfx.params': { outer: '#aaaaaa', tag: 'a_tech', width: 1.5 } } },
      },
    },
    equipments: {
      optic: { visual_overrides: { 'skills.main.vfx.params': { outer: '#333333', equip_flag: true } } },
    },
    buffs: {
      z_buff: { visual_overrides: { 'skills.main.vfx.params': { outer: '#555555' } } },
      a_buff: { visual_overrides: { 'skills.main.vfx.params': { outer: '#444444', buff_flag: true } } },
    },
  };
  const tieredResolver = Visuals.createResolver(tieredManifest);

  // Within technologies: a_tech applied before b_tech regardless of input array order
  const techOnly = tieredResolver.resolveUnitSkill({
    unitKey: 'sniper',
    skillKey: 'main',
    pathKind: 'laser',
    modifiers: { technologies: ['b_tech', 'a_tech'] },
  });
  assert.equal(techOnly.vfx.params.outer, '#222222');
  assert.equal(techOnly.vfx.params.tag, 'b_tech');
  assert.equal(techOnly.vfx.params.width, 1.5);

  // Equipment overrides technologies
  const techAndEquip = tieredResolver.resolveUnitSkill({
    unitKey: 'sniper',
    skillKey: 'main',
    pathKind: 'laser',
    modifiers: { technologies: ['b_tech', 'a_tech'], equipments: ['optic'] },
  });
  assert.equal(techAndEquip.vfx.params.outer, '#333333');
  assert.equal(techAndEquip.vfx.params.equip_flag, true);

  // Buffs override equipments, and z_buff overrides a_buff lexicographically
  const allTiers = tieredResolver.resolveUnitSkill({
    unitKey: 'sniper',
    skillKey: 'main',
    pathKind: 'laser',
    modifiers: {
      technologies: ['b_tech', 'a_tech'],
      equipments: ['optic'],
      buffs: ['z_buff', 'a_buff'],
    },
  });
  assert.equal(allTiers.vfx.params.outer, '#555555');
  assert.equal(allTiers.vfx.params.buff_flag, true);
  assert.equal(allTiers.vfx.params.equip_flag, true);
  assert.equal(allTiers.vfx.params.tag, 'b_tech');
});

test('custom:* VFX presets and rigs use registered handlers and silently degrade to builtin:* fallback when unregistered', () => {
  const Visuals = loadVisuals();
  const registry = Visuals.createRegistry();
  const manifest = {
    schema_version: 1,
    units: {
      rail_mech: {
        model: {
          src: 'models/rail.glb',
          rig: 'custom:acme/rail_chassis',
          fallback_rig: 'builtin:standing',
          scale: 1.3,
        },
        skills: {
          main: {
            vfx: {
              preset: 'custom:acme/rail_beam',
              fallback: 'builtin:beam',
              params: { outer: '#00ffcc', width: 2.5 },
            },
          },
        },
      },
    },
  };
  const resolver = Visuals.createResolver(manifest, registry);

  // Unregistered custom:* degrades silently to mandatory builtin:* fallback
  const fallbackVfx = resolver.resolveUnitSkill({ unitKey: 'rail_mech', skillKey: 'main', pathKind: 'laser' });
  assert.equal(fallbackVfx.vfx.preset, 'custom:acme/rail_beam');
  assert.equal(fallbackVfx.vfx.effectivePreset, 'builtin:beam');
  assert.equal(fallbackVfx.vfx.isCustom, false);
  assert.equal(fallbackVfx.vfx.usedFallback, true);
  assert.equal(fallbackVfx.vfx.params.outer, '#00ffcc');

  const fallbackRig = resolver.resolveUnitModel('rail_mech');
  assert.equal(fallbackRig.rig, 'custom:acme/rail_chassis');
  assert.equal(fallbackRig.effectiveRig, 'builtin:standing');
  assert.equal(fallbackRig.isCustom, false);
  assert.equal(fallbackRig.usedFallback, true);
  assert.equal(fallbackRig.scale, 1.3);

  // Registering custom:* activates custom handler/spec cleanly
  const customFn = () => 'drawn';
  registry.registerCustomVfx('custom:acme/rail_beam', customFn);
  registry.registerCustomRig('custom:acme/rail_chassis', { recoil: true });

  const activeVfx = resolver.resolveUnitSkill({ unitKey: 'rail_mech', skillKey: 'main', pathKind: 'laser' });
  assert.equal(activeVfx.vfx.effectivePreset, 'custom:acme/rail_beam');
  assert.equal(activeVfx.vfx.isCustom, true);
  assert.equal(activeVfx.vfx.usedFallback, false);
  assert.equal(activeVfx.vfx.handler, customFn);

  const activeRig = resolver.resolveUnitModel('rail_mech');
  assert.equal(activeRig.effectiveRig, 'custom:acme/rail_chassis');
  assert.equal(activeRig.isCustom, true);
  assert.equal(activeRig.usedFallback, false);
  assert.deepEqual({ ...activeRig.spec }, { recoil: true });
});

test('builtin:lightning and custom fallback to builtin:lightning are not masked by inherited laser style', () => {
  const Visuals = loadVisuals();
  const manifest = {
    schema_version: 1,
    defaults: {
      skills: {
        laser: { vfx: { preset: 'builtin:beam', params: { outer: '#3f78ff', width: 2.0 } } },
      },
    },
    units: {
      arc_turret: {
        skills: {
          main: { vfx: { preset: 'builtin:lightning', params: { outer: '#38bdf8' } } },
        },
      },
      tesla_walker: {
        skills: {
          main: {
            vfx: {
              preset: 'custom:third_party/tesla_coil',
              fallback: 'builtin:lightning',
              params: { outer: '#7dd3fc' },
            },
          },
        },
      },
    },
  };
  const resolver = Visuals.createResolver(manifest);

  const directLightning = resolver.resolveUnitSkill({
    unitKey: 'arc_turret',
    skillKey: 'main',
    pathKind: 'laser',
  });
  assert.equal(directLightning.vfx.effectivePreset, 'builtin:lightning');
  assert.equal(Visuals.normalizeBeamLook(directLightning.vfx).style, 'lightning');

  const fallbackLightning = resolver.resolveUnitSkill({
    unitKey: 'tesla_walker',
    skillKey: 'main',
    pathKind: 'laser',
  });
  assert.equal(fallbackLightning.vfx.effectivePreset, 'builtin:lightning');
  assert.equal(fallbackLightning.vfx.usedFallback, true);
  assert.equal(Visuals.normalizeBeamLook(fallbackLightning.vfx).style, 'lightning');

  // Plain builtin:beam without params.style still defaults to straight laser.
  const defaultBeam = resolver.resolveUnitSkill({
    unitKey: 'unlisted_laser_unit',
    skillKey: 'main',
    pathKind: 'laser',
  });
  assert.equal(defaultBeam.vfx.effectivePreset, 'builtin:beam');
  assert.equal(Visuals.normalizeBeamLook(defaultBeam.vfx).style, 'laser');
});

test('i18n resolves target locale -> en -> prettified key fallback and interpolates {field} templates', () => {
  const i18n = { en: refI18nEn, zh: refI18nZh };
  const catalog = makeReferenceCatalog();

  // Exact locale lookup
  assert.equal(resolveI18nName(i18n, 'zh', 'units', 'sniper'), '狙击手');
  assert.equal(resolveI18nName(i18n, 'en', 'units', 'sniper'), 'Sniper');
  assert.equal(resolveI18nTechName(i18n, 'zh', 'sniper', 'double_burst'), '双发连射');

  // Unknown locale falls back to "en"
  assert.equal(resolveI18nName(i18n, 'fr', 'units', 'brawler'), 'Brawler');
  assert.equal(resolveI18nTechName(i18n, 'ja', 'tank', 'high_explosive'), 'High Explosive');

  // Missing key falls back to prettifyKey (Title Case)
  assert.equal(resolveI18nName(i18n, 'zh', 'units', 'heavy_rail_walker'), 'Heavy Rail Walker');
  assert.equal(prettifyKey('plasma-coil_mk2'), 'Plasma Coil Mk2');

  // {field} template interpolation against packs/reference catalog entries (including Q32.32 rates/ranges)
  assert.equal(
    renderI18nTechField(i18n, 'en', 'brawler', 'armor_plates', 'effect', catalog.technologies.brawler.armor_plates),
    'Reduces incoming damage per hit by 60.',
  );
  assert.equal(
    renderI18nTechField(i18n, 'en', 'brawler', 'heavy_plating', 'effect', catalog.technologies.brawler.heavy_plating),
    'Increases maximum health by 50%.',
  );
  assert.equal(
    renderI18nTechField(i18n, 'zh', 'sniper', 'double_burst', 'effect', catalog.technologies.sniper.double_burst),
    '主武器单次齐射额外发射 1 枚弹药。',
  );
  assert.equal(
    renderI18nTechField(i18n, 'en', 'tank', 'high_explosive', 'effect', catalog.technologies.tank.high_explosive),
    'Expands splash radius by 5.',
  );
  assert.equal(
    renderI18nField(i18n, 'en', 'officers', 'supply_officer', 'effect', catalog.officers.supply_officer),
    'Provides +100 bonus supply each round.',
  );
  // Unmatched placeholders remain verbatim
  assert.equal(
    interpolateTemplate('Deals {damage} + {missing_var} dmg', { damage: 42 }),
    'Deals 42 + {missing_var} dmg',
  );
});

test('loadPlayerAssets consumes ModPack assets/manifest.json + i18n as primary source without fetching private files', async () => {
  resetPlayerAssetsCache();
  const catalog = makeReferenceCatalog();
  const packAssets = {
    manifest: {
      ...refManifest,
      files: {
        'units.sniper.portrait': { pack_id: 'reference-skin', path: 'assets/icons/sniper.png' },
        'units.sniper.model': { pack_id: 'reference-skin', path: 'assets/models/sniper.glb' },
      },
    },
    i18n: { en: refI18nEn, zh: refI18nZh },
  };

  let privateFetches = 0;
  const resolvedPaths = [];
  const loadedEn = await loadPlayerAssets(catalog, {
    packAssets,
    locale: 'en',
    resolveAssetUrl: async (ref) => {
      resolvedPaths.push(ref.path);
      return `/api/assets/files/${ref.pack_id}/${ref.path}`;
    },
    fetchImpl: async () => {
      privateFetches++;
      throw new Error('must not fetch private player JSONs when ModPack assets are provided');
    },
  });
  assert.equal(privateFetches, 0);
  assert.deepEqual(
    resolvedPaths,
    ['assets/icons/sniper.png'],
    'non-image files (models/audio/fonts) must not be eagerly loaded into the image cache',
  );
  assert.equal(loadedEn.source, 'modpack');
  assert.equal(loadedEn.manifest?.schema_version, 1);
  assert.equal(loadedEn.roster.units.sniper.name, 'Sniper');
  assert.equal(loadedEn.roster.units.sniper.portrait, 'reference-skin:assets/icons/sniper.png');
  assert.equal(
    loadedEn.roster.images['reference-skin:assets/icons/sniper.png'],
    '/api/assets/files/reference-skin/assets/icons/sniper.png',
  );
  assert.equal(
    loadedEn.roster.techs['sniper:double_burst'].effect,
    'Fires 1 additional projectile per volley.',
  );
  assert.equal(
    loadedEn.officers.supply_officer.effect,
    'Provides +100 bonus supply each round.',
  );

  // Switching locale re-hydrates ModPack i18n cleanly in memory
  const rawModPack = await loadRawPlayerAssets({
    packAssets,
    resolveAssetUrl: async (ref) => `/api/assets/files/${ref.pack_id}/${ref.path}`,
  });
  const fromRawEn = hydratePlayerAssets(rawModPack, catalog, { packAssets, locale: 'en' });
  const fromRawZh = hydratePlayerAssets(rawModPack, catalog, { packAssets, locale: 'zh' });
  assert.equal(fromRawEn.roster.units.sniper.name, 'Sniper');
  assert.equal(fromRawZh.roster.units.sniper.name, '狙击手');
  assert.equal(fromRawZh.roster.techs['sniper:double_burst'].name, '双发连射');
  assert.equal(
    fromRawZh.roster.techs['sniper:double_burst'].effect,
    '主武器单次齐射额外发射 1 枚弹药。',
  );

  // Without ModPack assets (catalog-only fallback), re-hydrating from raw bundle switches EN <-> ZH cleanly
  const fetch404 = async () => ({ ok: false, status: 404, async json() { throw new Error('404'); } });
  const rawFallback = await loadRawPlayerAssets({ fetchImpl: fetch404, bypassCache: true });
  const catalogEn = hydratePlayerAssets(rawFallback, catalog, { locale: 'en' });
  const catalogZh = hydratePlayerAssets(rawFallback, catalog, { locale: 'zh' });
  assert.equal(catalogEn.roster.units.sniper.name, 'Sniper');
  assert.equal(catalogZh.roster.units.sniper.name, '狙击手');
  assert.equal(catalogEn.roster.techs['sniper:double_burst'].name, 'Double Burst');
  assert.equal(catalogZh.roster.techs['sniper:double_burst'].name, '双发连射');
  assert.equal(catalogEn.officers.supply_officer.name, 'Logistics Officer');
  assert.equal(catalogZh.officers.supply_officer.name, '后勤专精');
});

test('player.js applies packs/reference manifest + visual_overrides live in SVG snapshots and falls back cleanly with zero assets', () => {
  const makeSniperBattle = (doubleBurstActive) => ({
    schema: 'mechcore.timeline',
    schema_version: 2,
    producer: 'simulator',
    round: 1,
    ticks_per_second: 20,
    ticks: 30,
    cores: [
      { seat: 'blue', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
      { seat: 'red', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
    ],
    rosters: [
      [{
        kind: 'sniper',
        count: 1,
        investment_supply: 100,
        techs: [{ key: 'double_burst', active: doubleBurstActive, activated_this_round: false }],
      }],
      [{ kind: 'trooper', count: 1, investment_supply: 100, techs: [] }],
    ],
    arsenals: [{ skills: [], equipment: [] }, { skills: [], equipment: [] }],
    score_sources: [],
    field: { half_width: 40000, half_depth: 35000 },
    regions: [],
    units: [
      {
        id: 1, kind: 'sniper', original_team: 0, level: 1, air: false, radius: 400, max_life: 1500,
        skills: [{ slot: 0, skill_key: 'main', role: 'main', kind: 'laser', melee: false, weapon_indices: [0] }],
        teams: [{ from: 1, to: 30, team: 0 }],
        spans: [{
          from: 1, to: 30, rebirth_count: 0,
          x: [-5000, '29'], y: [0, '29'], z: [0, '29'],
          body: [900, '29'], turret: [900, '29'],
          life: [1500, '29'], max_life: [1500, '29'], motion: [2, '29'], move_speed: [0, '29'],
        }],
      },
      {
        id: 2, kind: 'trooper', original_team: 1, level: 1, air: false, radius: 200, max_life: 200,
        skills: [{ slot: 0, skill_key: 'main', role: 'main', kind: 'projectile', melee: false, weapon_indices: [0] }],
        teams: [{ from: 1, to: 30, team: 1 }],
        spans: [{
          from: 1, to: 30, rebirth_count: 0,
          x: [5000, '29'], y: [0, '29'], z: [0, '29'],
          body: [2700, '29'], turret: [2700, '29'],
          life: [200, '29'], max_life: [200, '29'], motion: [0, '29'], move_speed: [0, '29'],
        }],
      },
    ],
    rebirths: [],
    buildings: [],
    projectiles: [],
    shields: [],
    terrains: [],
    deployments: [],
    events: [
      { kind: 'damage', tick: 10, source: { kind: 'unit', id: 1 }, target: { kind: 'unit', id: 2 }, skill_slot: 0, amount: 500, splash: 0 },
    ],
    formations: [],
    statistics: [],
  });

  // Base sniper beam uses cyan #38bdf8 from packs/reference/assets/manifest.json
  const baseSvg = bootPlayerWithManifest(makeSniperBattle(false), refManifest).snapshot(10);
  assert.doesNotMatch(baseSvg, /NaN|Infinity/);
  assert.match(baseSvg, /#38bdf8/, 'base reference sniper beam must render manifest outer color #38bdf8');
  assert.doesNotMatch(baseSvg, /#a855f7/, 'inactive double_burst must not apply purple override');

  // Active double_burst applies Layer 4 visual_overrides -> purple #a855f7 beam
  const overrideSvg = bootPlayerWithManifest(makeSniperBattle(true), refManifest).snapshot(10);
  assert.doesNotMatch(overrideSvg, /NaN|Infinity/);
  assert.match(overrideSvg, /#a855f7/, 'active double_burst tech must override sniper beam color to #a855f7');

  // Zero-assets procedural geometric fallback renders Layer 1 default beam color #3f78ff cleanly
  const zeroAssetsSvg = bootPlayerWithManifest(makeSniperBattle(true), null).snapshot(10);
  assert.doesNotMatch(zeroAssetsSvg, /NaN|Infinity/);
  assert.match(zeroAssetsSvg, /#3f78ff/, 'zero-assets laser falls back cleanly to Layer 1 default beam color #3f78ff');

  // Unregistered custom:* beam preset in player.js silently degrades to its mandatory builtin:beam fallback
  const customFallbackManifest = {
    schema_version: 1,
    units: {
      sniper: {
        skills: {
          main: {
            vfx: {
              preset: 'custom:third_party/plasma_lance',
              fallback: 'builtin:beam',
              params: { outer: '#10b981', inner: '#ffffff', width: 2.0, fade_s: 0.3 },
            },
          },
        },
      },
    },
  };
  const customFallbackSvg = bootPlayerWithManifest(makeSniperBattle(false), customFallbackManifest).snapshot(10);
  assert.doesNotMatch(customFallbackSvg, /NaN|Infinity/);
  assert.match(customFallbackSvg, /#10b981/, 'unregistered custom:* preset degrades silently to builtin:beam preserving params');
});

test('player.js applies Layer 4 active modifiers to model.rig and states.burrow.underground dynamically with EMP and buff expiration', () => {
  const dynamicRigManifest = {
    schema_version: 1,
    units: {
      walker: {
        model: { src: 'models/01-12.js', rig: 'builtin:default' },
      },
    },
    technologies: {
      walker: {
        siege_legs: {
          visual_overrides: {
            'model.rig': 'builtin:standing',
          },
        },
      },
    },
    buffs: {
      submerge_cloak: {
        visual_overrides: {
          'states.burrow.underground': {
            anim: { type: 'burrow', params: { underground: true, attackMaxDistance: 40, wakeStep: 3.5, wakeScale: 0.9 } },
          },
        },
      },
    },
  };

  const timeline = {
    schema: 'mechcore.timeline',
    schema_version: 2,
    producer: 'simulator',
    round: 1,
    ticks_per_second: 20,
    ticks: 30,
    cores: [
      { seat: 'blue', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
      { seat: 'red', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
    ],
    rosters: [
      [{
        kind: 'walker',
        count: 1,
        investment_supply: 200,
        techs: [{ key: 'siege_legs', active: true, activated_this_round: false }],
      }],
      [],
    ],
    arsenals: [{ skills: [], equipment: [] }, { skills: [], equipment: [] }],
    score_sources: [],
    field: { half_width: 40000, half_depth: 35000 },
    regions: [],
    units: [{
      id: 1,
      kind: 'walker',
      original_team: 0,
      level: 1,
      air: false,
      radius: 400,
      max_life: 2000,
      skills: [{ slot: 0, skill_key: 'main', role: 'main', kind: 'direct', melee: true, weapon_indices: [0] }],
      teams: [{ from: 1, to: 30, team: 0 }],
      tech_disabled: [{ from: 15, to: 22 }],
      buffs: [{ key: 'submerge_cloak', data: { id: 1 }, source_team: 0, from: 5, to: 12, duration: 8, stacks: [1, '7'] }],
      spans: [{
        from: 1,
        to: 30,
        rebirth_count: 0,
        x: [0, '29'],
        y: [0, '29'],
        z: [0, '29'],
        body: [0, '29'],
        turret: [0, '29'],
        life: [2000, '29'],
        max_life: [2000, '29'],
        motion: [1, '9', -1, '19'],
        move_speed: [100, '29'],
      }],
    }],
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

  const player = bootPlayerWithManifest(timeline, dynamicRigManifest);
  const walker = player.units[0];

  // Tick 3: siege_legs tech active -> builtin:standing rig, no submerge_cloak buff yet
  const rigAt3 = player.sampleUnitRig(walker, 3);
  assert.equal(rigAt3.standing, true);
  assert.equal(rigAt3.underground, false);
  assert.ok(walker.spans[0].stance instanceof Float64Array, 'tech-driven standing rig computes stance track');

  // Tick 8: both siege_legs tech and submerge_cloak buff active
  const rigAt8 = player.sampleUnitRig(walker, 8);
  assert.equal(rigAt8.standing, true);
  assert.equal(rigAt8.underground, true);
  assert.equal(rigAt8.attackMaxDistance, 40);
  assert.equal(rigAt8.wakeStep, 3.5);

  // Tick 18: EMP disables siege_legs tech, and submerge_cloak buff has expired -> back to default rig
  const rigAt18 = player.sampleUnitRig(walker, 18);
  assert.equal(rigAt18.standing, false);
  assert.equal(rigAt18.underground, false);
  assert.equal(rigAt18.attackMaxDistance, null);

  // Tick 25: EMP ended -> siege_legs standing rig active again
  const rigAt25 = player.sampleUnitRig(walker, 25);
  assert.equal(rigAt25.standing, true);
  assert.equal(rigAt25.underground, false);
});

test('loadPlayerAssets resolves ModPack overlay player.* JSON bundles, HUD stylesheet, and ordered scripts', async () => {
  resetPlayerAssetsCache();
  const overlayFiles = {
    'player.unit_panels': { pack_id: 'mechabellum-assets', path: 'assets/unit-panels.json' },
    'player.arsenal': { pack_id: 'mechabellum-assets', path: 'assets/arsenal.json' },
    'player.tower_cards': { pack_id: 'mechabellum-assets', path: 'assets/tower-cards.json' },
    'player.officers': { pack_id: 'mechabellum-assets', path: 'assets/officers.json' },
    'player.unit_codex': { pack_id: 'mechabellum-assets', path: 'assets/unit-codex.json' },
    'player.hud_font': { pack_id: 'mechabellum-assets', path: 'assets/hud-font.css' },
    'player.sandworm_motion': { pack_id: 'mechabellum-assets', path: 'assets/sandworm-motion.js' },
    'player.sprites_pack': { pack_id: 'mechabellum-assets', path: 'assets/sprites-mechabellum.js' },
    'player.model_sizes': { pack_id: 'mechabellum-assets', path: 'assets/model-sizes.js' },
    'player.models.01_12': { pack_id: 'mechabellum-assets', path: 'assets/models/01-12.js' },
    'player.models.worm': { pack_id: 'mechabellum-assets', path: 'assets/models/worm.js' },
    'player.skill_icons': { pack_id: 'mechabellum-assets', path: 'assets/skill-icons.js' },
  };
  const jsonPayloads = {
    '/api/assets/files/mechabellum-assets/assets/unit-panels.json': {
      units: { sniper: { id: 2, name: 'Overlay Sniper', portrait: 'p_sniper' } },
      techs: {},
      images: { p_sniper: 'data:image/webp;base64,AA==' },
    },
    '/api/assets/files/mechabellum-assets/assets/arsenal.json': {
      skills: { nuke: { kind: 'nuke', name: 'Nuke', effect: 'Boom', icon: 'i_nuke' } },
      equipment: {},
      images: { i_nuke: 'data:image/webp;base64,BB==' },
    },
    '/api/assets/files/mechabellum-assets/assets/tower-cards.json': {
      energy: { enhanced_range: 'i_range' },
      blueprints: {},
      images: { i_range: 'data:image/webp;base64,CC==' },
    },
    '/api/assets/files/mechabellum-assets/assets/officers.json': {
      supply_officer: { id: 1, name: 'Overlay Officer', effect: '+100 supply' },
    },
    '/api/assets/files/mechabellum-assets/assets/unit-codex.json': {
      units: {
        sniper: {
          sort: 2,
          subtitle: { en: 'Long-range', zh: '远程' },
          description: { en: 'Sniper desc', zh: '狙击说明' },
          default_loadout: [],
          tech_order: [],
        },
      },
      techs: {},
      tags: {},
    },
  };

  const assets = await loadPlayerAssets(makeReferenceCatalog(), {
    packAssets: {
      manifest: {
        schema_version: 1,
        files: overlayFiles,
        visuals: refManifest.visuals,
      },
      i18n: {},
    },
    resolveAssetUrl: async (ref) => `/api/assets/files/${ref.pack_id}/${ref.path}`,
    fetchImpl: async (url) => {
      const payload = jsonPayloads[String(url)];
      if (!payload) return { ok: false, status: 404, async json() { throw new Error('404'); } };
      return { ok: true, status: 200, async json() { return payload; } };
    },
  });

  assert.equal(assets.source, 'modpack');
  assert.equal(assets.roster.units.sniper?.portrait, 'p_sniper');
  assert.equal(assets.roster.images.p_sniper, 'data:image/webp;base64,AA==');
  assert.equal(assets.arsenal.skills.nuke?.name, 'Nuke');
  assert.equal(assets.towers.energy.enhanced_range, 'i_range');
  assert.equal(assets.officers.supply_officer?.effect, '+100 supply');
  assert.equal(assets.codex.units.sniper?.subtitle.zh, '远程');
  assert.deepEqual(assets.overlayStyles, [
    '/api/assets/files/mechabellum-assets/assets/hud-font.css',
  ]);
  assert.deepEqual(assets.overlayScripts, [
    '/api/assets/files/mechabellum-assets/assets/sandworm-motion.js',
    '/api/assets/files/mechabellum-assets/assets/sprites-mechabellum.js',
    '/api/assets/files/mechabellum-assets/assets/model-sizes.js',
    '/api/assets/files/mechabellum-assets/assets/models/01-12.js',
    '/api/assets/files/mechabellum-assets/assets/models/worm.js',
    '/api/assets/files/mechabellum-assets/assets/skill-icons.js',
  ]);
});
