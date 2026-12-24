// Pre-combat opening (S(0)) visual annotations parsed purely from semantic
// Timeline facts (`data.opening`, `data.rosters`, `data.deployments`).
//
// All visual presentation choices live here rather than in the Timeline schema:
//   1. Newly deployed formations (`origin !== 'legacy'`, not recovered): green dashed frame
//   2. Moved legacy formations (`moved_from != null`, not recovered): yellow dashed frame + origin ghost & arrow
//   3. Upgraded formations (`level_before != null`, not recovered): upgrade pill badge
//   4. Active unit technologies (from `data.rosters`): normal badge for prior-round tech, gold highlight for this-round tech
//   5. Deployment-phase commander skills (`applied_skills`) on formation boxes, and translucent silhouettes for recovered formations & constructions
'use strict';

const OpeningView = (() => {
  const NEW_RGB = '62,230,138';
  const NEW_CORNER = '#7dffb8';
  const MOVE_RGB = '255,210,77';
  const MOVE_CORNER = '#ffe896';
  const RECOVER_RGB = '184,202,224';

  // Hold S(0) markers briefly into combat start so live playback can read them,
  // while keeping S(0) (cursor === 0) crisp at full opacity and deterministic for
  // seeking and SVG export. Recovered ghosts appear strictly on S(0) (cursor === 0).
  const MARKER_HOLD_SEC = 0.45;
  const MARKER_FADE_SEC = 0.85;
  const MOVE_ARROW_FADE_SEC = 0.45;

  // Catalog formation grid metadata used solely for translucent silhouettes of
  // recovered formations (which never enter combat and have no recorded units).
  const SQUAD_GRID = {
    abyss: [1, 70, 70, 70, true, 30],
    arclight: [1, 20, 20, 20, false, 9],
    centurion: [1, 30, 30, 30, false, 11],
    crawler: [24, 50, 20, 6, false, 2],
    fang: [18, 50, 20, 8, false, 2],
    farseer: [1, 30, 30, 30, false, 11],
    fire_badger: [3, 50, 20, 15, false, 6],
    fortress: [1, 40, 40, 40, false, 13],
    hacker: [1, 30, 30, 20, false, 11],
    hound: [5, 40, 20, 13, false, 4],
    larva: [2, 40, 20, 20, false, 5],
    marksman: [1, 20, 20, 20, false, 8],
    melting_point: [1, 40, 40, 40, false, 13],
    mountain: [1, 70, 70, 70, false, 35],
    mustang: [12, 50, 20, 8, false, 3],
    overlord: [1, 50, 50, 50, true, 15],
    phantom_ray: [3, 50, 20, 15, true, 8],
    phoenix: [2, 40, 20, 20, true, 8],
    raiden: [1, 40, 40, 40, true, 13],
    rhino: [1, 30, 30, 30, false, 11],
    sabertooth: [1, 30, 30, 30, false, 11],
    sandworm: [1, 40, 40, 40, false, 13],
    scorpion: [1, 30, 30, 30, false, 12],
    sledgehammer: [5, 50, 20, 10, false, 4],
    steel_ball: [4, 50, 20, 12, false, 6],
    stormcaller: [4, 50, 20, 12, false, 6],
    tarantula: [1, 30, 30, 30, false, 12],
    typhoon: [2, 40, 20, 20, false, 9],
    void_eye: [3, 40, 20, 13, false, 4],
    vortex: [1, 20, 20, 20, false, 9],
    vulcan: [1, 40, 40, 40, false, 13],
    war_factory: [1, 70, 70, 70, false, 34.2],
    wasp: [12, 50, 20, 8, true, 3.5],
    wraith: [1, 30, 30, 30, true, 11],
  };

  const clamp01 = (t) => Math.max(0, Math.min(1, t));
  const rad = (tenths) => (tenths * Math.PI) / 1800;
  const wrap = (tenths) => ((tenths % 3600) + 5400) % 3600 - 1800;
  const metres = (s) => s && {
    x: s.x / 100,
    z: s.z / 100,
    w: s.width / 100,
    d: s.depth / 100,
    facing: s.facing,
    level: s.level,
  };

  function rectPath(c, x, y, w, h) {
    c.moveTo(x, y);
    c.lineTo(x + w, y);
    c.lineTo(x + w, y + h);
    c.lineTo(x, y + h);
    c.closePath();
  }

  function corners(c, x0, y0, x1, y1, len) {
    for (const [x, y, sx, sy] of [[x0, y0, 1, 1], [x1, y0, -1, 1], [x0, y1, 1, -1], [x1, y1, -1, -1]]) {
      c.moveTo(x + sx * len, y);
      c.lineTo(x, y);
      c.lineTo(x, y + sy * len);
    }
  }

  // Computes clean grid offsets for a recovered formation (no combat units).
  function recoveredMembers(f) {
    const s = f.stance;
    const spec = SQUAD_GRID[f.kind];
    const [count, fw, fd, slot, air, radius] = spec || [1, s.w, s.d, Math.min(s.w, s.d), false, 6];
    const baseCols = Math.max(1, Math.floor(fw / Math.max(1, slot)));
    const baseRows = Math.max(1, Math.ceil(count / baseCols));
    const square = Math.abs(fw - fd) < 0.01;
    const rotated = !square && (fw > fd) !== (s.w > s.d);
    const cols = rotated ? baseRows : baseCols;
    const rows = rotated ? baseCols : baseRows;
    const dx = s.w / cols;
    const dz = s.d / rows;
    const alt = air ? 16 : 0;
    const out = [];
    for (let i = 0; i < count; i++) {
      const col = i % cols;
      const row = Math.floor(i / cols);
      const lx = -s.w / 2 + dx * (col + 0.5);
      const lz = s.d / 2 - dz * (row + 0.5);
      out.push({
        m: { id: 100000 + f.i * 64 + i, kind: f.kind, air, radius },
        x: s.x + lx,
        y: alt,
        z: s.z + lz,
        body: s.facing,
        turret: s.facing,
      });
    }
    return out;
  }

  function rosterTechsByKind(data) {
    const map = [new Map(), new Map()];
    const rosters = (data && data.rosters) || [[], []];
    for (let team = 0; team < 2; team++) {
      for (const row of rosters[team] || []) {
        const active = (row.techs || [])
          .filter((t) => t.active)
          .map((t) => ({ key: t.key, unitKind: row.kind, isNew: Boolean(t.activated_this_round) }));
        if (active.length) map[team].set(row.kind, active);
      }
    }
    return map;
  }

  function prepare(data, units = []) {
    const raw = (data && data.opening) || { sides: [{}, {}], formations: [], recovered_constructions: [], new_contraptions: [] };
    const techsByKind = rosterTechsByKind(data);
    const boundsById = new Map();
    const formations = (raw.formations || []).map((f, i) => {
      const stance = metres(f.stance);
      const movedFrom = metres(f.moved_from);
      const recovered = Boolean(f.recovered);
      const isNew = !recovered && f.origin != null && f.origin !== 'legacy';
      const moved = !recovered && Boolean(movedFrom);
      const upgraded = !recovered && f.level_before != null && stance && stance.level > f.level_before;
      const source = f.formation_id ?? null;
      const sourceUnits = source == null || !stance ? [] : units
        .filter((u) => u.from === 0 && u.team === f.team && u.formation === source);
      const members = sourceUnits.map((u) => ({
        dx: u.X[0] - stance.x,
        dz: u.Z[0] - stance.z,
        y: u.Y[0],
        body: u.B[0],
        turret: u.R ? u.R[0] : u.B[0],
        radius: u.radius,
        air: u.air,
        kind: u.kind,
        id: u.id,
      }));
      if (source != null && stance) boundsById.set(source, stance);
      const techs = recovered ? [] : (techsByKind[f.team]?.get(f.kind) || []);
      return {
        i,
        team: f.team,
        placementIndex: f.placement_index,
        source,
        kind: f.kind,
        stance,
        origin: f.origin || 'legacy',
        isNew,
        moved,
        movedFrom,
        upgraded,
        levelBefore: f.level_before ?? null,
        recovered,
        appliedSkills: f.applied_skills || [],
        equipments: f.equipments || [],
        units: sourceUnits,
        members,
        techs,
      };
    });
    const recoveredConstructions = (raw.recovered_constructions || []).map((c, i) => ({
      i,
      team: c.team,
      index: c.index,
      kind: c.kind,
      x: c.x / 100,
      z: c.z / 100,
      w: c.width / 100,
      d: c.depth / 100,
      facing: c.facing ?? (c.team ? 1800 : 0),
      segmentOffsets: (c.segment_offsets || [0]).map((o) => o / 100),
      skillKey: c.skill_key,
    }));
    const newContraptions = (raw.new_contraptions || []).map((c) => ({
      team: c.team,
      index: c.index,
      kind: c.kind,
      x: c.x / 100,
      z: c.z / 100,
    }));
    return {
      sides: raw.sides || [{}, {}],
      formations,
      boundsById,
      recoveredConstructions,
      newContraptions,
      sized3d: false,
    };
  }

  function boundsOf(model, formationId) {
    return (model && model.boundsById && model.boundsById.get(formationId)) || null;
  }

  // Maps tick-1 member offsets onto an earlier stance (used for 3D fit checks on moved/rotated formations).
  function membersAt(f, s) {
    if (!f || !s) return [];
    if (!f.members.length) {
      return f.recovered ? recoveredMembers(f) : [{
        m: { id: f.i, kind: f.kind, air: false, radius: 2 },
        x: s.x, y: 0, z: s.z, body: s.facing, turret: s.facing,
      }];
    }
    const last = f.stance || s;
    const turn = wrap(s.facing - last.facing);
    const a = rad(turn), cos = Math.cos(a), sin = Math.sin(a);
    const quarter = Math.round(turn / 900) % 2 !== 0;
    let w = quarter ? last.d : last.w;
    let d = quarter ? last.w : last.d;
    const square = Math.abs(w - d) < 0.01;
    const crossed = !square && (w > d) !== (s.w > s.d);
    if (crossed) [w, d] = [d, w];
    return f.members.map((m) => {
      let x = m.dx * cos + m.dz * sin;
      let z = -m.dx * sin + m.dz * cos;
      if (crossed) [x, z] = [z, -x];
      x *= w > 0 ? s.w / w : 1;
      z *= d > 0 ? s.d / d : 1;
      return { m, x: s.x + x, y: m.y, z: s.z + z, body: m.body + turn, turret: m.turret + turn };
    });
  }

  function markerAlpha(cursor, tps) {
    if (cursor <= 0) return 1;
    const elapsed = cursor / Math.max(1, tps);
    if (elapsed <= MARKER_HOLD_SEC) return 1;
    const t = clamp01((elapsed - MARKER_HOLD_SEC) / MARKER_FADE_SEC);
    return (1 - t) * (1 - t);
  }

  function moveGhostAlpha(cursor, tps) {
    if (cursor <= 0) return 1;
    const elapsed = cursor / Math.max(1, tps);
    if (elapsed >= MOVE_ARROW_FADE_SEC) return 0;
    const t = clamp01(elapsed / MOVE_ARROW_FADE_SEC);
    return (1 - t) * (1 - t);
  }

  function dashedBox(c, h, s, rgb, alpha, pixel, opts = {}) {
    h.place(0, 0);
    const pad = (opts.pad || 0) * pixel;
    const x0 = s.x - s.w / 2 - pad, x1 = s.x + s.w / 2 + pad;
    const y0 = -(s.z + s.d / 2) - pad, y1 = -(s.z - s.d / 2) + pad;
    const w = x1 - x0, d = y1 - y0;
    c.save();
    c.globalAlpha = alpha;
    if (opts.fill) {
      c.fillStyle = `rgba(${rgb},${opts.fill})`;
      c.fillRect(x0, y0, w, d);
    }
    if (!opts.fillOnly) {
      const dash = opts.dash || [5 * pixel, 3.5 * pixel];
      if (opts.casing) {
        c.strokeStyle = 'rgba(8,10,14,0.62)';
        c.lineWidth = ((opts.width || 1.7) + 1.4) * pixel;
        c.beginPath();
        c.setLineDash?.(dash);
        rectPath(c, x0, y0, w, d);
        c.stroke();
      }
      c.strokeStyle = opts.colour || `rgb(${rgb})`;
      c.lineWidth = (opts.width || 1.7) * pixel;
      c.beginPath();
      c.setLineDash?.(dash);
      rectPath(c, x0, y0, w, d);
      c.stroke();
      c.setLineDash?.([]);
      if (opts.corners) {
        const len = Math.min(w, d) * 0.22;
        if (opts.casing) {
          c.strokeStyle = 'rgba(8,10,14,0.68)';
          c.lineWidth = ((opts.cornerWidth || 2.1) + 1.4) * pixel;
          c.beginPath();
          corners(c, x0, y0, x1, y1, len);
          c.stroke();
        }
        c.strokeStyle = opts.corners;
        c.lineWidth = (opts.cornerWidth || 2.1) * pixel;
        c.beginPath();
        corners(c, x0, y0, x1, y1, len);
        c.stroke();
      }
    }
    c.restore();
  }

  function drawMoveConnector(c, h, from, to, alpha, pixel) {
    const dx = to.x - from.x;
    const dz = to.z - from.z;
    const dist = Math.hypot(dx, dz);
    h.place(0, 0);
    c.save();
    c.globalAlpha = alpha;
    if (dist < 1.5) {
      // In-place rotation cue at box centre.
      const r = Math.min(to.w, to.d) * 0.28;
      c.strokeStyle = 'rgba(8,10,14,0.65)';
      c.lineWidth = 3.0 * pixel;
      c.beginPath();
      c.arc(to.x, -to.z, r, -Math.PI * 0.75, Math.PI * 0.55);
      c.stroke();
      c.strokeStyle = `rgb(${MOVE_RGB})`;
      c.lineWidth = 1.8 * pixel;
      c.beginPath();
      c.arc(to.x, -to.z, r, -Math.PI * 0.75, Math.PI * 0.55);
      c.stroke();
      const tipX = to.x + Math.cos(Math.PI * 0.55) * r;
      const tipY = -to.z + Math.sin(Math.PI * 0.55) * r;
      const head = 4.5 * pixel;
      c.fillStyle = MOVE_CORNER;
      c.beginPath();
      c.moveTo(tipX, tipY);
      c.lineTo(tipX + head, tipY - head * 0.7);
      c.lineTo(tipX + head * 0.4, tipY + head * 0.8);
      c.closePath();
      c.fill();
      c.restore();
      return;
    }
    const ux = dx / dist;
    const uy = -dz / dist;
    // Stop the arrowhead cleanly at the destination box perimeter when origin is outside it.
    const hw = to.w / 2 + 1.5 * pixel;
    const hd = to.d / 2 + 1.5 * pixel;
    const outside = Math.abs(dx) > hw || Math.abs(dz) > hd;
    let tipX = to.x;
    let tipY = -to.z;
    if (outside) {
      const tx = Math.abs(dx) > 1e-6 ? hw / Math.abs(dx) : Infinity;
      const tz = Math.abs(dz) > 1e-6 ? hd / Math.abs(dz) : Infinity;
      const inset = Math.min(tx, tz);
      tipX = to.x - dx * inset;
      tipY = -to.z + dz * inset;
    }
    const span = Math.hypot(tipX - from.x, tipY - (-from.z));
    const headLen = Math.min(10.5 * pixel, Math.max(5 * pixel, span * 0.32));
    const headHalf = headLen * 0.56;
    const shaftEndX = tipX - ux * headLen * 0.75;
    const shaftEndY = tipY - uy * headLen * 0.75;

    c.lineCap = 'round';
    c.setLineDash?.([4.5 * pixel, 3.2 * pixel]);
    c.strokeStyle = 'rgba(8,10,14,0.68)';
    c.lineWidth = 3.2 * pixel;
    c.beginPath();
    c.moveTo(from.x, -from.z);
    c.lineTo(shaftEndX, shaftEndY);
    c.stroke();

    c.strokeStyle = `rgb(${MOVE_RGB})`;
    c.lineWidth = 1.9 * pixel;
    c.beginPath();
    c.moveTo(from.x, -from.z);
    c.lineTo(shaftEndX, shaftEndY);
    c.stroke();
    c.setLineDash?.([]);

    c.beginPath();
    c.moveTo(tipX, tipY);
    c.lineTo(tipX - ux * headLen - uy * headHalf, tipY - uy * headLen + ux * headHalf);
    c.lineTo(tipX - ux * headLen + uy * headHalf, tipY - uy * headLen - ux * headHalf);
    c.closePath();
    c.strokeStyle = 'rgba(8,10,14,0.75)';
    c.lineWidth = 1.4 * pixel;
    c.stroke();
    c.fillStyle = MOVE_CORNER;
    c.fill();

    // Small origin dot.
    c.beginPath();
    c.arc(from.x, -from.z, 2.7 * pixel, 0, Math.PI * 2);
    c.strokeStyle = 'rgba(8,10,14,0.75)';
    c.lineWidth = 1.2 * pixel;
    c.stroke();
    c.fill();
    c.restore();
  }

  // Draws ground-plane tints and origin ghosts underneath units and buildings.
  function drawGround(c, model, cursor, tps, h, enabled = true) {
    if (!model || !enabled) return;
    const alpha = markerAlpha(cursor, tps);
    const ghostMove = moveGhostAlpha(cursor, tps);
    const isS0 = cursor === 0;
    if (alpha <= 0.01 && !isS0) return;
    const pixel = 1 / Math.max(0.3, h.scale);

    // 1. Origin ghost boxes for moved legacy formations.
    if (ghostMove > 0.01) {
      for (const f of model.formations) {
        if (!f.moved || !f.movedFrom || !f.stance) continue;
        dashedBox(c, h, f.movedFrom, MOVE_RGB, 0.48 * ghostMove, pixel, {
          fill: 0.05,
          width: 1.3,
          dash: [4 * pixel, 4 * pixel],
        });
      }
    }

    // 2. Subtle interior fills beneath standing formations.
    if (alpha > 0.01) {
      for (const f of model.formations) {
        if (!f.stance) continue;
        if (f.recovered) {
          if (!isS0) continue;
          dashedBox(c, h, f.stance, RECOVER_RGB, 0.55, pixel, { fill: 0.06, fillOnly: true });
          continue;
        }
        if (f.isNew) {
          dashedBox(c, h, f.stance, NEW_RGB, 0.9 * alpha, pixel, { fill: 0.08, fillOnly: true });
        } else if (f.moved) {
          dashedBox(c, h, f.stance, MOVE_RGB, 0.92 * alpha, pixel, { fill: 0.08, fillOnly: true });
        }
      }
    }

    // 3. Subtle interior fills beneath recovered constructions on S(0).
    if (isS0) {
      for (const rc of model.recoveredConstructions) {
        dashedBox(c, h, { x: rc.x, z: rc.z, w: rc.w, d: rc.d }, RECOVER_RGB, 0.55, pixel, { fill: 0.06, fillOnly: true });
      }
    }
  }

  // Draws crisp dashed frames, corner brackets, and movement arrows above units
  // so packed squads never occlude the operation borders or directional arrows.
  function drawFrames(c, model, cursor, tps, h, enabled = true) {
    if (!model || !enabled) return;
    const alpha = markerAlpha(cursor, tps);
    const ghostMove = moveGhostAlpha(cursor, tps);
    const isS0 = cursor === 0;
    if (alpha <= 0.01 && !isS0) return;
    const pixel = 1 / Math.max(0.3, h.scale);

    // 1. Standing & recovered formation dashed borders.
    if (alpha > 0.01) {
      for (const f of model.formations) {
        if (!f.stance) continue;
        if (f.recovered) {
          if (!isS0) continue;
          dashedBox(c, h, f.stance, RECOVER_RGB, 0.65, pixel, {
            pad: 0.7,
            width: 1.4,
            casing: true,
            dash: [4 * pixel, 3.5 * pixel],
          });
          continue;
        }
        if (f.isNew) {
          dashedBox(c, h, f.stance, NEW_RGB, 0.95 * alpha, pixel, {
            pad: 0.8,
            width: 1.9,
            casing: true,
            corners: NEW_CORNER,
            cornerWidth: 2.3,
          });
        } else if (f.moved) {
          dashedBox(c, h, f.stance, MOVE_RGB, 0.96 * alpha, pixel, {
            pad: 0.8,
            width: 1.9,
            casing: true,
            corners: MOVE_CORNER,
            cornerWidth: 2.3,
          });
        }
      }
    }

    // 2. Recovered construction dashed footprints on S(0).
    if (isS0) {
      for (const rc of model.recoveredConstructions) {
        dashedBox(c, h, { x: rc.x, z: rc.z, w: rc.w, d: rc.d }, RECOVER_RGB, 0.65, pixel, {
          pad: 0.7,
          width: 1.4,
          casing: true,
          dash: [4 * pixel, 3.5 * pixel],
        });
      }
    }

    // 3. Directional move arrows above units so intermediate squads never hide them.
    if (ghostMove > 0.01) {
      for (const f of model.formations) {
        if (!f.moved || !f.movedFrom || !f.stance) continue;
        drawMoveConnector(c, h, f.movedFrom, f.stance, 0.94 * ghostMove, pixel);
      }
    }
  }

  // Draws translucent ghosted models for recovered formations and constructions on S(0).
  function drawGhosts(c, model, cursor, h, air, enabled = true) {
    if (!model || !enabled || cursor > 0) return;
    if (!air && h.building) {
      for (const rc of model.recoveredConstructions) {
        for (const offset of rc.segmentOffsets) {
          h.building(rc, rc.x + offset, rc.z, 0.34);
        }
      }
    }
    if (h.unit) {
      for (const f of model.formations) {
        if (!f.recovered || !f.stance) continue;
        const members = recoveredMembers(f);
        for (const member of members) {
          if (Boolean(member.m.air) !== Boolean(air)) continue;
          h.unit(f, member, f.stance.level, 0.34, { ghost: true });
        }
      }
    }
  }

  // Draws screen-space upgrade badges (and vector deployment-skill medallions in SVG export).
  function drawOverlay(c, model, cursor, tps, h, opts = {}) {
    if (!model || opts.enabled === false) return;
    const alpha = markerAlpha(cursor, tps);
    const isS0 = cursor === 0;
    if (alpha <= 0.01 && !isS0) return;
    const ui = h.ui;

    for (const f of model.formations) {
      if (!f.stance) continue;
      if (f.recovered && !isS0) continue;
      const a = f.recovered ? 0.92 : alpha;
      if (a <= 0.01) continue;

      // Upgrade pill at top-centre of formation box.
      if (f.upgraded) {
        const label = f.stance.level - f.levelBefore > 1
          ? `Lv.${f.levelBefore}\u2192${f.stance.level}`
          : `\u2191 Lv.${f.stance.level}`;
        const ax = h.sx(f.stance.x, f.stance.z + f.stance.d / 2);
        const ay = h.sy(f.stance.z + f.stance.d / 2, f.stance.x) - 11 * ui;
        upgradePill(c, ax, ay, ui, 0.94 * a, label);
      }

      // Vector deployment-skill medallions (for SVG export where DOM WebP badges are absent).
      if (opts.vectorSkills && f.appliedSkills.length) {
        const bx = h.sx(f.stance.x - f.stance.w / 2, f.stance.z + f.stance.d / 2);
        const by = h.sy(f.stance.z + f.stance.d / 2, f.stance.x - f.stance.w / 2);
        f.appliedSkills.forEach((sk, idx) => {
          vectorSkillBadge(c, bx + idx * 20 * ui, by, ui, 0.94 * a, sk.kind);
        });
      }
    }

    if (opts.vectorSkills && isS0) {
      for (const rc of model.recoveredConstructions) {
        const bx = h.sx(rc.x - rc.w / 2, rc.z + rc.d / 2);
        const by = h.sy(rc.z + rc.d / 2, rc.x - rc.w / 2);
        vectorSkillBadge(c, bx, by, ui, 0.92, 'field_recovery');
      }
    }
  }

  function upgradePill(c, x, y, ui, alpha, text) {
    c.save();
    c.translate(x, y);
    c.scale(ui, ui);
    c.globalAlpha = alpha;
    const w = text.length > 6 ? 56 : 44;
    const hgt = 16;
    c.fillStyle = 'rgba(20,16,8,0.92)';
    c.fillRect(-w / 2, -hgt / 2, w, hgt);
    c.strokeStyle = '#ffd24d';
    c.lineWidth = 1.25;
    c.strokeRect(-w / 2, -hgt / 2, w, hgt);
    c.font = '600 10.5px "Mechcore HUD", system-ui, sans-serif';
    c.textAlign = 'center';
    c.textBaseline = 'middle';
    c.fillStyle = '#ffe588';
    c.fillText(text, 0, 0.5);
    c.restore();
  }

  function vectorSkillBadge(c, x, y, ui, alpha, kind) {
    c.save();
    c.translate(x, y);
    c.scale(ui, ui);
    c.globalAlpha = alpha;
    const r = 9;
    c.fillStyle = 'rgba(30,22,10,0.94)';
    c.beginPath();
    c.arc(0, 0, r, 0, Math.PI * 2);
    c.fill();
    c.strokeStyle = '#ffd24d';
    c.lineWidth = 1.4;
    c.stroke();
    c.strokeStyle = '#fff0b3';
    c.lineWidth = 1.4;
    c.lineCap = 'round';
    c.lineJoin = 'round';
    c.beginPath();
    if (kind === 'redeployment') {
      c.moveTo(-4.5, 0); c.lineTo(4.5, 0);
      c.moveTo(2, -2.5); c.lineTo(4.5, 0); c.lineTo(2, 2.5);
      c.moveTo(-2, -2.5); c.lineTo(-4.5, 0); c.lineTo(-2, 2.5);
    } else if (kind === 'intensive_training') {
      c.moveTo(-3.5, 2.5); c.lineTo(0, -1); c.lineTo(3.5, 2.5);
      c.moveTo(-3.5, -0.5); c.lineTo(0, -4); c.lineTo(3.5, -0.5);
    } else {
      // field_recovery
      c.moveTo(-3.5, -3.5); c.lineTo(3.5, 3.5);
      c.moveTo(3.5, -3.5); c.lineTo(-3.5, 3.5);
    }
    c.stroke();
    c.restore();
  }

  // Returns screen-anchored DOM overlay descriptors for live Canvas rendering:
  //   - `techs`: per-formation active technology strips (prior-round vs gold this-round)
  //   - `skills`: per-formation & recovered-construction deployment-skill badges
  function domOverlays(model, cursor, tps, enabled = true) {
    const empty = { techs: [], skills: [] };
    if (!model || !enabled) return empty;
    const alpha = markerAlpha(cursor, tps);
    const isS0 = cursor === 0;
    if (alpha <= 0.01 && !isS0) return empty;
    const techs = [];
    const skills = [];

    for (const f of model.formations) {
      if (!f.stance) continue;
      if (f.recovered && !isS0) continue;
      const a = f.recovered ? 0.94 : alpha;
      if (a <= 0.01) continue;
      if (!f.recovered && f.techs.length) {
        techs.push({
          key: `t:${f.team}:${f.placementIndex}`,
          team: f.team,
          anchor: { x: f.stance.x, z: f.stance.z - f.stance.d / 2 },
          alpha: a,
          items: f.techs,
        });
      }
      if (f.appliedSkills.length) {
        skills.push({
          key: `sf:${f.team}:${f.placementIndex}`,
          team: f.team,
          anchor: { x: f.stance.x - f.stance.w / 2, z: f.stance.z + f.stance.d / 2 },
          alpha: a,
          items: f.appliedSkills,
        });
      }
    }

    if (isS0) {
      for (const rc of model.recoveredConstructions) {
        skills.push({
          key: `sc:${rc.team}:${rc.index}`,
          team: rc.team,
          anchor: { x: rc.x - rc.w / 2, z: rc.z + rc.d / 2 },
          alpha: 0.94,
          items: [{ skill_key: rc.skillKey, kind: 'field_recovery' }],
        });
      }
    }
    return { techs, skills };
  }

  const ACTION_TAGS = {
    choose_reinforce_item: 'REINFORCE',
    buy_unit: 'BUY',
    move_unit: 'MOVE',
    upgrade_unit: 'UPGRADE',
    unlock_unit: 'UNLOCK',
    upgrade_technology: 'TECH',
    active_blueprint: 'BLUEPRINT',
    active_energy_tower_skill: 'TOWER',
    strengthen_tower: 'FORTIFY',
    use_equipment: 'EQUIP',
    release_commander_skill: 'SKILL',
    release_contraption: 'CONTRAPTION',
  };

  function humanizeSlug(slug) {
    if (!slug) return '';
    return String(slug)
      .replaceAll('_', ' ')
      .replace(/\b\w/g, (ch) => ch.toUpperCase());
  }

  function describeAction(entry, names = {}, techs = {}) {
    if (!entry) return null;
    const action = entry.action || entry.type || '';
    const unitKind = entry.unit || '';
    const unitLabel = (unitKind && names[unitKind]) || humanizeSlug(unitKind);
    const keyLabel = (entry.key && names[entry.key]) || humanizeSlug(entry.key);
    let tag = ACTION_TAGS[action] || action.toUpperCase();
    let label = keyLabel || unitLabel || tag;
    if (action === 'buy_unit') {
      if (entry.flank) tag = 'FLANK';
      label = entry.level && entry.level > 1 ? `${unitLabel || label} Lv.${entry.level}` : (unitLabel || label);
    } else if (action === 'move_unit') {
      label = unitLabel || 'Formation';
    } else if (action === 'upgrade_unit') {
      label = entry.level ? `${unitLabel || 'Unit'} Lv.${entry.level}` : (unitLabel || 'Unit');
    } else if (action === 'unlock_unit') {
      label = unitLabel || keyLabel || 'Unit';
    } else if (action === 'upgrade_technology') {
      const techAsset = entry.tech != null
        ? ((unitKind && techs[`${unitKind}:${entry.tech}`]) || techs[entry.tech])
        : null;
      const techName = techAsset?.name || (entry.tech ? humanizeSlug(entry.tech) : '') || keyLabel || 'Tech';
      label = unitLabel ? `${unitLabel} · ${techName}` : techName;
    } else if (action === 'strengthen_tower') {
      label = entry.level ? `${keyLabel || 'Tower'} Lv.${entry.level}` : (keyLabel || 'Tower');
    } else if (action === 'use_equipment') {
      label = unitLabel ? `${keyLabel || 'Equipment'} → ${unitLabel}` : (keyLabel || 'Equipment');
    } else if (action === 'release_commander_skill') {
      label = unitLabel ? `${keyLabel || 'Skill'} · ${unitLabel}` : (keyLabel || 'Skill');
    }
    const spent = Number(entry.spent) || 0;
    const delta = spent > 0 ? `−${spent}` : spent < 0 ? `+${-spent}` : '';
    return { tag, label, delta };
  }

  return {
    NEW_RGB,
    MOVE_RGB,
    RECOVER_RGB,
    metres,
    prepare,
    boundsOf,
    membersAt,
    recoveredMembers,
    markerAlpha,
    moveGhostAlpha,
    describeAction,
    drawGround,
    drawFrames,
    drawGhosts,
    drawOverlay,
    domOverlays,
  };
})();
