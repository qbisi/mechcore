import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert/strict';

const source = (name) => readFileSync(new URL(`../public/player/${name}.js`, import.meta.url), 'utf8');

const makeTimeline = (round, ticks = 4) => ({
  schema: 'mechcore.timeline',
  schema_version: 2,
  producer: 'simulator',
  round,
  ticks,
  ticks_per_second: 20,
  cores: [
    { seat: 'blue', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
    { seat: 'red', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
  ],
  rosters: [[], []],
  arsenals: [{ skills: [], equipment: [] }, { skills: [], equipment: [] }],
  score_sources: [],
  field: { half_width: 24000, half_depth: 18000 },
  regions: [],
  opening: { sides: [{}, {}], formations: [], recovered_constructions: [], new_contraptions: [] },
  units: [],
  rebirths: [],
  buildings: [],
  projectiles: [],
  shields: [],
  terrains: [],
  deployments: [],
  formations: [],
  statistics: [],
  events: [],
});

const makeCanvasContext = () => new Proxy({}, {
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

const makeElement = (tag = 'div', id = '') => {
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
    getContext(type) { return type === 'webgl2' ? null : makeCanvasContext(); },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    dispatchEvent(event) {
      for (const fn of listeners.get(event.type) || []) fn(event);
    },
  };
  return el;
};

function bootLivePlayer({ rounds, initialIndex = 0, fetchRound, fetchImpl, autoplay = false, title }) {
  const elements = new Map();
  const getEl = (id) => {
    if (!elements.has(id)) elements.set(id, makeElement('div', id));
    return elements.get(id);
  };
  const embedded = {
    live: true,
    rounds: rounds.map((round, index) => ({ index, round: round.round })),
    initial: rounds[initialIndex],
    initialIndex,
  };
  const optAutoplay = makeElement('input', 'opt-autoplay');
  optAutoplay.checked = autoplay;
  elements.set('opt-autoplay', optAutoplay);
  const speedEl = makeElement('select', 'speed');
  speedEl.append(...['0.5', '1', '2', '4'].map((v) => Object.assign(makeElement('option'), { value: v })));
  speedEl.value = '1';
  elements.set('speed', speedEl);

  const document = {
    activeElement: null,
    title: '',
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
    __MECHBENCH_BOOT__: {
      embedded,
      title,
      rosterAssets: { units: {}, techs: {}, images: {} },
      arsenalAssets: { skills: {}, equipment: {}, images: {} },
      towerAssets: { energy: {}, blueprints: {}, images: {} },
      fetchRound: fetchRound || (async (index) => {
        const resp = await fetchImpl(`/api/round/${index}`);
        if (!resp.ok) throw new Error(`round ${index} failed (${resp.status})`);
        return resp.json();
      }),
    },
  };
  let now = 0;
  let animationCallback;
  const context = {
    document,
    window: windowObj,
    fetch: fetchImpl || (() => { throw new Error('unexpected global fetch when __MECHBENCH_BOOT__.fetchRound is wired'); }),
    performance: { now: () => (now += 16) },
    requestAnimationFrame: (fn) => { animationCallback = fn; return 0; },
    cancelAnimationFrame: () => {},
    Math,
    Number,
    String,
    Boolean,
    Array,
    Object,
    Map,
    Set,
    Promise,
    RangeError,
    Error,
    Intl,
    Float64Array,
    Uint8ClampedArray,
    JSON,
    structuredClone,
    console: { ...console, error() {}, warn() {} },
    setTimeout,
    clearTimeout,
  };
  windowObj.window = windowObj;

  const scene = getPlayerBundleScript().runInNewContext(context);
  return { player: windowObj.player, document, elements, getEl, scene, advance: (time) => animationCallback(time) };
}

let cachedPlayerBundleScript = null;
function getPlayerBundleScript() {
  if (!cachedPlayerBundleScript) {
    const scripts = [
      'sandworm-motion', 'sprites', 'scene3d', 'board3d', 'model-sizes', 'models3d',
      'models/01-12', 'models/13-24', 'models/worm', 'models/25-2002',
      'snapshot', 'terrain', 'skill-icons', 'deployment',
      'opening', 'spawn', 'settlement', 'hud', 'roster', 'arsenal', 'player',
    ];
    const bundle = scripts.map((name) => source(name)).join('\n');
    cachedPlayerBundleScript = new vm.Script(bundle + '\n;Scene3D;');
  }
  return cachedPlayerBundleScript;
}

const deferred = () => {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
};

const flushMicrotasks = async () => {
  for (let i = 0; i < 8; i++) await Promise.resolve();
};

test('3D retains the paused frame, pan and relative zoom through view changes and SVG export', async () => {
  const rounds = [makeTimeline(1), makeTimeline(2)];
  const { player, getEl, scene, advance } = bootLivePlayer({
    rounds, fetchImpl: async () => ({ok:true, json:async () => rounds[1]}),
  });
  let paints = 0, lost;
  scene.renderer = onLoss => {
    lost = onLoss;
    return {rig:new scene.Rig(), paint() { paints++; }};
  };
  const toggle = id => getEl(id).dispatchEvent({type:'click'});
  const selected = id => getEl(id).getAttribute('aria-pressed') === 'true';
  player.pause();
  player.seek(2.5);
  player.view.x = 7;
  player.view.s *= 2;
  const scale = player.view.s;
  toggle('view-3d');
  advance(100);
  advance(120);
  assert.equal(paints,1);
  assert.ok(selected('view-3d'));
  assert.equal(player.playhead,2.5);
  assert.equal(player.view.x,7);
  assert.match(getEl('export-svg').title,/PNG/);
  assert.match(player.snapshot(3), /<svg/);
  assert.ok(selected('view-3d'));
  toggle('view-2d');
  assert.ok(selected('view-2d'));
  assert.equal(player.playhead,3);
  assert.ok(Math.abs(player.view.s-scale) < 1e-8);
  toggle('view-3d');
  await flushMicrotasks();
  await player.selectRound(1);
  assert.equal(player.roundIndex,1);
  assert.ok(selected('view-3d'));
  lost();
  assert.ok(selected('view-2d'));
  assert.ok(getEl('view-3d').disabled);
  assert.match(getEl('export-svg').title,/SVG/);
});

test('3D uses the tightest opening fit for the entire formation even on a mid-fight switch', async () => {
  const rounds = [makeTimeline(1,25),makeTimeline(2,25)];
  for (const round of rounds) {
    const width = round.round===1 ? 2000 : 5000;
    round.opening.formations = [{
      team:0, placement_index:0, formation_id:7, kind:'fang', origin:'legacy',
      stance:{x:0,z:0,width,depth:5000,facing:0,level:1},
    }];
    round.units = [0,920].map((x,i) => ({
      id:i+1, kind:'fang', formation:7, original_team:0, air:false, level:1,
      radius:210, max_life:100, skills:[],
      teams:[{from:0,to:25,team:0}],
      spans:[{from:0, to:25, rebirth_count:0, x:[x,0,-x], y:[0], z:[i*600],
        vx:[0], vz:[0], body:[150], life:[100], max_life:[100], motion:[0], move_speed:[0]}],
    }));
  }
  const {player,scene,getEl,advance}=bootLivePlayer({
    rounds,fetchImpl:async () => ({ok:true,json:async () => rounds[1]}),
  });
  const rig = new scene.Rig();
  let bounds, applied;
  const start = rig.start.bind(rig);
  rig.start=(...args)=>{ applied=args[6]; start(...args); };
  scene.renderer=()=>({rig,paint(){ bounds=rig.bounds(); rig.clear(); }});
  player.pause();
  player.seek(25);
  assert.equal(player.units[0].fit3d,undefined);
  getEl('view-3d').dispatchEvent({type:'click'});
  advance(5);
  const k = player.units[0].fit3d;
  assert.equal(applied,1);
  assert.ok(k>0 && k<1);
  assert.equal(player.units[1].fit3d,k);
  player.seek(0);
  for (const s of [.25,100]) {
    player.view.s=s;
    advance(30+s);
    assert.ok(bounds.minX>=-10 && bounds.maxX<=10 && bounds.maxX>9.2);
    assert.equal(player.units[0].fit3d,k);
    assert.equal(applied,k);
  }
  player.seek(10);
  advance(150);
  assert.ok(Math.abs(applied-(k+1)/2)<1e-8);
  player.seek(20);
  advance(170);
  assert.equal(applied,1);
  await player.selectRound(1);
  assert.deepEqual(Array.from(player.units,u=>u.fit3d),[1,1]);
});

test('S(0) opening frame renders annotations and translucent recovered ghosts in 2D SVG and 3D', () => {
  const round = makeTimeline(2, 10);
  round.rosters = [[{ kind: 'sledgehammer', count: 1, investment_supply: 200, techs: [
    { key: 'armor_piercing_bullets', active: true, activated_this_round: false },
    { key: 'field_maintenance', active: true, activated_this_round: true },
  ] }], []];
  round.opening = {
    sides: [{ opening_supply: 400 }, { opening_supply: 400 }],
    formations: [
      {
        team: 0, placement_index: 0, formation_id: 8, kind: 'sledgehammer', origin: 'legacy',
        stance: { x: 0, z: -6000, width: 5000, depth: 2000, facing: 0, level: 2 },
        moved_from: { x: -4000, z: -6000, width: 5000, depth: 2000, facing: 0, level: 1 },
        level_before: 1,
        applied_skills: [{ skill_key: 'redeployment', kind: 'redeployment' }],
      },
      {
        team: 0, placement_index: 1, kind: 'rhino', origin: 'legacy',
        stance: { x: 8000, z: -6000, width: 3000, depth: 3000, facing: 0, level: 1 },
        recovered: true,
        applied_skills: [{ skill_key: 'field_recovery', kind: 'field_recovery' }],
      },
    ],
    recovered_constructions: [
      {
        team: 0, index: 0, kind: 'defensive_wall', x: 0, z: -2000, width: 6000, depth: 1000,
        facing: 0, segment_offsets: [-2400, -1200, 0, 1200, 2400], skill_key: 'field_recovery',
      },
    ],
    new_contraptions: [],
  };
  round.units = [-2000, -1000, 0, 1000, 2000].map((x, i) => ({
    id: i + 1, kind: 'sledgehammer', formation: 8, original_team: 0, level: 2, air: false,
    radius: 350, max_life: 100, skills: [],
    teams: [{ from: 0, to: 10, team: 0 }],
    spans: [{ from: 0, to: 10, rebirth_count: 0, x: [x], y: [0], z: [-6000], vx: [0], vz: [0], body: [0], life: [100], max_life: [100], motion: [0], move_speed: [0] }],
  }));
  const { player, scene, getEl, advance } = bootLivePlayer({ rounds: [round] });
  assert.equal(player.startTick, 0);
  player.pause();
  player.seek(0);
  const svg0 = player.snapshot(0);
  assert.match(svg0, /opening/);
  assert.match(svg0, /stroke="rgb\(255,210,77\)"/);
  assert.match(svg0, /↑ Lv\.2/);
  assert.doesNotMatch(svg0, /NaN|Infinity|<image/);

  const rig = new scene.Rig();
  const alphas = [];
  const start = rig.start.bind(rig);
  rig.start = (...args) => { alphas.push(args[8]); start(...args); };
  scene.renderer = () => ({ rig, paint() { rig.clear(); } });
  getEl('view-3d').dispatchEvent({ type: 'click' });
  player.seek(0);
  advance(10);
  assert.ok(alphas.some((a) => a > 0 && a < 0.5), 'S(0) 3D view renders translucent recovered ghosts');
  alphas.length = 0;
  player.seek(1);
  advance(30);
  assert.ok(alphas.every((a) => a >= 0.99), 'tick 1 combat omits recovered ghosts');
});

test('WebGL 2 is optional and first requested by the 3D button', () => {
  const {player,getEl,advance} = bootLivePlayer({rounds:[makeTimeline(1)]});
  player.pause();
  player.seek(2);
  const button = getEl('view-3d');
  assert.equal(button.disabled,false);
  button.dispatchEvent({type:'click'});
  assert.equal(button.disabled,true);
  advance(100);
  assert.equal(player.playhead,2);
  assert.match(player.snapshot(), /<svg/);
});

test('live mode boots via __MECHBENCH_BOOT__, prefetches sequentially, prioritizes on-demand rounds, and switches cached rounds synchronously', async () => {
  const timelines = [makeTimeline(1, 4), makeTimeline(2, 6), makeTimeline(3, 8)];
  const gates = new Map();
  const requests = [];

  const { player, document, getEl } = bootLivePlayer({
    rounds: timelines,
    title: 'Match Alpha',
    fetchRound: (index) => {
      requests.push(index);
      const gate = deferred();
      if (!gates.has(index)) gates.set(index, []);
      gates.get(index).push(gate);
      return gate.promise;
    },
  });

  await flushMicrotasks();
  assert.equal(document.title, 'Match Alpha · mechbench');
  assert.equal(player.roundIndex, 0);
  assert.equal(player.data.round, 1);
  assert.equal(getEl('battle-round').textContent, 'Round 1');
  assert.deepEqual(requests, [1]);
  assert.equal(player.rounds[0].round, 1);
  assert.equal(player.rounds[1], null);
  assert.equal(player.rounds[2], null);

  // User jumps directly to round 3 while background prefetch is still blocked on round 2 (index 1).
  const jumpPromise = player.selectRound(2);
  assert.equal(getEl('battle-round').textContent, 'Round 3…');
  assert.deepEqual(requests, [1, 2]);

  // On-demand round 3 (index 2) completes first.
  gates.get(2).shift().resolve(timelines[2]);
  await jumpPromise;
  assert.equal(player.roundIndex, 2);
  assert.equal(player.data.round, 3);
  assert.equal(getEl('battle-round').textContent, 'Round 3');
  assert.equal(getEl('round').value, '2');

  // Releasing background prefetch for index 1 caches round 2 without hijacking the active round or re-fetching index 2.
  gates.get(1).shift().resolve(timelines[1]);
  await flushMicrotasks();
  assert.equal(player.roundIndex, 2);
  assert.equal(player.rounds[1].round, 2);
  assert.equal(player.rounds[2].round, 3);
  assert.deepEqual(requests, [1, 2]);

  // Already-cached rounds switch synchronously with zero additional network calls.
  const syncResult = player.selectRound(1);
  assert.equal(syncResult, undefined);
  assert.equal(player.roundIndex, 1);
  assert.equal(player.data.round, 2);
  assert.equal(getEl('battle-round').textContent, 'Round 2');
  player.selectRound(0);
  assert.equal(player.roundIndex, 0);
  assert.equal(player.data.round, 1);
  assert.deepEqual(requests, [1, 2]);
});

test('live mode handles failed round fetch cleanly without breaking current playback', async () => {
  const timelines = [makeTimeline(1, 4), makeTimeline(2, 6)];
  const gates = [];

  const { player, getEl } = bootLivePlayer({
    rounds: timelines,
    fetchRound: () => {
      const gate = deferred();
      gates.push(gate);
      return gate.promise;
    },
  });

  await flushMicrotasks();
  assert.equal(gates.length, 1);

  const failedSelect = player.selectRound(1);
  assert.equal(getEl('battle-round').textContent, 'Round 2…');
  // Dedupes against the in-flight prefetch request for index 1.
  assert.equal(gates.length, 1);

  gates.shift().reject(new Error('round 1 failed (500)'));
  await failedSelect;
  assert.equal(player.roundIndex, 0);
  assert.equal(getEl('round').value, '0');
  assert.equal(getEl('battle-round').textContent, 'Round 2 unavailable');
});

test('next-round navigation retries the failed round instead of skipping it', async () => {
  const timelines = [makeTimeline(1), makeTimeline(2)];
  const gates = [];
  const requests = [];
  const { player, getEl } = bootLivePlayer({
    rounds: timelines,
    fetchRound: (index) => {
      requests.push(index);
      const gate = deferred();
      gates.push(gate);
      return gate.promise;
    },
  });
  const failed = player.selectRound(1);
  gates.shift().reject(new Error('round 1 failed (500)'));
  await failed;
  assert.equal(player.roundIndex, 0);
  assert.equal(getEl('round').value, '0');
  getEl('next-round').dispatchEvent({ type: 'click' });
  assert.deepEqual(requests, [1, 1]);
  gates.shift().resolve(timelines[1]);
  await flushMicrotasks();
  assert.equal(player.roundIndex, 1);
});

test('player-stage.html leaves #opt-autoplay unchecked by default', () => {
  const html = readFileSync(new URL('../public/player-stage.html', import.meta.url), 'utf8');
  const match = html.match(/<input\b[^>]*\bid="opt-autoplay"[^>]*>/);
  assert.ok(match, 'expected #opt-autoplay input in player-stage.html');
  assert.doesNotMatch(match[0], /\bchecked\b/);
});

for (const autoplay of [false, true]) {
  test(`jumping to a cached different round while playing ${autoplay ? 'keeps playing' : 'pauses'} when opt-autoplay is ${autoplay ? 'on' : 'off'}`, async () => {
    const timelines = [makeTimeline(1, 100), makeTimeline(2, 100)];
    const { player, getEl, advance } = bootLivePlayer({
      rounds: timelines,
      autoplay,
      fetchImpl: async () => ({ ok: true, json: async () => timelines[1] }),
    });
    await flushMicrotasks();
    assert.equal(player.rounds[1]?.round, 2);

    advance(1000);
    assert.ok(player.playhead > 0);
    assert.equal(getEl('play').classList.contains('playing'), true);
    assert.equal(getEl('play').getAttribute('aria-label'), 'Pause');

    const syncResult = player.selectRound(1);
    assert.equal(syncResult, undefined);
    assert.equal(player.roundIndex, 1);
    assert.equal(player.playhead, 0);
    assert.equal(getEl('play').classList.contains('playing'), autoplay);
    assert.equal(getEl('play').getAttribute('aria-label'), autoplay ? 'Pause' : 'Play');

    advance(1100);
    if (autoplay) {
      assert.ok(player.playhead > 0);
      assert.equal(getEl('play').classList.contains('playing'), true);
      assert.equal(getEl('play').getAttribute('aria-label'), 'Pause');
    } else {
      assert.equal(player.playhead, 0);
      assert.equal(getEl('play').classList.contains('playing'), false);
      assert.equal(getEl('play').getAttribute('aria-label'), 'Play');
    }
  });
}

for (const autoplay of [false, true]) {
  test(`jumping to an uncached different round while playing lands ${autoplay ? 'playing' : 'paused'} when opt-autoplay is ${autoplay ? 'on' : 'off'}`, async () => {
    const timelines = [makeTimeline(1, 100), makeTimeline(2, 100)];
    const gate = deferred();
    const { player, getEl, advance } = bootLivePlayer({
      rounds: timelines,
      autoplay,
      fetchImpl: () => gate.promise,
    });

    advance(1000);
    const before = player.playhead;
    assert.ok(before > 0);
    assert.equal(getEl('play').classList.contains('playing'), true);
    assert.equal(getEl('play').getAttribute('aria-label'), 'Pause');

    const pending = player.selectRound(1);
    assert.equal(getEl('play').classList.contains('playing'), false);
    assert.equal(getEl('play').getAttribute('aria-label'), 'Play');
    advance(1100);
    assert.equal(player.playhead, before);

    gate.resolve({ ok: true, json: async () => timelines[1] });
    await pending;
    assert.equal(player.roundIndex, 1);
    assert.equal(player.playhead, 0);
    assert.equal(getEl('play').classList.contains('playing'), autoplay);
    assert.equal(getEl('play').getAttribute('aria-label'), autoplay ? 'Pause' : 'Play');

    advance(1200);
    if (autoplay) {
      assert.ok(player.playhead > 0);
      assert.equal(getEl('play').classList.contains('playing'), true);
      assert.equal(getEl('play').getAttribute('aria-label'), 'Pause');
    } else {
      assert.equal(player.playhead, 0);
      assert.equal(getEl('play').classList.contains('playing'), false);
      assert.equal(getEl('play').getAttribute('aria-label'), 'Play');
    }
  });
}

test('jumping to a different round while already paused stays paused even when opt-autoplay is on', async () => {
  const timelines = [makeTimeline(1, 100), makeTimeline(2, 100), makeTimeline(3, 100)];
  const gates = new Map();
  const { player, getEl, advance } = bootLivePlayer({
    rounds: timelines,
    autoplay: true,
    fetchImpl: (url) => {
      const gate = deferred();
      gates.set(url, gate);
      return gate.promise;
    },
  });
  await flushMicrotasks();

  // Populate cache for round 2 (/api/round/1) while leaving round 3 (/api/round/2) uncached.
  gates.get('/api/round/1').resolve({ ok: true, json: async () => timelines[1] });
  await flushMicrotasks();
  assert.equal(player.rounds[1]?.round, 2);
  assert.equal(player.rounds[2], null);

  player.pause();
  advance(1000);
  assert.equal(getEl('play').classList.contains('playing'), false);
  assert.equal(getEl('play').getAttribute('aria-label'), 'Play');

  // Cached jump stays paused.
  player.selectRound(1);
  assert.equal(player.roundIndex, 1);
  assert.equal(getEl('play').classList.contains('playing'), false);
  assert.equal(getEl('play').getAttribute('aria-label'), 'Play');
  advance(1100);
  assert.equal(player.playhead, 0);

  // Uncached jump stays paused after fetch completes.
  const pending = player.selectRound(2);
  gates.get('/api/round/2').resolve({ ok: true, json: async () => timelines[2] });
  await pending;
  assert.equal(player.roundIndex, 2);
  assert.equal(getEl('play').classList.contains('playing'), false);
  assert.equal(getEl('play').getAttribute('aria-label'), 'Play');
  advance(1200);
  assert.equal(player.playhead, 0);
});

for (const autoplay of [false, true]) {
  test(`resuming playback while an uncached round is loading lands ${autoplay ? 'playing' : 'paused'} when opt-autoplay is ${autoplay ? 'on' : 'off'}`, async () => {
    const timelines = [makeTimeline(1, 100), makeTimeline(2, 100)];
    const gate = deferred();
    const { player, getEl, advance } = bootLivePlayer({
      rounds: timelines,
      autoplay,
      fetchImpl: () => gate.promise,
    });

    player.pause();
    advance(1000);
    const pending = player.selectRound(1);
    getEl('play').dispatchEvent({ type: 'click' });

    gate.resolve({ ok: true, json: async () => timelines[1] });
    await pending;
    assert.equal(player.roundIndex, 1);
    assert.equal(player.playhead, 0);
    assert.equal(getEl('play').classList.contains('playing'), autoplay);
    assert.equal(getEl('play').getAttribute('aria-label'), autoplay ? 'Pause' : 'Play');

    advance(1100);
    if (autoplay) assert.ok(player.playhead > 0);
    else assert.equal(player.playhead, 0);
  });
}

for (const autoplay of [false, true]) {
  for (const paused of [false, true]) {
    test(`cancelling a round load preserves ${paused ? 'paused' : 'playing'} state when opt-autoplay is ${autoplay ? 'on' : 'off'}`, async () => {
      const timelines = [makeTimeline(1, 100), makeTimeline(2, 100)];
      const gate = deferred();
      const { player, getEl, advance } = bootLivePlayer({
        rounds: timelines,
        autoplay,
        fetchImpl: () => gate.promise,
      });
      if (paused) player.pause();
      const pending = player.selectRound(1);
      player.selectRound(0);
      assert.equal(getEl('play').classList.contains('playing'), !paused);
      assert.equal(getEl('play').getAttribute('aria-label'), paused ? 'Play' : 'Pause');
      const before = player.playhead;
      advance(1000);
      if (paused) assert.equal(player.playhead, before);
      else assert.ok(player.playhead > before);
      gate.resolve({ ok: true, json: async () => timelines[1] });
      await pending;
      assert.equal(player.roundIndex, 0, 'the cancelled request must not switch rounds later');
      assert.equal(player.rounds[1].round, 2, 'the cancelled request can still populate the cache');
    });
  }
}

test('reaching the end of a round pauses when opt-autoplay is off and advances when opt-autoplay is on', async () => {
  // Autoplay OFF: pauses at the end of round 1 without advancing.
  {
    const timelines = [makeTimeline(1, 4), makeTimeline(2, 100)];
    const { player, getEl, advance } = bootLivePlayer({
      rounds: timelines,
      autoplay: false,
      fetchImpl: async () => ({ ok: true, json: async () => timelines[1] }),
    });
    await flushMicrotasks();
    player.seek(player.endTick);
    advance(1000);
    assert.equal(player.roundIndex, 0);
    assert.equal(player.playhead, player.endTick);
    assert.equal(getEl('play').classList.contains('playing'), false);
    assert.equal(getEl('play').getAttribute('aria-label'), 'Play');
    advance(1100);
    assert.equal(player.roundIndex, 0);
    assert.equal(player.playhead, player.endTick);
  }

  // Autoplay ON with cached next round: advances and continues playing.
  {
    const timelines = [makeTimeline(1, 4), makeTimeline(2, 100)];
    const { player, getEl, advance } = bootLivePlayer({
      rounds: timelines,
      autoplay: true,
      fetchImpl: async () => ({ ok: true, json: async () => timelines[1] }),
    });
    await flushMicrotasks();
    assert.equal(player.rounds[1]?.round, 2);
    player.seek(player.endTick);
    advance(1000);
    assert.equal(player.roundIndex, 1);
    assert.equal(player.playhead, 0);
    assert.equal(getEl('play').classList.contains('playing'), true);
    assert.equal(getEl('play').getAttribute('aria-label'), 'Pause');
    advance(1100);
    assert.ok(player.playhead > 0);
  }

  // Autoplay ON with uncached next round: fetches and resumes playing once loaded.
  {
    const timelines = [makeTimeline(1, 4), makeTimeline(2, 100)];
    const gate = deferred();
    const { player, getEl, advance } = bootLivePlayer({
      rounds: timelines,
      autoplay: true,
      fetchImpl: () => gate.promise,
    });
    player.seek(player.endTick);
    advance(1000);
    assert.equal(player.roundIndex, 0);
    assert.equal(getEl('play').classList.contains('playing'), false);
    assert.equal(getEl('play').getAttribute('aria-label'), 'Play');
    gate.resolve({ ok: true, json: async () => timelines[1] });
    await flushMicrotasks();
    assert.equal(player.roundIndex, 1);
    assert.equal(player.playhead, 0);
    assert.equal(getEl('play').classList.contains('playing'), true);
    assert.equal(getEl('play').getAttribute('aria-label'), 'Pause');
    advance(1100);
    assert.ok(player.playhead > 0);
  }
});

test('match opening actions render in deploy-panel with flank, level, supply deltas, and toggle', () => {
  const round = makeTimeline(2, 100);
  round.opening.sides[0].actions = [
    { type: 'choose_reinforce_item', key: 'refund_100', supply: 500, spent: -100 },
    { type: 'unlock_unit', key: 'fortress', unit: 'fortress', supply: 300, spent: 200 },
    { type: 'buy_unit', key: 'fang', unit: 'fang', flank: true, supply: 200, spent: 100 },
    { type: 'upgrade_unit', unit: 'crawler', level: 2, supply: 100, spent: 100 },
    { type: 'strengthen_tower', key: 'energy_tower', level: 1, supply: 0, spent: 100 },
    { type: 'move_unit', unit: 'crawler', supply: 0, spent: 0 },
  ];
  const { getEl } = bootLivePlayer({ rounds: [round], fetchImpl: async () => ({ ok: false }) });

  assert.equal(getEl('deploy-panel-0').hidden, false);
  assert.equal(getEl('deploy-panel-1').hidden, true);
  const rows = getEl('deploy-log-0').children;
  assert.equal(rows.length, 6);
  assert.equal(rows[0].children[0].textContent, 'REINFORCE');
  assert.equal(rows[0].children[2].textContent, '+100');
  assert.equal(rows[2].children[0].textContent, 'FLANK');
  assert.equal(rows[2].children[1].textContent, 'Fang');
  assert.equal(rows[2].children[2].textContent, '−100');
  assert.equal(rows[3].children[0].textContent, 'UPGRADE');
  assert.equal(rows[3].children[1].textContent, 'Crawler Lv.2');
  assert.equal(rows[4].children[0].textContent, 'FORTIFY');
  assert.equal(rows[4].children[1].textContent, 'Energy Tower Lv.1');

  assert.equal(getEl('deploy-bar-0').hidden, false);
  assert.match(getEl('deploy-toggle-0').textContent, /More \(5\/6\)/);
  getEl('deploy-toggle-0').dispatchEvent({ type: 'click' });
  assert.equal(getEl('deploy-panel-0').classList.contains('expanded'), true);
  assert.match(getEl('deploy-toggle-0').textContent, /Less \(6\)/);
});

test('live mode boots directly on embedded.initialIndex and lazily loads earlier rounds', async () => {
  const timelines = [makeTimeline(1, 20), makeTimeline(2, 40), makeTimeline(3, 60)];
  const fetched = [];
  const { player, getEl } = bootLivePlayer({
    rounds: timelines,
    initialIndex: 1,
    fetchRound: async (index) => {
      fetched.push(index);
      return timelines[index];
    },
  });

  assert.equal(player.roundIndex, 1);
  assert.equal(getEl('round').value, '1');
  assert.equal(getEl('previous-round').disabled, false);
  assert.equal(getEl('next-round').disabled, false);
  assert.equal(player.rounds[0], null);
  assert.equal(player.rounds[1]?.round, 2);

  player.selectRound(0);
  await flushMicrotasks();
  assert.deepEqual(fetched, [2, 0]);
  assert.equal(player.roundIndex, 0);
  assert.equal(getEl('round').value, '0');
  assert.equal(getEl('previous-round').disabled, true);
});
