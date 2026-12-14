"""Render reference views of the installed game's models.

    uv run --with UnityPy --with pillow --with numpy python3 scripts/player/model-views.py [sprite...]

Each sprite in `apps/mechbench/web/public/player/sprites.js` is drawn after one model of the
installed game, seen from straight above. A model is not one mesh: a unit's
prefab is a hierarchy of transforms whose renderers hold its parts, and a
skinned body leaves its weapons and limbs wherever its bind pose puts them
until an animation poses the bones. So this assembles each prefab the way the
game does: it composes every transform from the root, poses the bones with one
sample from a named animator state where available, skins each vertex to
its bones, keeps only the renderers a LOD group shows first, and rasterizes
each triangle with a per-pixel depth buffer and its material's full-resolution
albedo texture.

It writes top, side and oblique PNGs for each sprite in unit type order, and
`models.png` with all of them, into `work/player/models/`.

    uv run --with UnityPy --with pillow python3 scripts/player/model-views.py --dimensions write

measures the battle-ready poses of all catalog units into the 3D player's
`model-sizes.js`. Use `--dimensions check` to compare with a fresh measurement.
These modes need the game and write no reference images.

    uv run --with UnityPy --with pillow --with numpy \
        python3 scripts/player/model-views.py --recording <recording.mcfr> [sprite...]

assembles each unit's model in the poses a recording shows instead: a
recording made with the `unit_pose` channel names the state each unit's
model played tick by tick, and every state a sprite's unit type played is
rendered at its median normalized time, `<sprite>-<state>-top.png` and
`-side.png` with `<sprite>-states.png` beside them. A state is found by its
hash, so two clips of one name in one controller cannot be confused. Nothing it writes
is tracked: the views are the game's art, and the repository keeps the script
that makes them again. `--data` names the game's `Data` directory when it is
not the default Steam install, and `--mechcore` the binary the recording is
read through, `mechcore query`.
"""

import argparse
import json
import math
import struct
import sys
import zlib
from pathlib import Path

import UnityPy
from PIL import Image, ImageDraw
from UnityPy.helpers.MeshHelper import MeshHandler

DATA = Path.home() / (
    "Library/Application Support/Steam/steamapps/common/Mechabellum/"
    "Mechabellum.app/Contents/Resources/Data"
)
OUT = Path(__file__).resolve().parents[2] / "work/player/models"

# Pose by state, not clip name. For example, Arclight has two clips
# named attack. Prefer a deployed pose where the idle state is folded.
# Units without a suitable controller keep their prefab transforms.
POSES = {
    "fortress": ("Attack_idle_2", 0.0),
    "marksman": ("Attack", 0.3),
    "vulcan": ("Battle_Idle", 0.0),
    "melting_point": ("Attack", 0.2),
    "rhino": ("Walk", 0.0),
    "wasp": ("Attack", 0.2),
    "mustang": ("BattleIdle", 0.0),
    "fang": ("AttackGroud", 0.2),
    "crawler": ("Attack", 0.2),
    "stormcaller": ("AttackIdle", 0.0),
    "hacker": ("Attack", 0.2),
    "arclight": ("normalAttack", 0.2),
    "phoenix": ("BattleIdle", 0.0),
    "war_factory": ("Idle", 0.0),
    "wraith": ("RingIdle", 0.0),
    "scorpion": ("Mode0_BattleIdle", 0.0),
    "fire_badger": ("FireBadger_BattleIdle", 0.0),
    "sabertooth": ("TigerTank_BattleIdle", 0.0),
    "typhoon": ("BattleIdle", 0.0),
    "sandworm": ("UpIdle", 0.0),
    "tarantula": ("BattleIdle", 0.0),
    "phantom_ray": ("Idle", 0.0),
    "farseer": ("BattleIdle", 0.0),
    "raiden": ("Thunderbolt_BattleIdle", 0.0),
    "hound": ("Hound_BattleIdle", 0.0),
    "abyss": ("Kraken_BattleIdle", 0.0),
    "void_eye": ("Oculus_BattleIdle", 0.0),
    "vortex": ("BattleIdle", 0.0),
    "centurion": ("Idle", 0.0),
    "larva": ("UpIdle", 0.0),
    "spider_mine": ("BattleIdle", 0.0),
    "mountain": ("BattleIdle", 0.0),
}
# For scale use the resting version of the deployed rig, before its first
# stride or shot. Leave the extended poses used for artwork above untouched.
READY = {
    "marksman": "Idle",
    "melting_point": "Idle",
    "rhino": "Idle",
    "wasp": "BattleIdle",
    "fang": "battleidle",
    "crawler": "BattleIdle",
    "stormcaller": "BattleIdle",
    "hacker": "Idle",
    "arclight": "Idle",
}
SIZES = Path(__file__).resolve().parents[2] / "apps/mechbench/web/public/player/model-sizes.js"
BUILDINGS = {
    "defensive_wall": ("sharedassets0.assets", "Construction_Default_1", None, 0.0),
    "anti_armor_turret": ("sharedassets0.assets", "Construction_Default_2", None, 0.0),
    "rapid_fire_turret": ("sharedassets0.assets", "Construction_Default_3", None, 0.0),
    "energy_tower": ("level1", "Energy_Tower_Blue_Left", None, 0.0),
    "research_center": ("level1", "Research_Center_Blue_Right", None, 0.0),
}

IDENTITY = [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, 1]]


def multiply(a, b):
    return [[sum(a[i][k] * b[k][j] for k in range(4)) for j in range(4)] for i in range(4)]


def compose(position, rotation, scale):
    x, y, z, w = rotation
    r = [
        [1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)],
        [2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)],
        [2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)],
    ]
    return [
        [r[i][0] * scale[0], r[i][1] * scale[1], r[i][2] * scale[2], position[i]]
        for i in range(3)
    ] + [[0, 0, 0, 1]]


def apply(m, v):
    return tuple(m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2] + m[i][3] for i in range(3))


def components(game_object):
    found = []
    for entry in game_object.m_Component:
        pointer = entry.component if hasattr(entry, "component") else entry
        try:
            target = pointer.deref()
        except Exception:
            continue
        found.append((target.type.name, target))
    return found


# ------------------------------------------------------------- animation
def sample_clip(clip, time):
    """Every curve of a Mecanim clip at `time`, by curve index: the streamed
    curves first, then the dense, then the constant, as the bindings count
    them."""
    data = clip.m_MuscleClip.m_Clip.data
    values = {}
    streamed = data.m_StreamedClip
    raw = struct.pack(f"<{len(streamed.data)}I", *streamed.data)
    keys = {}
    offset = 0
    while offset + 8 <= len(raw):
        key_time, count = struct.unpack_from("<fI", raw, offset)
        offset += 8
        for _ in range(count):
            index, *coefficients = struct.unpack_from("<I4f", raw, offset)
            offset += 20
            keys.setdefault(index, []).append((key_time, coefficients))
    for index, frames in keys.items():
        at, (a, b, c, d) = frames[0]
        for key_time, coefficients in frames:
            if key_time <= time:
                at, (a, b, c, d) = key_time, coefficients
        dt = time - at if math.isfinite(at) and time >= at else 0.0
        values[index] = ((a * dt + b) * dt + c) * dt + d
    dense = data.m_DenseClip
    if dense.m_CurveCount:
        frame = 0
        if dense.m_SampleRate and time > dense.m_BeginTime:
            frame = min(dense.m_FrameCount - 1, int((time - dense.m_BeginTime) * dense.m_SampleRate))
        for i in range(dense.m_CurveCount):
            values[streamed.curveCount + i] = dense.m_SampleArray[frame * dense.m_CurveCount + i]
    if data.m_ConstantClip is not None:
        base = streamed.curveCount + dense.m_CurveCount
        for i, value in enumerate(data.m_ConstantClip.data):
            values[base + i] = value
    return values


# Unity's RotationOrder, which an Euler curve's binding names in its
# `customType`: the axes in the order they turn.
ROTATION_ORDERS = ["xyz", "xzy", "yzx", "yxz", "zxy", "zyx"]


def euler_rotation(degrees, order):
    """The quaternion of Euler angles in degrees, the axes turning in
    `order`."""
    q = (0.0, 0.0, 0.0, 1.0)
    for axis in ROTATION_ORDERS[order]:
        i = "xyz".index(axis)
        half = math.radians(degrees[i]) / 2
        turn = [0.0, 0.0, 0.0, math.cos(half)]
        turn[i] = math.sin(half)
        (ax, ay, az, aw), (bx, by, bz, bw) = turn, q
        q = (
            aw * bx + ax * bw + ay * bz - az * by,
            aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw,
            aw * bw - ax * bx - ay * by - az * bz,
        )
    return q


def transform_pose(clip, time):
    """{path hash: {attribute: values}} for the clip's transform curves:
    1 position, 2 rotation, 3 scale. A clip may key a rotation as Euler
    angles instead (attribute 4), as the Rhino's attacks do; those are turned
    into the rotation they give, in the order their binding names: the
    Rhino's turn x first, not z as Unity's default."""
    values = sample_clip(clip, time)
    pose = {}
    index = 0
    for binding in clip.m_ClipBindingConstant.genericBindings:
        transform = (getattr(binding, "typeID", None) or getattr(binding, "classID", None)) == 4
        width = {1: 3, 2: 4, 3: 3, 4: 3}.get(binding.attribute, 1) if transform else 1
        if transform and binding.attribute in (1, 2, 3, 4):
            sample = tuple(values.get(index + k) for k in range(width))
            if None not in sample:
                if binding.attribute == 4:
                    pose.setdefault(binding.path, {}).setdefault(2, euler_rotation(sample, binding.customType))
                else:
                    pose.setdefault(binding.path, {})[binding.attribute] = sample
        index += width
    return pose


# -------------------------------------------------------------- assembly
def find_roots(env, names):
    """Scan the asset once for the requested prefabs and scene nodes."""
    roots = {}
    for obj in env.objects:
        if obj.type.name != "Transform":
            continue
        transform = obj.read()
        try:
            name = transform.m_GameObject.deref().read().m_Name
            if name not in names:
                continue
        except Exception:
            continue
        # a prefab's root, or the fullest node of that name in a scene
        if name not in roots or len(transform.m_Children) > len(roots[name].m_Children):
            roots[name] = transform
    return roots


def find_root(env, name):
    return find_roots(env, {name}).get(name)


def states(root):
    """The animator a prefab's pose is driven by, and its controller's states
    on the base layer: (name, clip, default) in declaration order."""
    stack = [root]
    while stack:
        transform = stack.pop()
        for kind, component in components(transform.m_GameObject.deref().read()):
            if kind != "Animator" or not component.read().m_Controller.path_id:
                continue
            controller = component.read().m_Controller.deref().read()
            names = dict(controller.m_TOS)
            clips = controller.m_AnimationClips
            base = controller.m_Controller.m_StateMachineArray[0].data
            found = []
            for index, state in enumerate(base.m_StateConstantArray):
                state = state.data
                leaves = [
                    node.data.m_ClipID
                    for tree in state.m_BlendTreeConstantArray
                    for node in tree.data.m_NodeArray
                    if node.data.m_ClipID != 0xFFFFFFFF
                ]
                clip = clips[leaves[0]].deref().read() if leaves else None
                found.append((names.get(state.m_NameID, str(state.m_NameID)), clip, index == base.m_DefaultState))
            return transform, found
        stack.extend(child.deref().read() for child in transform.m_Children)
    return None, []


def posed_transforms(animator, clip, time):
    """Transform path id -> its animated (position, rotation, scale)."""
    curves = transform_pose(clip, time)
    posed = {}

    def walk(transform, path):
        if path is not None:
            hit = curves.get(zlib.crc32(path.encode()) & 0xFFFFFFFF)
            if hit:
                posed[transform.object_reader.path_id] = hit
        for pointer in transform.m_Children:
            child = pointer.deref().read()
            name = child.m_GameObject.deref().read().m_Name
            walk(child, name if path is None else f"{path}/{name}")

    walk(animator, None)
    return posed


def local_matrix(transform, posed):
    p, q, s = transform.m_LocalPosition, transform.m_LocalRotation, transform.m_LocalScale
    position, rotation, scale = (p.x, p.y, p.z), (q.x, q.y, q.z, q.w), (s.x, s.y, s.z)
    override = posed.get(transform.object_reader.path_id, {})
    if 1 in override:
        position = override[1]
    if 2 in override:
        length = math.sqrt(sum(c * c for c in override[2])) or 1
        rotation = tuple(c / length for c in override[2])
    if 3 in override:
        scale = override[3]
    return compose(position, rotation, scale)


def albedo(material_pointer, cache):
    if material_pointer is None or not material_pointer.path_id:
        return None, (150, 150, 150)
    if material_pointer.path_id in cache:
        return cache[material_pointer.path_id]
    image, colour = None, (150, 150, 150)
    try:
        material = material_pointer.deref().read()
        for name, texture in material.m_SavedProperties.m_TexEnvs:
            if name in ("_MainTex", "_BaseMap", "_BaseColorMap", "_Albedo") and texture.m_Texture.path_id:
                image = texture.m_Texture.deref().read().image.convert("RGB")
                break
        for name, c in material.m_SavedProperties.m_Colors:
            if name in ("_Color", "_BaseColor"):
                colour = (int(c.r * 255), int(c.g * 255), int(c.b * 255))
    except Exception:
        pass
    cache[material_pointer.path_id] = (image, colour)
    return image, colour


def _iter_submeshes(root, posed, with_albedo=True):
    """Yield (points, uv, faces, albedo_image, fallback_colour) for each
    visible submesh at the prefab's first LOD."""
    world, nodes, hidden_lods = {}, [], set()

    def walk(transform, parent, active):
        game_object = transform.m_GameObject.deref().read()
        matrix = multiply(parent, local_matrix(transform, posed))
        active = active and bool(game_object.m_IsActive)
        world[transform.object_reader.path_id] = matrix
        found = components(game_object)
        for kind, component in found:
            if kind == "LODGroup":
                for level, lod in enumerate(component.read().m_LODs):
                    if level:
                        hidden_lods.update(r.renderer.path_id for r in lod.renderers if r.renderer.path_id)
        nodes.append((transform.object_reader.path_id, found, active))
        for child in transform.m_Children:
            walk(child.deref().read(), matrix, active)

    walk(root, IDENTITY, True)
    cache = {}
    for node, found, active in nodes:
        if not active:
            continue
        kinds = dict(found)
        if "SkinnedMeshRenderer" in kinds:
            renderer_object = kinds["SkinnedMeshRenderer"]
            renderer = renderer_object.read()
            mesh_pointer, bones = renderer.m_Mesh, renderer.m_Bones
        elif "MeshFilter" in kinds and "MeshRenderer" in kinds:
            renderer_object = kinds["MeshRenderer"]
            renderer = renderer_object.read()
            mesh_pointer, bones = kinds["MeshFilter"].read().m_Mesh, None
        else:
            continue
        if not renderer.m_Enabled or renderer_object.path_id in hidden_lods or not mesh_pointer.path_id:
            continue
        try:
            mesh = mesh_pointer.deref().read()
        except Exception:
            continue  # a built-in mesh of the engine's own resources
        handler = MeshHandler(mesh)
        handler.process()
        vertices, uv = handler.m_Vertices, handler.m_UV0
        if not vertices:
            continue
        if bones and handler.m_BoneIndices and mesh.m_BindPose:
            skin = []
            for i, bone in enumerate(bones):
                b = mesh.m_BindPose[i]
                bind = [[b.e00, b.e01, b.e02, b.e03], [b.e10, b.e11, b.e12, b.e13],
                        [b.e20, b.e21, b.e22, b.e23], [b.e30, b.e31, b.e32, b.e33]]
                skin.append(multiply(world.get(bone.path_id, world[node]), bind))
            points = []
            for i, vertex in enumerate(vertices):
                indices = handler.m_BoneIndices[i]
                # a mesh skinned rigidly to one bone stores no weights
                weights = handler.m_BoneWeights[i] if handler.m_BoneWeights else (1.0,) + (0.0,) * (len(indices) - 1)
                total, acc = 0.0, [0.0, 0.0, 0.0]
                for weight, bone in zip(weights, indices):
                    if weight > 0:
                        p = apply(skin[bone], vertex)
                        acc = [acc[k] + weight * p[k] for k in range(3)]
                        total += weight
                points.append(tuple(c / total for c in acc) if total else apply(world[node], vertex))
        else:
            points = [apply(world[node], vertex) for vertex in vertices]
        materials = renderer.m_Materials
        for submesh, faces in enumerate(handler.get_triangles()):
            tris = [face for face in faces if len(face) == 3]
            if not tris:
                continue
            if with_albedo:
                material = materials[min(submesh, len(materials) - 1)] if materials else None
                image, colour = albedo(material, cache)
            else:
                image, colour = None, (150, 150, 150)
            yield points, uv, tris, image, colour


def assemble_meshes(root, posed):
    """Every visible submesh at the prefab's first LOD, posed, with UVs and
    full-resolution albedo textures for Z-buffered rendering."""
    return list(_iter_submeshes(root, posed, with_albedo=True))


def assemble(root, posed):
    """Every triangle the prefab shows at its first LOD, posed, with a colour."""
    triangles = []
    for points, uv, faces, image, colour in _iter_submeshes(root, posed, with_albedo=True):
        w, h = image.size if image is not None else (0, 0)
        for face in faces:
            shade = colour
            if image is not None and uv:
                u = (sum(uv[i][0] for i in face) / 3) % 1.0
                v = (sum(uv[i][1] for i in face) / 3) % 1.0
                shade = image.getpixel((min(w - 1, int(u * w)), min(h - 1, int((1 - v) * h))))
            triangles.append((points[face[0]], points[face[1]], points[face[2]], shade))
    return triangles


# --------------------------------------------------------------- drawing
def _normalize_batches(scene):
    """Accept either `assemble_meshes` batches or legacy flat `(a, b, c, rgb)`
    triangles and return `(points_array, uv_array_or_None, faces_array,
    tex_array_or_None, face_colours_or_None)` batches."""
    import numpy as np

    if not scene:
        return []
    if len(scene[0]) == 5:
        tex_cache = {}
        batches = []
        for points, uv, faces, image, colour in scene:
            pts = np.asarray(points, dtype=np.float32)
            tri = np.asarray(faces, dtype=np.int32)
            uv_arr = np.asarray(uv, dtype=np.float32) if (image is not None and uv) else None
            tex_arr = None
            if uv_arr is not None:
                key = id(image)
                if key not in tex_cache:
                    tex_cache[key] = np.asarray(image, dtype=np.float32)
                tex_arr = tex_cache[key]
            col = np.asarray(colour, dtype=np.float32)
            batches.append((pts, uv_arr, tri, tex_arr, col))
        return batches
    # Legacy flat triangle list: [(a, b, c, colour), ...]
    n = len(scene)
    pts = np.empty((n * 3, 3), dtype=np.float32)
    cols = np.empty((n, 3), dtype=np.float32)
    for i, (a, b, c, colour) in enumerate(scene):
        pts[i * 3] = a
        pts[i * 3 + 1] = b
        pts[i * 3 + 2] = c
        cols[i] = colour
    tri = np.arange(n * 3, dtype=np.int32).reshape(n, 3)
    return [(pts, None, tri, None, cols)]


def render(scene, project, depth, light, size=640):
    """Orthographic software rasterizer with per-pixel Z-buffer and
    full-resolution UV interpolation."""
    try:
        import numpy as np
    except ModuleNotFoundError as exc:
        raise SystemExit(
            "rendering requires numpy; run with `uv run --with UnityPy --with pillow --with numpy`"
        ) from exc

    batches = _normalize_batches(scene)
    projected = []
    umin, umax = math.inf, -math.inf
    vmin, vmax = math.inf, -math.inf
    for pts, uv_arr, tri, tex_arr, col in batches:
        # Project each unique vertex once; callables are linear in (x, y, z),
        # so evaluate via basis vectors when affine, falling back per-vertex.
        o = project((0.0, 0.0, 0.0))
        ex = project((1.0, 0.0, 0.0))
        ey = project((0.0, 1.0, 0.0))
        ez = project((0.0, 0.0, 1.0))
        do = depth((0.0, 0.0, 0.0))
        dex = depth((1.0, 0.0, 0.0)) - do
        dey = depth((0.0, 1.0, 0.0)) - do
        dez = depth((0.0, 0.0, 1.0)) - do
        pu = pts[:, 0] * (ex[0] - o[0]) + pts[:, 1] * (ey[0] - o[0]) + pts[:, 2] * (ez[0] - o[0]) + o[0]
        pv = pts[:, 0] * (ex[1] - o[1]) + pts[:, 1] * (ey[1] - o[1]) + pts[:, 2] * (ez[1] - o[1]) + o[1]
        pd = pts[:, 0] * dex + pts[:, 1] * dey + pts[:, 2] * dez + do
        used = np.unique(tri)
        umin = min(umin, float(pu[used].min()))
        umax = max(umax, float(pu[used].max()))
        vmin = min(vmin, float(pv[used].min()))
        vmax = max(vmax, float(pv[used].max()))
        projected.append((pts, pu, pv, pd, uv_arr, tri, tex_arr, col))

    span = max(umax - umin, vmax - vmin) or 1.0
    scale = size * 0.92 / span
    cu, cv = (umax + umin) / 2.0, (vmax + vmin) / 2.0

    canvas = np.full((size, size, 3), (24, 28, 34), dtype=np.uint8)
    zbuf = np.full((size, size), -math.inf, dtype=np.float32)
    lvec = np.asarray(light, dtype=np.float32)

    for pts, pu, pv, pd, uv_arr, tri, tex_arr, col in projected:
        sx = size / 2.0 + (pu - cu) * scale
        sy = size / 2.0 - (pv - cv) * scale
        f0, f1, f2 = tri[:, 0], tri[:, 1], tri[:, 2]
        p0, p1, p2 = pts[f0], pts[f1], pts[f2]
        normals = np.cross(p1 - p0, p2 - p0)
        nlen = np.linalg.norm(normals, axis=1)
        nlen[nlen == 0.0] = 1.0
        lits = (0.45 + 0.75 * np.abs(normals @ lvec) / nlen) * 1.25

        x0, y0, z0 = sx[f0], sy[f0], pd[f0]
        x1, y1, z1 = sx[f1], sy[f1], pd[f1]
        x2, y2, z2 = sx[f2], sy[f2], pd[f2]
        areas = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0)

        minxs = np.maximum(0, np.floor(np.minimum(np.minimum(x0, x1), x2)).astype(np.int32))
        maxxs = np.minimum(size - 1, np.ceil(np.maximum(np.maximum(x0, x1), x2)).astype(np.int32))
        minys = np.maximum(0, np.floor(np.minimum(np.minimum(y0, y1), y2)).astype(np.int32))
        maxys = np.minimum(size - 1, np.ceil(np.maximum(np.maximum(y0, y1), y2)).astype(np.int32))
        valid = (np.abs(areas) >= 1e-4) & (minxs <= maxxs) & (minys <= maxys)

        per_face_col = col.ndim == 2
        if tex_arr is not None:
            th, tw = tex_arr.shape[:2]

        # Fast path for 1x1-pixel triangles (dominant on dense meshes)
        single = valid & (minxs == maxxs) & (minys == maxys)
        if np.any(single):
            s_idx = np.nonzero(single)[0]
            px = minxs[s_idx].astype(np.float32) + 0.5
            py = minys[s_idx].astype(np.float32) + 0.5
            inv = 1.0 / areas[s_idx]
            w0 = ((x1[s_idx] - px) * (y2[s_idx] - py) - (x2[s_idx] - px) * (y1[s_idx] - py)) * inv
            w1 = ((x2[s_idx] - px) * (y0[s_idx] - py) - (x0[s_idx] - px) * (y2[s_idx] - py)) * inv
            w2 = 1.0 - w0 - w1
            inside = (w0 >= -1e-4) & (w1 >= -1e-4) & (w2 >= -1e-4)
            if np.any(inside):
                s_idx = s_idx[inside]
                w0, w1, w2 = w0[inside], w1[inside], w2[inside]
                zs = w0 * z0[s_idx] + w1 * z1[s_idx] + w2 * z2[s_idx]
                ixs, iys = minxs[s_idx], minys[s_idx]
                # Sort back-to-front so overlapping single-pixel triangles write farthest first
                order = np.argsort(zs)
                s_idx, zs, ixs, iys = s_idx[order], zs[order], ixs[order], iys[order]
                w0, w1, w2 = w0[order], w1[order], w2[order]
                if tex_arr is not None:
                    u0, v0 = uv_arr[f0[s_idx], 0], uv_arr[f0[s_idx], 1]
                    u1, v1 = uv_arr[f1[s_idx], 0], uv_arr[f1[s_idx], 1]
                    u2, v2 = uv_arr[f2[s_idx], 0], uv_arr[f2[s_idx], 1]
                    tx = np.clip((((w0 * u0 + w1 * u1 + w2 * u2) % 1.0) * tw).astype(np.int32), 0, tw - 1)
                    ty = np.clip(((1.0 - ((w0 * v0 + w1 * v1 + w2 * v2) % 1.0)) * th).astype(np.int32), 0, th - 1)
                    rgb = np.clip(tex_arr[ty, tx] * lits[s_idx, None], 0.0, 255.0).astype(np.uint8)
                else:
                    base = col[s_idx] if per_face_col else col
                    rgb = np.clip(base * lits[s_idx, None], 0.0, 255.0).astype(np.uint8)
                for k in range(len(s_idx)):
                    ix, iy, zv = int(ixs[k]), int(iys[k]), float(zs[k])
                    if zv > zbuf[iy, ix]:
                        zbuf[iy, ix] = zv
                        canvas[iy, ix] = rgb[k]

        # Standard bbox rasterization for multi-pixel triangles
        multi_idx = np.nonzero(valid & ~single)[0]
        for i in multi_idx:
            ax0, ay0 = float(x0[i]), float(y0[i])
            ax1, ay1 = float(x1[i]), float(y1[i])
            ax2, ay2 = float(x2[i]), float(y2[i])
            minx, maxx = int(minxs[i]), int(maxxs[i])
            miny, maxy = int(minys[i]), int(maxys[i])
            xs = np.arange(minx, maxx + 1, dtype=np.float32) + 0.5
            ys = np.arange(miny, maxy + 1, dtype=np.float32) + 0.5
            inv = 1.0 / float(areas[i])
            w0 = ((ax1 - xs)[None, :] * (ay2 - ys)[:, None] - (ax2 - xs)[None, :] * (ay1 - ys)[:, None]) * inv
            w1 = ((ax2 - xs)[None, :] * (ay0 - ys)[:, None] - (ax0 - xs)[None, :] * (ay2 - ys)[:, None]) * inv
            w2 = 1.0 - w0 - w1
            mask = (w0 >= -1e-4) & (w1 >= -1e-4) & (w2 >= -1e-4)
            if not mask.any():
                continue
            z = w0 * float(z0[i]) + w1 * float(z1[i]) + w2 * float(z2[i])
            sub_z = zbuf[miny : maxy + 1, minx : maxx + 1]
            hit = mask & (z > sub_z)
            if not hit.any():
                continue
            sub_z[hit] = z[hit]
            lit = float(lits[i])
            if tex_arr is not None:
                ua, ub, uc = uv_arr[f0[i]], uv_arr[f1[i]], uv_arr[f2[i]]
                tu = (w0[hit] * ua[0] + w1[hit] * ub[0] + w2[hit] * uc[0]) % 1.0
                tv = (w0[hit] * ua[1] + w1[hit] * ub[1] + w2[hit] * uc[1]) % 1.0
                tx = np.clip((tu * tw).astype(np.int32), 0, tw - 1)
                ty = np.clip(((1.0 - tv) * th).astype(np.int32), 0, th - 1)
                rgb = np.clip(tex_arr[ty, tx] * lit, 0.0, 255.0).astype(np.uint8)
            else:
                base = col[i] if per_face_col else col
                rgb = np.clip(base * lit, 0.0, 255.0).astype(np.uint8)
            canvas[miny : maxy + 1, minx : maxx + 1][hit] = rgb

    image = Image.fromarray(canvas, mode="RGB")
    draw = ImageDraw.Draw(image)
    # one metre, for scale
    draw.line([(10, size - 10), (10 + scale, size - 10)], fill=(255, 255, 0), width=3)
    return image


def catalog_units():
    root = Path(__file__).resolve().parents[2]
    if str(root / "scripts") not in sys.path:
        sys.path.insert(0, str(root / "scripts"))
    import build_data
    return build_data.load_catalog()["units"]


def unit_names():
    """Unit type id to the canonical name in catalogs/."""
    return {int(spec["id"]): name for name, spec in catalog_units().items()}


def recorded_states(path, mechcore):
    """{sprite: {(layer name, state hash): [normalized time within a cycle]}}
    for every base-layer pose a recording holds."""
    import subprocess

    def read(sql):
        answer = subprocess.run(
            [str(mechcore), "query", str(path), "--sql", sql],
            check=True,
            capture_output=True,
            text=True,
        )
        result = json.loads(answer.stdout)
        return [dict(zip(result["columns"], row)) for row in result["rows"]]

    if not read("SELECT name FROM sqlite_master WHERE name = 'instrument_unit_pose'"):
        sys.exit(f"{path} holds no unit_pose channel")
    names = unit_names()
    kind = {
        row["unit_id"]: names.get(row["unit_type_id"])
        for row in read("SELECT DISTINCT unit_id, unit_type_id FROM units")
    }
    played = {}
    for pose in read(
        "SELECT unit__id, layer_name, state, normalized_time FROM instrument_unit_pose "
        "WHERE layer = 0 ORDER BY row"
    ):
        time = pose["normalized_time"]
        played.setdefault(kind[pose["unit__id"]], {}).setdefault(
            (pose["layer_name"], pose["state"]), []
        ).append(time - int(time))
    return played


def unity_hash(text):
    """`Animator.StringToHash`: a CRC-32, read as a signed integer."""
    value = zlib.crc32(text.encode())
    return value - (1 << 32) if value >= 1 << 31 else value


def render_states(out, sprite, root, animator, found, played):
    """Renders a model in each state its unit type played, at the state's
    median normalized time."""
    if not played:
        print(f"{sprite}: the recording shows none of its states", file=sys.stderr)
        return
    # The controller's own table of the paths it hashed: a state's full
    # path runs through any sub-state machine it sits in.
    paths = {}
    for kind, component in components(animator.m_GameObject.deref().read()):
        if kind == "Animator":
            table = component.read().m_Controller.deref().read().m_TOS
            paths = {unity_hash(path): path for _, path in table}
    cells = []
    for (layer, state_hash), times in sorted(played.items(), key=lambda item: -len(item[1])):
        short = paths.get(state_hash, "").rsplit(".", 1)[-1]
        state = next(((name, clip) for name, clip, _ in found if name == short), None)
        if state is None or state[1] is None:
            print(f"{sprite}: state {state_hash} of {layer} names no state with a clip", file=sys.stderr)
            continue
        name, clip = state
        median = sorted(times)[len(times) // 2]
        meshes = assemble_meshes(root, posed_transforms(animator, clip, median * clip.m_MuscleClip.m_StopTime))
        top = render(meshes, lambda p: (p[0], p[2]), lambda p: p[1], (0.3, 0.9, 0.3))
        side = render(meshes, lambda p: (p[2], p[1]), lambda p: p[0], (0.8, 0.5, 0.2))
        top.save(out / f"{sprite}-{name}-top.png")
        side.save(out / f"{sprite}-{name}-side.png")
        print(f"{sprite}: {name} ({clip.m_Name}), {len(times)} ticks, at {median:.2f}")
        cells.append((f"{name} {len(times)} ticks", top, side))
    if cells:
        cell = 256
        sheet = Image.new("RGB", (cell * len(cells), cell * 2 + 18), (0, 0, 0))
        draw = ImageDraw.Draw(sheet)
        for i, (label, top, side) in enumerate(cells):
            sheet.paste(top.resize((cell, cell)), (i * cell, 18))
            sheet.paste(side.resize((cell, cell)), (i * cell, cell + 18))
            draw.text((i * cell + 4, 3), label, fill=(255, 255, 0))
        sheet.save(out / f"{sprite}-states.png")


def dimensions(data, models, mode):
    """Measure the assembled, skinned vertices, including prefab transforms."""
    units = catalog_units()
    env = UnityPy.load(str(data / "sharedassets0.assets"))
    roots = find_roots(env, {spec[1] for spec in models.values()})
    lines = [
        "// Generated by scripts/player/model-views.py --dimensions write.",
        "// Width, depth and height in metres at rest. Ground height starts at the deck.",
        "const MODEL_SIZES_3D = {",
    ]
    for kind, (_, prefab, state, _) in models.items():
        root = roots[prefab]
        state = READY.get(kind, state)
        posed = {}
        if state:
            animator, found = states(root)
            clip = next((clip for name, clip, _ in found if name == state), None)
            if not clip:
                sys.exit(f"{kind}: missing reference state {state}")
            posed = posed_transforms(animator, clip, 0)
        meshes = list(_iter_submeshes(root, posed, with_albedo=False))
        if not meshes:
            sys.exit(f"{kind}: no visible mesh in {prefab}")
        xs, ys, zs = zip(*(points[i] for points, _, faces, _, _ in meshes for face in faces for i in face))
        # Flying units rotate about their flight altitude. A burrower's
        # hidden tail below the deck contributes nothing to visible height.
        air = units[kind]["domain"] == "air"
        bottom = min(ys) if air else 0
        size = max(xs) - min(xs), max(zs) - min(zs), max(ys) - bottom
        if not all(math.isfinite(value) and value > 0 for value in size):
            sys.exit(f"{kind}: invalid dimensions {size}")
        fields = ", ".join(f"{key}: {v:.2f}" for key, v in zip(("width", "depth", "height"), size))
        lines.append(f"  {kind}: {{{fields}{', air: true' if air else ''}}},")
    text = "\n".join([*lines, "};", ""])
    if mode == "write":
        SIZES.write_text(text)
    elif SIZES.read_text() != text:
        sys.exit(f"{SIZES} differs from the installed models")
    print(f"{len(models)} units measured, {SIZES}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("sprites", nargs="*", help="sprites to render; all when none is named")
    parser.add_argument("--data", type=Path, default=DATA, help="the game's Data directory")
    parser.add_argument("--out", type=Path, default=OUT)
    parser.add_argument("--dimensions", choices=("write", "check"), help="measure every 3D unit in metres")
    parser.add_argument("--recording", type=Path, help="a recording with the unit_pose channel")
    parser.add_argument(
        "--mechcore",
        type=Path,
        default=Path(__file__).resolve().parents[2] / "target/release/mechcore",
        help="the binary the recording is read through",
    )
    arguments = parser.parse_args()
    # Mountain's prefab number differs from its type, as in extract-units.py.
    models = {
        name: ("sharedassets0.assets", f"Mech_Default_{51 if name == 'mountain' else uid}_1",
               *POSES.get(name, (None, 0.0)))
        for uid, name in sorted(unit_names().items())
    }
    if arguments.dimensions:
        if arguments.sprites or arguments.recording:
            parser.error("--dimensions requires the full catalog and no recording")
        dimensions(arguments.data, models, arguments.dimensions)
        return
    models.update(BUILDINGS)
    wanted = arguments.sprites or list(models)
    unknown = [name for name in wanted if name not in models]
    if unknown:
        sys.exit(f"no model for {', '.join(unknown)}; known: {', '.join(models)}")
    arguments.out.mkdir(parents=True, exist_ok=True)
    played = recorded_states(arguments.recording, arguments.mechcore) if arguments.recording else None
    roots, views = {}, []
    for sprite in wanted:
        asset, prefab, state_name, time = models[sprite]
        if asset not in roots:
            names = {models[name][1] for name in wanted if models[name][0] == asset}
            env = UnityPy.load(str(arguments.data / asset))
            roots[asset] = find_roots(env, names)
        root = roots[asset].get(prefab)
        if root is None:
            print(f"{sprite}: {prefab} is not in {asset}", file=sys.stderr)
            continue
        posed = {}
        animator, found = states(root)
        if found:
            listed = ", ".join(f"{name}{'*' if default else ''}={clip.m_Name if clip else '-'}" for name, clip, default in found)
            print(f"{sprite}: states {listed}")
        if state_name:
            clip = next((clip for name, clip, _ in found if name == state_name), None)
            if clip is None:
                print(f"{sprite}: {prefab} has no state {state_name} with a clip; drawing its rest pose", file=sys.stderr)
            else:
                posed = posed_transforms(animator, clip, time)
        if played is not None:
            render_states(arguments.out, sprite, root, animator, found, played.get(sprite, {}))
            continue
        meshes = assemble_meshes(root, posed)
        if not meshes:
            print(f"{sprite}: {prefab} shows no mesh", file=sys.stderr)
            continue
        # Unity is y-up with +z forward: from above, x right and z up the page
        top = render(meshes, lambda p: (p[0], p[2]), lambda p: p[1], (0.3, 0.9, 0.3))
        side = render(meshes, lambda p: (p[2], p[1]), lambda p: p[0], (0.8, 0.5, 0.2))
        top.save(arguments.out / f"{sprite}-top.png")
        side.save(arguments.out / f"{sprite}-side.png")
        # Same camera as preview-3d.mjs with the model facing the viewer.
        yaw = -0.63 if sprite == "fang" else 0.63
        c, s = math.cos(yaw), math.sin(yaw)
        rise, lift = math.sin(0.54), math.cos(0.54)
        oblique = render(
            meshes,
            lambda p: (-c * p[0] + s * p[2], lift * p[1] - rise * (s * p[0] + c * p[2])),
            lambda p: lift * (s * p[0] + c * p[2]) + rise * p[1],
            (0.3, 0.9, 0.3),
        )
        oblique.save(arguments.out / f"{sprite}-oblique.png")
        tri_count = sum(len(faces) for _, _, faces, _, _ in meshes)
        xs = [points[i][0] for points, _, faces, _, _ in meshes for face in faces for i in face]
        zs = [points[i][2] for points, _, faces, _, _ in meshes for face in faces for i in face]
        print(f"{sprite}: {tri_count} triangles, {max(xs) - min(xs):.1f} m wide, {max(zs) - min(zs):.1f} m long")
        views.append((sprite, top, side, oblique))
    if views:
        cell, columns = 224, min(6, len(views))
        rows = math.ceil(len(views) / columns)
        sheet = Image.new("RGB", (cell * columns, (cell * 3 + 18) * rows), (0, 0, 0))
        draw = ImageDraw.Draw(sheet)
        for i, (sprite, *images) in enumerate(views):
            x, y = i % columns * cell, i // columns * (cell * 3 + 18)
            draw.text((x + 4, y + 3), sprite, fill=(255, 255, 0))
            for j, image in enumerate(images):
                sheet.paste(image.resize((cell, cell)), (x, y + 18 + j * cell))
        sheet.save(arguments.out / "models.png")
        print(arguments.out / "models.png")


if __name__ == "__main__":
    main()
