import { readFileSync } from 'node:fs';
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const referenceCatalog = JSON.parse(read('../../../../packs/reference/data/units.json'));
const scripts = ['sandworm-motion', 'sprites', 'scene3d', 'model-sizes', 'models3d',
  'models/01-12', 'models/13-24', 'models/worm', 'models/25-2002'];
const { Sprites, Scene3D, Models3D, MODEL_SIZES_3D } = vm.runInNewContext(
  scripts.map(s => read('../public/player/' + s + '.js')).join('\n') + '\n;({ Sprites, Scene3D, Models3D, MODEL_SIZES_3D });'
);

const near = (a, b) => assert.ok(Math.abs(a-b) < 1e-6, a + ' differs from ' + b);

test('orbit drag to the right decreases yaw, dragging down raises the camera', () => {
  const camera = new Scene3D.Camera({});
  const { yaw, pitch } = camera;
  camera.dragOrbit(50, 35);
  assert.ok(camera.yaw < yaw);
  assert.ok(camera.pitch > pitch);
  camera.dragOrbit(-50, -35);
  near(camera.yaw, yaw);
  near(camera.pitch, pitch);
  camera.dragOrbit(0, 1000);
  near(camera.pitch, Math.PI / 2);
  camera.dragOrbit(0, -1000);
  near(camera.pitch, .24);
});

test('board: inverse pan and projected drawing plane agree at every camera angle', () => {
  const view = {w:1280, h:720, dpr:2, s:1, x:0, z:0};
  const camera = new Scene3D.Camera(view);
  for (const [yaw,pitch] of [[0,.8],[-1.1,.5],[2,0],[Math.PI,2]]) {
    camera.orbit(yaw,pitch);
    view.s = camera.fit(415,365);
    for (const x of [-415,415]) for (const z of [-365,365]) {
      const point = camera.point(x,z);
      assert.ok(point.x >= 0 && point.x <= view.w && point.y >= 0 && point.y <= view.h);
      const world = camera.delta(point.x-view.w/2,point.y-view.h/2);
      near(world.x,x);
      near(world.z,z);
    }
    Object.assign(view,{s:8.2,x:-7,z:20});
    const angle = .7;
    camera.plane({setTransform(a,b,c,d,tx,ty) {
      const p = camera.point(3 + Math.cos(angle)*2,7 - Math.sin(angle)*2,30);
      near((tx+a)/view.dpr,p.x);
      near((ty+b)/view.dpr,p.y);
      const q = camera.point(3 - Math.sin(angle)*2,7 - Math.cos(angle)*2,30);
      near((tx+c)/view.dpr,q.x);
      near((ty+d)/view.dpr,q.y);
    }},3,7,angle,2,30);
    view.x=view.z=0;
  }
});

function render(object, state, pixels, rig = new Scene3D.Rig()) {
  const p = Object.assign(Sprites.pose(), state);
  rig.clear();
  Models3D.draw(rig, object, p, 0,0,object.air ? 70 : 0,0,1,pixels);
  assert.equal(rig.depth,0);
  const parts = rig.batches.map(b => b.data.slice(0,b.count*20));
  assert.ok(parts.every(v => v.every(Number.isFinite)));
  const {low,high,radius} = rig.bounds();
  assert.ok(high > low && high > 0 && radius > 0);
  return parts;
}

const registeredModels = [...Models3D.units.entries()].sort(([a],[b]) => a-b);
const referenceUnits = Object.entries(referenceCatalog.units).sort(([,a],[,b]) => a.id-b.id);

test('the detailed resting rigs match the measured width, depth and height in metres', () => {
  const rig = new Scene3D.Rig();
  assert.deepEqual(Object.keys(MODEL_SIZES_3D), registeredModels.map(([,m]) => m.kind));
  for (const [, model] of registeredModels) {
    const size = MODEL_SIZES_3D[model.kind];
    const air = Boolean(size.air);
    render({kind:model.kind,air},{},100,rig);
    const b = rig.bounds();
    const measured = [b.maxX-b.minX,b.maxD-b.minD,b.high-(air ? b.low : 0)];
    for (const [i,expected] of [size.width,size.depth,size.height].entries()) {
      assert.ok(Math.abs(measured[i]-expected)<.0001,model.kind+' axis '+i);
    }
  }
});

test('every reference unit and registered model fits asymmetric margins with both meshes and either footprint orientation', () => {
  const rig = new Scene3D.Rig();
  const fitCases = [
    ...referenceUnits.map(([kind, u]) => ({
      kind,
      object: {kind, radius: u.collision_radius, air: u.domain === 'air'},
      width: u.formation.footprint.width,
      depth: u.formation.footprint.depth,
    })),
    ...registeredModels.map(([, model]) => {
      const size = MODEL_SIZES_3D[model.kind];
      return {
        kind: model.kind,
        object: {kind: model.kind, air: Boolean(size.air)},
        width: Math.max(20, Math.ceil(size.width / 10) * 10 + 10),
        depth: Math.max(20, Math.ceil(size.depth / 10) * 10 + 10),
      };
    }),
  ];

  for (const {kind, object, width, depth} of fitCases) {
    for (const turned of [false,true]) {
      const box = {x:-105,z:70,w:turned ? depth : width,d:turned ? width : depth};
      // Off-centre and partly turned at tick 1, including the red flank.
      for (const side of [-1,1]) {
        const x=box.x+side*box.w*.34, z=box.z-side*box.d*.29;
        const p=Object.assign(Sprites.pose(),{facing:side*1.43,turret:.29,seed:31,t:.05,speed:4});
        const k=Models3D.fit(rig,object,p,x,z,box);
        assert.ok(k>0 && k<=1,kind);
        for (const pixels of [.25,100]) {
          rig.clear();
          Models3D.draw(rig,object,p,x,z,0,p.facing,k,pixels);
          const {minX,maxX,minD,maxD}=rig.bounds();
          assert.ok(minX>=box.x-box.w/2 && maxX<=box.x+box.w/2,kind+' x');
          assert.ok(-maxD>=box.z-box.d/2 && -minD<=box.z+box.d/2,kind+' z');
        }
      }
    }
  }
});

for (const [kind, u] of referenceUnits) {
  test('reference unit '+u.id+' '+kind+' uses geometric fallback without colliding on numeric ID', () => {
    assert.equal(Models3D.resolve({kind, id: u.id}), undefined);
    const object = {kind, id: u.id, radius: u.collision_radius, air: u.domain === 'air'};
    for (const pixels of [.25, 100]) {
      const rest = render(object, {}, pixels);
      const move = {speed: u.move_speed, walk: 2.71};
      const attack = u.attack.path.type === 'projectile'
        ? {fireAge: .052, fireIndex: 1}
        : {strike: .4, strikeIndex: 1, strikeReach: .7};
      assert.notDeepEqual(render(object, move, pixels), rest, 'travel');
      assert.notDeepEqual(render(object, {...attack, attacking: true}, pixels), rest, 'attack');
      assert.notDeepEqual(render(object, {team: Sprites.TEAMS[1]}, pixels), rest, 'team');
      assert.deepEqual(render(object, {}, pixels), rest, 'rewind');
    }
  });
}

const UNDERGROUND_KINDS = new Set(['sandworm', 'larva']);
const DIRECT_ATTACK_KINDS = new Set([
  'crawler', 'rhino', 'sandworm', 'larva', 'spider_mine', 'centurion',
  'melting_point', 'steel_ball', 'raiden', 'vortex',
]);

for (const [id, model] of registeredModels) {
  const { kind } = model;
  const air = Boolean(MODEL_SIZES_3D[kind]?.air);
  test('model '+id+' '+kind+' moves, attacks and returns to its original pose', () => {
    assert.equal(Models3D.units.get(id)?.kind, kind);
    const object = {kind, air};
    for (const pixels of [.25,100]) {
      const rest = render(object,{},pixels);
      const move = {speed: 10, walk: 2.71};
      if (UNDERGROUND_KINDS.has(kind)) Object.assign(move,{underground:1});
      const attack = DIRECT_ATTACK_KINDS.has(kind)
        ? {strike:.4,strikeIndex:1,strikeReach:.7}
        : {fireAge:.052,fireIndex:1};
      assert.notDeepEqual(render(object,move,pixels),rest,'travel');
      assert.notDeepEqual(render(object,{...attack,attacking:true},pixels),rest,'attack');
      assert.notDeepEqual(render(object,{team:Sprites.TEAMS[1]},pixels),rest,'team');
      assert.deepEqual(render(object,{},pixels),rest,'rewind');
    }
  });
}

test('a spin, a dive, an emergence and different bite targets change the rig itself', () => {
  const sample=(kind,pose) => render({kind},pose,100);
  assert.notDeepEqual(sample('rhino',{spin:.33}),sample('rhino',{}));
  for (const kind of ['sandworm','larva']) {
    assert.notDeepEqual(sample(kind,{burrow:.46}),sample(kind,{emerge:.46}));
    assert.notDeepEqual(sample(kind,{strike:.46,strikeAir:true}),sample(kind,{strike:.46}));
  }
});

test('all 35 models calibrate isotropically and ground units keep low >= -0.05 across idle and walk', () => {
  const rig = new Scene3D.Rig();
  for (const [, model] of registeredModels) {
    const size = MODEL_SIZES_3D[model.kind];
    const air = Boolean(size.air);
    render({kind:model.kind,air},{},100,rig);
    assert.ok(model.axes, `${model.kind} must calibrate axes`);
    const vals = [model.axes.x, model.axes.d, model.axes.h];
    const aniso = Math.max(...vals) / Math.min(...vals);
    assert.ok(aniso <= 1.05, `${model.kind} anisotropy ${aniso.toFixed(4)} exceeds 1.05`);

    if (!air && !UNDERGROUND_KINDS.has(model.kind)) {
      for (const pixels of [.25, 100]) {
        const floorTol = pixels >= 1 ? -0.05 : -0.10;
        for (const pose of [{}, {speed: 10, walk: .7}, {speed: 10, walk: 2.1}, {speed: 10, walk: 4.3}]) {
          render({kind:model.kind,air:false},pose,pixels,rig);
          const { low } = rig.bounds();
          assert.ok(low >= floorTol, `${model.kind} ground clip low=${low.toFixed(4)} at walk=${pose.walk ?? 0} px=${pixels}`);
        }
      }
    }
  }
});

test('3D structures expose sentry_missile with nose-up positive pitch and combat buildings', () => {
  const rig = new Scene3D.Rig();
  for (const kind of ['sentry_missile','interceptor','anti_armor_turret','rapid_fire_turret','energy_tower','research_center','defensive_wall']) {
    assert.ok(Models3D.structures.has(kind), `Models3D.structures must expose ${kind}`);
    const obj = {kind, width: 30, depth: 10};
    for (const pixels of [.25, 100]) {
      const p = Sprites.pose();
      rig.clear();
      Models3D.draw(rig, obj, p, 0, 0, kind === 'sentry_missile' ? 20 : 0, 0, 1, pixels);
      assert.equal(rig.depth, 0);
      const b = rig.bounds();
      assert.ok(b.high > b.low && b.radius > 0, `${kind} bounds valid`);
    }
  }

  // Positive pose.pitch climbs nose (-D) up; negative pitch dives nose (-D) down.
  const noseTailH = (pitch) => {
    rig.clear();
    const p = Object.assign(Sprites.pose(), { pitch });
    Models3D.draw(rig, {kind:'sentry_missile'}, p, 0, 0, 0, 0, 1, 100);
    let noseH = 0, noseD = Infinity, tailH = 0, tailD = -Infinity;
    for (const batch of rig.batches) {
      for (let i = 0; i < batch.count * 20; i += 20) {
        const d = batch.data[i + 10], h = batch.data[i + 11];
        if (d < noseD) { noseD = d; noseH = h; }
        if (d > tailD) { tailD = d; tailH = h; }
      }
    }
    return { noseH, tailH };
  };
  const climb = noseTailH(0.5);
  assert.ok(climb.noseH > climb.tailH + 2, `climbing sentry_missile noseH=${climb.noseH} must be above tailH=${climb.tailH}`);
  const dive = noseTailH(-0.5);
  assert.ok(dive.noseH < dive.tailH - 2, `diving sentry_missile noseH=${dive.noseH} must be below tailH=${dive.tailH}`);
});

test('has_body:false hulls ignore p.turret while multi-weapon units and worms rotate cleanly', () => {
  const FIXED_HULL_KINDS = [
    'wasp','phoenix','overlord','wraith','phantom_ray','raiden','abyss',
    'fang','steel_ball','vortex','void_eye','hound','crawler','rhino','spider_mine',
  ];
  for (const kind of FIXED_HULL_KINDS) {
    const air = Boolean(MODEL_SIZES_3D[kind]?.air);
    const rest = render({kind,air},{},100);
    const turned = render({kind,air},{turret:.9},100);
    assert.deepEqual(turned, rest, `${kind} hull must ignore p.turret`);
  }

  // Wraith independent ventral turrets respond to weaponRotations
  const wraithRest = render({kind:'wraith',air:true},{},100);
  const wraithTurn = render({kind:'wraith',air:true},{weaponRotations: new Map([[0, .8]])},100);
  assert.notDeepEqual(wraithTurn, wraithRest, 'wraith ventral turret 0 must rotate via weaponRotations');

  // Mountain standalone cannons rotate independently inside shoulder turret group
  const mtnBase = render({kind:'mountain',air:false},{turret:.4},100);
  const mtnAim = render({kind:'mountain',air:false},{turret:.4, weaponRotations: new Map([[3, .9], [4, -.3]])},100);
  assert.notDeepEqual(mtnAim, mtnBase, 'mountain standalone cannons must rotate via weaponRotations');

  // Surfaced Sandworm & Larva aim head/torso with p.turret
  for (const kind of ['sandworm','larva']) {
    assert.notDeepEqual(render({kind,air:false},{turret:.6},100), render({kind,air:false},{},100), `${kind} must turn with p.turret`);
  }
});

test('weapon alignment invariants: Centurion straight gun, Fang level rifle, Phantom Ray L/R parity, Farseer forward wheels', () => {
  const rig = new Scene3D.Rig();
  // 1. Centurion default autocannon barrel points straight forward (-D), not sideways
  render({kind:'centurion',air:false},{fireAge:.05},100,rig);
  let foundForwardBarrel = false;
  for (const batch of rig.batches) {
    if (batch.kind !== 'cyl' && batch.kind !== 'box') continue;
    for (let i = 0; i < batch.count * 20; i += 20) {
      const a = batch.data;
      const x = a[i + 9], d = a[i + 10], h = a[i + 11];
      if (x > 4 && d < -6 && h > 10 && h < 18) {
        // Longest column vector of this part must align along D (|colX| << |colD|)
        const lens = [0, 3, 6].map((off) => ({
          vx: a[i + off], vd: a[i + off + 1], vh: a[i + off + 2],
          len: Math.hypot(a[i + off], a[i + off + 1], a[i + off + 2]),
        })).sort((u, v) => v.len - u.len);
        if (lens[0].len > 10) {
          const forwardRatio = Math.abs(lens[0].vd) / lens[0].len;
          assert.ok(forwardRatio > 0.99, `centurion default barrel must align forward, got forwardRatio=${forwardRatio.toFixed(4)}`);
          foundForwardBarrel = true;
        }
      }
    }
  }
  assert.ok(foundForwardBarrel, 'must inspect centurion default autocannon barrel');

  // 2. Fang rifle stays horizontal (not pitched skyward)
  render({kind:'fang',air:false},{},100,rig);
  const fangBounds = rig.bounds();
  assert.ok(fangBounds.high <= 5.6, `fang rifle must not poke skyward, got high=${fangBounds.high.toFixed(2)}`);
  assert.ok(fangBounds.minD <= -2.1, `fang rifle must extend forward along -D, got minD=${fangBounds.minD.toFixed(2)}`);

  // 3. Phantom Ray resting symmetry and L/R muzzle flash parity (fireIndex 0 = LEFT, 1 = RIGHT)
  render({kind:'phantom_ray',air:true},{},100,rig);
  const prRest = rig.bounds();
  assert.ok(Math.abs(prRest.minX + prRest.maxX) < 0.05, `phantom_ray resting rig must be symmetric, minX=${prRest.minX} maxX=${prRest.maxX}`);
  const hotFlashX = (fireIndex) => {
    render({kind:'phantom_ray',air:true},{fireAge:.02, fireIndex},100,rig);
    const xs = [];
    for (const batch of rig.batches) {
      if (batch.kind !== 'ball') continue;
      for (let i = 0; i < batch.count * 20; i += 20) {
        if (batch.data[i + 16] > 0.5 && batch.data[i + 10] < -4) xs.push(batch.data[i + 9]);
      }
    }
    return xs;
  };
  const leftFlashes = hotFlashX(0);
  const rightFlashes = hotFlashX(1);
  assert.ok(leftFlashes.some((x) => x < -3), `phantom_ray fireIndex=0 must flash LEFT wing, got ${leftFlashes}`);
  assert.ok(rightFlashes.some((x) => x > 3), `phantom_ray fireIndex=1 must flash RIGHT wing, got ${rightFlashes}`);

  // 4. Farseer wheels roll forward (positive pitch around X-axis so top moves toward -D)
  render({kind:'farseer',air:false},{speed:10, walk:.6},100,rig);
  let checkedWheelSpokes = 0;
  for (const batch of rig.batches) {
    if (batch.kind !== 'box') continue;
    for (let i = 0; i < batch.count * 20; i += 20) {
      const a = batch.data;
      if (Math.abs(Math.abs(a[i + 9]) - 7.75) < 0.4 && Math.abs(a[i + 11] - 2.44) < 0.3) {
        // Column 1 (back D axis) has positive H component when rolling forward (+pitch)
        assert.ok(a[i + 5] > 0.1, `farseer wheel spoke must pitch forward (+sin(pitch)), got a[5]=${a[i + 5].toFixed(3)}`);
        checkedWheelSpokes++;
      }
    }
  }
  assert.equal(checkedWheelSpokes, 8, `expected 8 farseer wheel spokes, checked ${checkedWheelSpokes}`);
});
