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

const rig = new Scene3D.Rig();
function render(object, state, pixels) {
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
  assert.deepEqual(Object.keys(MODEL_SIZES_3D), registeredModels.map(([,m]) => m.kind));
  for (const [id, model] of registeredModels) {
    const size = MODEL_SIZES_3D[model.kind];
    const air = Boolean(size.air);
    render({kind:model.kind,unit_type:id,air},{},100);
    const b = rig.bounds();
    const measured = [b.maxX-b.minX,b.maxD-b.minD,b.high-(air ? b.low : 0)];
    for (const [i,expected] of [size.width,size.depth,size.height].entries()) {
      assert.ok(Math.abs(measured[i]-expected)<.0001,model.kind+' axis '+i);
    }
  }
});

test('every reference unit and registered model fits asymmetric margins with both meshes and either footprint orientation', () => {
  const fitCases = [
    ...referenceUnits.map(([kind, u]) => ({
      kind,
      object: {kind, unit_type: u.id, radius: u.collision_radius, air: u.domain === 'air'},
      width: u.formation.footprint.width,
      depth: u.formation.footprint.depth,
    })),
    ...registeredModels.map(([id, model]) => {
      const size = MODEL_SIZES_3D[model.kind];
      return {
        kind: model.kind,
        object: {kind: model.kind, unit_type: id, air: Boolean(size.air)},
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
    assert.equal(Models3D.resolve({kind, unit_type: u.id}), undefined);
    const object = {kind, unit_type: u.id, radius: u.collision_radius, air: u.domain === 'air'};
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
    const object = {kind, unit_type: id, air};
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
