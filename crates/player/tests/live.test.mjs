import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert/strict';

const source = (name) => readFileSync(new URL(`../web/${name}.js`, import.meta.url), 'utf8');

const makeTimeline = (round, ticks = 4) => ({
  schema: 'mechcore.player',
  producer: 'simulator',
  round,
  ticks,
  ticks_per_second: 20,
  cores: [
    { name: 'Blue', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
    { name: 'Red', begin: 3000, maximum: 3000, damage: 0, supply: 200, officers: [], tower_cards: { energy: [], blueprints: [] } },
  ],
  rosters: [[], []],
  arsenals: [{ skills: [], equipment: [] }, { skills: [], equipment: [] }],
  score_sources: [],
  field: { half_width: 24000, half_depth: 18000 },
  regions: [],
  units: [],
  buildings: [],
  projectiles: [],
  shields: [],
  terrains: [],
  deployments: [],
  cues: [],
  clips: [],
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

function bootLivePlayer({ rounds, fetchImpl }) {
  const elements = new Map();
  const getEl = (id) => {
    if (!elements.has(id)) elements.set(id, makeElement('div', id));
    return elements.get(id);
  };
  getEl('timeline').textContent = JSON.stringify({
    live: true,
    rounds: rounds.map((round, index) => ({ index, round: round.round })),
    initial: rounds[0],
  });
  getEl('roster-assets').textContent = JSON.stringify({ units: {}, techs: {}, images: {} });
  getEl('arsenal-assets').textContent = JSON.stringify({ skills: {}, equipment: {}, images: {} });
  getEl('tower-assets').textContent = readFileSync(new URL('../web/tower-cards.json', import.meta.url), 'utf8');
  const optAutoplay = makeElement('input', 'opt-autoplay');
  optAutoplay.checked = true;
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
  let animationCallback;
  const context = {
    document,
    window: windowObj,
    fetch: fetchImpl,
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

  const scripts = [
    'sandworm-motion', 'sprites', 'scene3d', 'board3d', 'model-sizes', 'models3d',
    'models/01-12', 'models/13-24', 'models/worm', 'models/25-2002',
    'snapshot', 'terrain', 'skill-icons', 'deployment',
    'lead-in', 'spawn', 'settlement', 'hud', 'roster', 'arsenal', 'player',
  ];
  const bundle = scripts.map((name) => source(name)).join('\n');
  const scene = vm.runInNewContext(bundle + '\n;Scene3D;', context);
  return { player: windowObj.player, elements, getEl, scene, advance: (time) => animationCallback(time) };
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
    round.formation_bounds = {7:{x:0,z:0,width,depth:5000,facing:0,level:1}};
    round.units = [0,920].map((x,i) => ({
      id:i+1, unit_type:9, kind:'fang', formation:7, team:0, air:false, level:1,
      from:1, to:25, radius:210, max_life:100, x:[x,0,-x], y:[0], z:[i*600],
      body:[150], life:[100], motion:[0], aim:[0],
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
  player.seek(1);
  for (const s of [.25,100]) {
    player.view.s=s;
    advance(30+s);
    assert.ok(bounds.minX>=-10 && bounds.maxX<=10 && bounds.maxX>9.2);
    assert.equal(player.units[0].fit3d,k);
    assert.equal(applied,k);
  }
  player.seek(11);
  advance(150);
  assert.ok(Math.abs(applied-(k+1)/2)<1e-8);
  player.seek(21);
  advance(170);
  assert.equal(applied,1);
  await player.selectRound(1);
  assert.deepEqual(Array.from(player.units,u=>u.fit3d),[1,1]);
});

test('3D checks the earlier, rotated deployment as well as the final standing formation', () => {
  const round=makeTimeline(1);
  const final={x:0,z:0,width:5000,depth:2000,facing:0,level:1};
  const opening={...final,width:2000,depth:5000};
  round.formation_bounds={8:final};
  round.lead_in={
    ticks:60, supply:[0,0],
    formations:[{team:0,index:0,kind:'sledgehammer',formation:8,opening}],
    tracks:[[{action:'move_unit',start:8,ticks:40,changes:[{formation:0,to:final}]}],[]],
  };
  round.units=[-2000,-1000,0,1000,2000].map((x,i)=>({
    id:i+1,unit_type:13,kind:'sledgehammer',formation:8,team:0,level:1,air:false,
    from:1,to:4,radius:350,max_life:100,x:[x],y:[0],z:[0],body:[0],life:[100],motion:[0],aim:[0],
  }));
  const {player,scene,getEl,advance}=bootLivePlayer({rounds:[round]});
  const rig=new scene.Rig();
  let bounds;
  scene.renderer=()=>({rig,paint(){bounds=rig.bounds();rig.clear();}});
  player.pause();
  getEl('view-3d').dispatchEvent({type:'click'});
  player.view.s=12;
  advance(10);
  const k=player.units[0].fit3d;
  assert.ok(k>0 && k<1 && player.units.every(u=>u.fit3d===k));
  assert.ok(bounds.minD>=-25 && bounds.maxD<=25 && bounds.minD < -24);
  player.seek(1);
  advance(30);
  assert.ok(bounds.minX>=-25 && bounds.maxX<=25 && bounds.maxX>20);
  assert.ok(bounds.minD>=-10 && bounds.maxD<=10);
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

test('live mode starts with round 0, prefetches sequentially, prioritizes on-demand rounds, and switches cached rounds synchronously', async () => {
  const timelines = [makeTimeline(1, 4), makeTimeline(2, 6), makeTimeline(3, 8)];
  const gates = new Map();
  const requests = [];

  const { player, getEl } = bootLivePlayer({
    rounds: timelines,
    fetchImpl: (url) => {
      requests.push(url);
      const gate = deferred();
      if (!gates.has(url)) gates.set(url, []);
      gates.get(url).push(gate);
      return gate.promise;
    },
  });

  await flushMicrotasks();
  assert.equal(player.roundIndex, 0);
  assert.equal(player.data.round, 1);
  assert.equal(getEl('battle-round').textContent, 'Round 1');
  assert.deepEqual(requests, ['/api/round/1']);
  assert.equal(player.rounds[0].round, 1);
  assert.equal(player.rounds[1], null);
  assert.equal(player.rounds[2], null);

  // User jumps directly to round 3 while background prefetch is still blocked on round 2 (/api/round/1).
  const jumpPromise = player.selectRound(2);
  assert.equal(getEl('battle-round').textContent, 'Round 3…');
  assert.deepEqual(requests, ['/api/round/1', '/api/round/2']);

  // On-demand round 3 (/api/round/2) completes first.
  gates.get('/api/round/2').shift().resolve({
    ok: true,
    status: 200,
    json: async () => timelines[2],
  });
  await jumpPromise;
  assert.equal(player.roundIndex, 2);
  assert.equal(player.data.round, 3);
  assert.equal(getEl('battle-round').textContent, 'Round 3');
  assert.equal(getEl('round').value, '2');

  // Releasing background prefetch for /api/round/1 caches round 2 without hijacking the active round or re-fetching /api/round/2.
  gates.get('/api/round/1').shift().resolve({
    ok: true,
    status: 200,
    json: async () => timelines[1],
  });
  await flushMicrotasks();
  assert.equal(player.roundIndex, 2);
  assert.equal(player.rounds[1].round, 2);
  assert.equal(player.rounds[2].round, 3);
  assert.deepEqual(requests, ['/api/round/1', '/api/round/2']);

  // Already-cached rounds switch synchronously with zero additional network calls.
  const syncResult = player.selectRound(1);
  assert.equal(syncResult, undefined);
  assert.equal(player.roundIndex, 1);
  assert.equal(player.data.round, 2);
  assert.equal(getEl('battle-round').textContent, 'Round 2');
  player.selectRound(0);
  assert.equal(player.roundIndex, 0);
  assert.equal(player.data.round, 1);
  assert.deepEqual(requests, ['/api/round/1', '/api/round/2']);
});

test('live mode handles failed round fetch cleanly without breaking current playback', async () => {
  const timelines = [makeTimeline(1, 4), makeTimeline(2, 6)];
  const gates = [];

  const { player, getEl } = bootLivePlayer({
    rounds: timelines,
    fetchImpl: () => {
      const gate = deferred();
      gates.push(gate);
      return gate.promise;
    },
  });

  await flushMicrotasks();
  assert.equal(gates.length, 1);

  const failedSelect = player.selectRound(1);
  assert.equal(getEl('battle-round').textContent, 'Round 2…');
  // Dedupes against the in-flight prefetch request for /api/round/1.
  assert.equal(gates.length, 1);

  gates.shift().resolve({ ok: false, status: 500, json: async () => ({}) });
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
    fetchImpl: (url) => {
      requests.push(url);
      const gate = deferred();
      gates.push(gate);
      return gate.promise;
    },
  });
  const failed = player.selectRound(1);
  gates.shift().resolve({ ok: false, status: 500 });
  await failed;
  assert.equal(player.roundIndex, 0);
  assert.equal(getEl('round').value, '0');
  getEl('next-round').dispatchEvent({ type: 'click' });
  assert.deepEqual(requests, ['/api/round/1', '/api/round/1']);
  gates.shift().resolve({ ok: true, json: async () => timelines[1] });
  await flushMicrotasks();
  assert.equal(player.roundIndex, 1);
});

for (const paused of [false, true]) {
  test(`cancelling a round load preserves ${paused ? 'paused' : 'playing'} state`, async () => {
    const timelines = [makeTimeline(1, 100), makeTimeline(2, 100)];
    const gate = deferred();
    const { player, advance } = bootLivePlayer({
      rounds: timelines,
      fetchImpl: () => gate.promise,
    });
    if (paused) player.pause();
    const pending = player.selectRound(1);
    player.selectRound(0);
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
