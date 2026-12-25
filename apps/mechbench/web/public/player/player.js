// Plays the timeline embedded or streamed into this page.
//
// Combat is drawn from one moment, `tau`, measured in recorded ticks: an
// object's place is read off its tracks between the two ticks around it, and
// every flash, recoil, swing and explosion is a function of how long ago the
// recorded event that causes it happened. Committed commander-skill overlays
// also use the layout and configuration; their forecasts are presentation.
// Nothing accumulates between frames,
// so the page plays at any speed, backwards when scrubbed, and seeks anywhere
// at once.
// The presentation playhead, `cursor`, can continue past the last tick to
// draw settlement flights while the recorded battle stays frozen.

'use strict';

(() => {
  const readEmbeddedJson = (id, fallback) => {
    try {
      const el = document.getElementById(id);
      if (!el || !el.textContent) return fallback;
      const parsed = JSON.parse(el.textContent);
      return parsed && typeof parsed === 'object' ? parsed : fallback;
    } catch {
      return fallback;
    }
  };
  const normalizeRoster = (raw) => ({
    units: raw?.units || {},
    techs: raw?.techs || {},
    images: raw?.images || {},
  });
  const normalizeArsenal = (raw) => ({
    skills: raw?.skills || {},
    equipment: raw?.equipment || {},
    images: raw?.images || {},
  });
  const normalizeTowers = (raw) => ({
    energy: raw?.energy || {},
    blueprints: raw?.blueprints || {},
    names: {
      energy: raw?.names?.energy || {},
      blueprints: raw?.names?.blueprints || {},
    },
    images: raw?.images || {},
  });
  const normalizeOfficers = (raw) => (raw && typeof raw === 'object' ? raw : {});
  const MODEL_SIZES = typeof MODEL_SIZES_3D !== 'undefined' ? MODEL_SIZES_3D : {};
  const has3dRuntime = typeof Scene3D !== 'undefined' && typeof Board3D !== 'undefined' && typeof Models3D !== 'undefined';

  const hostBoot = window.__MECHBENCH_BOOT__ || null;
  const embedded = hostBoot ? hostBoot.embedded : JSON.parse(document.getElementById('timeline').textContent);
  const assetsManifest = hostBoot ? (hostBoot.assetsManifest || null) : readEmbeddedJson('assets-manifest', null);
  const rosterAssets = normalizeRoster(hostBoot ? hostBoot.rosterAssets : readEmbeddedJson('roster-assets', null));
  const arsenalAssets = normalizeArsenal(hostBoot ? hostBoot.arsenalAssets : readEmbeddedJson('arsenal-assets', null));
  const towerAssets = normalizeTowers(hostBoot ? hostBoot.towerAssets : readEmbeddedJson('tower-assets', null));
  const officerAssets = normalizeOfficers(hostBoot ? hostBoot.officerAssets : readEmbeddedJson('officer-assets', null));
  const hostFetchRound = hostBoot && typeof hostBoot.fetchRound === 'function' ? hostBoot.fetchRound : null;
  if (hostBoot && hostBoot.title) document.title = `${hostBoot.title} · mechbench`;
  const isLive = Boolean(embedded && !Array.isArray(embedded) && embedded.live);
  const liveMeta = isLive ? embedded.rounds : null;
  const initialIndex = isLive
    && Number.isInteger(embedded.initialIndex)
    && embedded.initialIndex >= 0
    && embedded.initialIndex < liveMeta.length
    ? embedded.initialIndex
    : 0;
  const rounds = isLive
    ? liveMeta.map((_, i) => (i === initialIndex ? embedded.initial : null))
    : Array.isArray(embedded)
      ? embedded
      : [embedded];
  const isMultiRound = Array.isArray(embedded) || (isLive && rounds.length > 1);
  let roundIndex = initialIndex;
  let desiredRound = initialIndex;
  let resumeAfterLoad = false;
  let data = rounds[initialIndex];
  let TPS = data.ticks_per_second;
  let LAST = data.ticks;
  let settlement = ScoreSettlement.prepare(data);
  let END = LAST + Math.ceil(settlement.duration * TPS);
  const TEAMS = Sprites.TEAMS;
  function humanizeKind(kind) {
    if (!kind) return '';
    return String(kind).replaceAll('_', ' ').replace(/\b\w/g, (c) => c.toUpperCase());
  }
  function displayKindName(kind) {
    return rosterAssets.units[kind]?.name || humanizeKind(kind);
  }
  function badgeCode(label, fallback = '?') {
    const clean = String(label || '').trim();
    if (!clean) return fallback;
    const words = clean.split(/[\s_-]+/).filter(Boolean);
    if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
    return clean.slice(0, 2).toUpperCase();
  }
  function escapeHtml(text) {
    return String(text)
      .replaceAll('&', '&amp;')
      .replaceAll('<', '&lt;')
      .replaceAll('>', '&gt;')
      .replaceAll('"', '&quot;');
  }
  const MOTION = ['idle', 'moving', 'attacking', 'stopped', 'transitioning'];
  // How long a stance takes to change, in ticks, for `builtin:standing` rigs.
  const STANCE_TICKS = 5;
  const DEFAULT_SWING = [0.25, 0.6];
  const DEFAULT_SPIN = { windup: 0.65, length: 1.7 };
  let LONGEST_EFFECT = 3 * TPS;

  // --------------------------------------------------- 5-layer visual registry
  // Minimal inline fallback when optional `visuals.js` is not loaded in a test harness.
  function createFallbackVisualResolver() {
    const defaultSkill = (pathKind) => {
      if (pathKind === 'laser') {
        return { anim: null, vfx: { preset: 'builtin:beam', effectivePreset: 'builtin:beam', params: { style: 'laser', outer: '#3f78ff', inner: '#ffffff', width: 1.8, fade_s: 0.3 } } };
      }
      if (pathKind === 'sweep') {
        return { anim: null, vfx: { preset: 'builtin:sweep_beam', effectivePreset: 'builtin:sweep_beam', params: { outer: '#bc35ff', mid: '#f975ff', inner: '#fff0ff', beam_outer: '#9933ff', beam_mid: '#f975ff', beam_inner: '#ffffff', shield_color: '#74d8ff', fade_s: 0.7 } } };
      }
      if (pathKind === 'control_beam') {
        return { anim: null, vfx: { preset: 'builtin:control_beam', effectivePreset: 'builtin:control_beam', params: { outer: '#3200ff', inner: '#9fb6ff', chain: '#ff00a0', emitter_glow: '#1cfefc', width: 1.2, fade_s: 0.5 } } };
      }
      if (pathKind === 'around') {
        return { anim: { type: 'spin', windup_s: 0.65, duration_s: 1.7 }, vfx: { preset: 'builtin:ring_slash', effectivePreset: 'builtin:ring_slash', params: { color: '#ffc46b', blade_color: '#ffffff', spark_color: '#ffa13a', life: 0.85 } } };
      }
      if (pathKind === 'direct') {
        return { anim: { type: 'melee_swing', windup_s: 0.25, duration_s: 0.6 }, vfx: { preset: 'builtin:melee_arc', effectivePreset: 'builtin:melee_arc', params: { style: 'sparks', color: '#ff9f43', life: 0.3 } } };
      }
      return { anim: null, vfx: { preset: 'builtin:projectile', effectivePreset: 'builtin:projectile', params: { style: 'bolt', color: '#f4f4f4', trail: 8, head: 0.6, width: 0.5 } } };
    };
    return {
      manifest: {},
      registry: null,
      resolveUnitSkill: ({ pathKind = 'projectile', runtime = null }) => ({ ...defaultSkill(pathKind), runtime: runtime || {} }),
      resolveUnitState: () => ({ anim: null, vfx: null, runtime: {} }),
      resolveUnitModel: () => ({ rig: 'builtin:default', effectiveRig: 'builtin:default', scale: 1 }),
      resolveBuilding: (_k, pathKind = 'projectile') => ({ model: { rig: 'builtin:default', effectiveRig: 'builtin:default', scale: 1 }, vfx: defaultSkill(pathKind).vfx }),
      resolveCommanderSkill: () => ({ telegraph: null, vfx: null }),
      resolveShield: () => ({ preset: 'builtin:shield_dome', effectivePreset: 'builtin:shield_dome', params: { color: '#38bdf8', opacity: 0.35 } }),
      resolveTerrain: () => ({ preset: 'builtin:ground_patch', effectivePreset: 'builtin:ground_patch', params: { color: '#1f2937', opacity: 0.55 } }),
      resolveBuff: () => null,
    };
  }

  const visualRegistry = typeof Visuals !== 'undefined' ? Visuals.createRegistry() : null;
  if (visualRegistry) {
    // Register optional host custom VFX presets & rigs referenced by private player manifests.
    // Unregistered `custom:*` presets from third-party packs silently degrade to their mandatory `fallback`.
    visualRegistry.registerCustomRig('custom:mechabellum/burrowing_worm', { underground: true });
    visualRegistry.registerCustomVfx('custom:mechabellum/arc_splash', (x, z, age, seed, radius, y = 0) => {
      arcSplash(x, z, age, seed, radius, y);
    });
    visualRegistry.registerCustomVfx('custom:mechabellum/lance_thrust', (x, z, age, seed, params, heading = null, y = 0) => {
      drawLanceThrust(x, z, age, seed, params, heading, y);
    });
    visualRegistry.registerCustomVfx('custom:mechabellum/sandworm_bite', (x, z, age, seed, params, heading = null, y = 0) => {
      drawSandwormBite(x, z, age, seed, params, heading, y);
    });
    visualRegistry.registerCustomVfx('custom:mechabellum/whirlwind_blades', (x, z, radius, age, seed, params) => {
      whirlwind(x, z, radius, age, seed, params);
    });
    visualRegistry.registerCustomVfx('custom:mechabellum/vulcan_dual_flame', (p, look) => {
      drawDualFlameStream(p, look);
    });
  }
  const visualResolver = visualRegistry
    ? Visuals.createResolver(assetsManifest, visualRegistry)
    : createFallbackVisualResolver();
  const visualsRoot = assetsManifest?.visuals || assetsManifest || null;

  function normalizeProjectileLook(vfx) {
    if (typeof Visuals !== 'undefined') return Visuals.normalizeProjectileLook(vfx);
    const p = vfx?.params || {};
    const color = p.color || p.colour || '#f4f4f4';
    return {
      preset: vfx?.effectivePreset || 'builtin:projectile',
      style: p.style || 'bolt',
      colour: color,
      color,
      core: p.core,
      tail: p.tail,
      sparks: p.sparks || color,
      flame: p.flame || color,
      ring: p.ring || color,
      trail: p.trail ?? 8,
      head: p.head ?? 0.6,
      width: p.width ?? 0.5,
      length: p.length ?? 3.6,
      size: p.size ?? 4,
      smoke: p.smoke ?? 0,
      params: p,
    };
  }

  function normalizeBeamLook(vfx) {
    if (typeof Visuals !== 'undefined') return Visuals.normalizeBeamLook(vfx);
    const p = vfx?.params || {};
    const outer = p.outer || p.color || '#3f78ff';
    return {
      preset: vfx?.effectivePreset || 'builtin:beam',
      style: p.style || 'laser',
      outer,
      inner: p.inner || '#ffffff',
      end: p.end,
      chain: p.chain,
      emitter_glow: p.emitter_glow || '#1cfefc',
      mid: p.mid || '#f975ff',
      beam_outer: p.beam_outer || outer,
      beam_mid: p.beam_mid || '#f975ff',
      beam_inner: p.beam_inner || '#ffffff',
      shield_color: p.shield_color || '#74d8ff',
      width: p.width ?? 1.8,
      life: p.fade_s ?? p.life ?? 0.3,
      params: p,
    };
  }

  let activeTechsByTeamKind = new Map();
  let empImmuneTechsByTeamKind = new Map();
  let equipmentsByFormation = new Map();
  let rigResolutionCache = new Map();

  function activeModifiersAt(u, tick) {
    if (!u || u.what !== 'unit') return null;
    const key = `${u.originalTeam}:${u.kind}`;
    const technologies = isTechDisabledAt(u, tick)
      ? (empImmuneTechsByTeamKind.get(key) || [])
      : (activeTechsByTeamKind.get(key) || []);
    const equipments = (u.formation != null ? equipmentsByFormation.get(u.formation) : null) || [];
    const buffs = [];
    if (u.buffs && u.buffs.length) {
      const k = Math.floor(tick);
      for (const b of u.buffs) {
        if (b.key && k >= b.from && k <= b.to) buffs.push(b.key);
      }
    }
    return { technologies, equipments, buffs };
  }

  function unitRigAt(u, tick) {
    if (!u || u.what !== 'unit') {
      return {
        model: visualResolver.resolveUnitModel(''),
        standing: false,
        underground: false,
        attackMaxDistance: null,
        wakeStep: 0,
        wakeScale: 1,
      };
    }
    const modifiers = activeModifiersAt(u, tick);
    const cacheKey = `${u.kind}|${modifiers.technologies.join(',')}|${modifiers.equipments.join(',')}|${modifiers.buffs.join(',')}`;
    const cached = rigResolutionCache.get(cacheKey);
    if (cached) return cached;
    const model = visualResolver.resolveUnitModel(u.kind, modifiers);
    const burrowState = visualResolver.resolveUnitState({
      unitKey: u.kind,
      machine: 'burrow',
      state: 'underground',
      modifiers,
    });
    const burrowParams = burrowState?.anim?.params || null;
    const isBurrowing = model.effectiveRig === 'custom:mechabellum/burrowing_worm' || Boolean(burrowParams?.underground);
    const resolved = {
      model,
      standing: model.effectiveRig === 'builtin:standing',
      underground: isBurrowing,
      attackMaxDistance: isBurrowing ? (burrowParams?.attackMaxDistance ?? 50) : null,
      wakeStep: isBurrowing ? (burrowParams?.wakeStep ?? 0) : 0,
      wakeScale: isBurrowing ? (burrowParams?.wakeScale ?? model.scale ?? 1) : 1,
    };
    rigResolutionCache.set(cacheKey, resolved);
    return resolved;
  }

  function resolveEntitySkillVisual(by, skillKey, pathKind, tick, runtime = null) {
    if (by?.what === 'building') {
      const bRes = visualResolver.resolveBuilding(by.kind, pathKind || 'projectile');
      return { anim: null, vfx: bRes.vfx, runtime: runtime || {} };
    }
    if (by?.what === 'unit') {
      return visualResolver.resolveUnitSkill({
        unitKey: by.kind,
        skillKey: skillKey || 'main',
        pathKind: pathKind || 'projectile',
        modifiers: activeModifiersAt(by, tick),
        runtime,
      });
    }
    return visualResolver.resolveUnitSkill({
      unitKey: '',
      skillKey: skillKey || 'main',
      pathKind: pathKind || 'projectile',
      runtime,
    });
  }

  function spinTimingFor(u, skillKey, tick) {
    const res = resolveEntitySkillVisual(u, skillKey || 'whirlwind', 'around', tick);
    return {
      windup: res.anim?.windup_s ?? DEFAULT_SPIN.windup,
      length: res.anim?.duration_s ?? DEFAULT_SPIN.length,
      nonInterruptible: res.anim?.params?.non_interruptible ?? true,
    };
  }

  // ------------------------------------------------------------ the tracks
  function decode(steps, n, scale = 1) {
    const out = new Float64Array(n);
    let i = 0;
    let value = 0;
    for (const step of steps) {
      if (typeof step === 'string') {
        const run = Number(step);
        for (let j = 0; j < run && i < n; j++) out[i++] = value * scale;
      } else {
        value += step;
        if (i < n) out[i++] = value * scale;
      }
    }
    while (i < n) out[i++] = value * scale;
    return out;
  }
  // A unit's stance tick by tick, 0 standing to 1 planted, averaged over the
  // ticks a change takes so that it eases from one to the other based on motion.
  function stances(u, sp) {
    let anyStanding = false;
    const planted = new Float64Array(sp.n);
    for (let i = 0; i < sp.n; i++) {
      if (unitRigAt(u, sp.from + i).standing) {
        anyStanding = true;
        planted[i] = sp.Mo[i] === 1 ? 0 : 1;
      } else {
        planted[i] = 1;
      }
    }
    if (!anyStanding) return null;
    const eased = new Float64Array(sp.n);
    let sum = 0;
    for (let i = 0; i < sp.n; i++) {
      sum += planted[i] - (i >= STANCE_TICKS ? planted[i - STANCE_TICKS] : 0);
      eased[i] = sum / Math.min(i + 1, STANCE_TICKS);
    }
    return eased;
  }
  const REF_PREFIX = {
    unit: 'u',
    building: 'b',
    projectile: 'p',
    shield: 's',
    terrain: 't',
    battle_skill: 'k',
  };
  function refKey(r) {
    if (!r) return null;
    if (typeof r === 'string') return r;
    const p = REF_PREFIX[r.kind];
    return p ? `${p}${r.id}` : null;
  }
  function unitSpanAt(u, tau2) {
    for (const sp of u.spans) {
      if (tau2 >= sp.from && tau2 < sp.to + 1) return sp;
    }
    return null;
  }
  function unitSpanNearest(u, t) {
    if (!u.spans.length) return null;
    let best = u.spans[0];
    for (const sp of u.spans) {
      if (t >= sp.from && t <= sp.to) return sp;
      if (sp.from <= t) best = sp;
    }
    return best;
  }
  function teamAt(u, tick) {
    const k = Math.floor(tick);
    for (const ts of u.teams) {
      if (k >= ts.from && k <= ts.to) return ts.team;
    }
    return u.originalTeam;
  }
  function isTechDisabledAt(u, tick) {
    const k = Math.floor(tick);
    for (const td of u.techDisabled) {
      if (k >= td.from && k <= td.to) return true;
    }
    return false;
  }
  function controlProgressAt(u, tick) {
    if (!u.controls.length) return -1;
    const k = Math.floor(tick);
    for (const cs of u.controls) {
      if (k >= cs.from && k <= cs.to) {
        const idx = Math.min(Math.max(k - cs.from, 0), cs.n - 1);
        return cs.progress[idx] || 0;
      }
    }
    return -1;
  }
  function aimAt(u, tick) {
    const k = Math.floor(tick);
    let fallback = null;
    for (const st of u.skillTargets) {
      if (k >= st.from && k <= st.to) {
        if (st.slot === 0) return st.target;
        if (!fallback) fallback = st.target;
      }
    }
    if (fallback) return fallback;
    for (const st of u.skillLockTargets) {
      if (k >= st.from && k <= st.to) {
        if (st.slot === 0) return st.target;
        if (!fallback) fallback = st.target;
      }
    }
    if (fallback) return fallback;
    for (const lt of u.lockTargets) {
      if (k >= lt.from && k <= lt.to) return lt.target;
    }
    return null;
  }
  function placeOfObj(o, t) {
    if (!o) return null;
    if (o.what === 'unit') {
      const sp = unitSpanNearest(o, t);
      if (!sp) return null;
      const clamped = Math.min(Math.max(t, sp.from), sp.to);
      const s = unitAt(o, clamped);
      return s && { x: s.x, z: s.z, air: s.air, y: s.y };
    }
    if (o.what === 'building') return { x: o.x, z: o.z };
    if (o.what === 'shield') {
      const i = Math.min(Math.max(Math.floor(t), o.from), o.to) - o.from;
      return { x: o.X[i], z: o.Z[i] };
    }
    return null;
  }
  // Classifies a burrower's `transitioning` (`Mo === 4`) runs into burrow and
  // emerge intervals. Ignores 1-tick idle-to-attack `transitioning` no-ops
  // that stay visible on the surface and turn directly into `attacking`.
  function undergroundState(u, tau, s) {
    if (!u.underground) return { burrow: -1, emerge: -1, underground: 0 };
    for (const tr of u.underground) {
      if (tau >= tr.from && tau < tr.to) {
        const phase = Math.max(0, Math.min(1, (tau - tr.from) / tr.duration));
        return tr.kind === 'burrow'
          ? { burrow: phase, emerge: -1, underground: 0 }
          : { burrow: -1, emerge: phase, underground: 0 };
      }
    }
    return { burrow: -1, emerge: -1, underground: s.visibility === 3 ? 1 : 0 };
  }
  function tracks() {
    const byRef = new Map();
    const localRef = (r) => {
      const k = refKey(r);
      return k ? byRef.get(k) : undefined;
    };

    // Index active technologies (including EMP-immune subset) and formation
    // equipments for Layer 4 `visual_overrides` and causal tech stances.
    rigResolutionCache = new Map();
    activeTechsByTeamKind = new Map();
    empImmuneTechsByTeamKind = new Map();
    if (Array.isArray(data.rosters)) {
      for (let side = 0; side < data.rosters.length; side++) {
        for (const row of data.rosters[side] || []) {
          const activeRows = (row.techs || []).filter((t) => t.active && t.key);
          if (activeRows.length) {
            const key = `${side}:${row.kind}`;
            activeTechsByTeamKind.set(key, activeRows.map((t) => t.key));
            const immune = activeRows.filter((t) => t.emp_immune).map((t) => t.key);
            if (immune.length) empImmuneTechsByTeamKind.set(key, immune);
          }
        }
      }
    }
    equipmentsByFormation = new Map();
    for (const f of data.opening?.formations || []) {
      if (f.formation_id == null) continue;
      const eqs = (f.equipments || f.equipment || []).map((eq) => (typeof eq === 'string' ? eq : eq.key)).filter(Boolean);
      if (eqs.length) equipmentsByFormation.set(f.formation_id, eqs);
    }

    const units = (data.units || []).map((u) => {
      const spans = (u.spans || []).map((sp) => {
        const n = sp.to - sp.from + 1;
        const s = {
          from: sp.from, to: sp.to, n, rebirthCount: sp.rebirth_count ?? 0,
          X: decode(sp.x, n, 0.01), Y: decode(sp.y, n, 0.01), Z: decode(sp.z, n, 0.01),
          B: decode(sp.body, n), R: sp.turret ? decode(sp.turret, n) : null,
          L: decode(sp.life, n), Lmax: sp.max_life ? decode(sp.max_life, n) : null,
          S: sp.personal_shield ? decode(sp.personal_shield.energy, n) : null,
          Sact: sp.personal_shield ? decode(sp.personal_shield.active, n) : null,
          Mo: decode(sp.motion, n),
          Dom: sp.domain ? decode(sp.domain, n) : null,
          Act: sp.active ? decode(sp.active, n) : null,
          Siege: sp.siege_elapsed ? decode(sp.siege_elapsed, n) : null,
          V: sp.visibility ? decode(sp.visibility, n) : null,
          weaponRotations: (sp.weapon_rotations || []).map((wr) => ({
            slot: wr.slot,
            weaponIndex: wr.weapon_index,
            rot: decode(wr.rotation, n),
          })),
        };
        s.D = new Float64Array(n);
        for (let i = 1; i < n; i++) s.D[i] = s.D[i - 1] + Math.hypot(s.X[i] - s.X[i - 1], s.Z[i] - s.Z[i - 1]);
        s.stance = null;
        return s;
      });
      const first = spans[0] || null;
      const last = spans[spans.length - 1] || null;
      const skillsBySlot = new Map();
      for (const sk of u.skills || []) skillsBySlot.set(sk.slot, sk);
      const attackCycles = u.attack_cycles || [];
      const hasMeleeCycles = attackCycles.some((c) => {
        const sk = skillsBySlot.get(c.slot);
        return sk ? (sk.melee && sk.kind !== 'around') : false;
      });
      const hasSpinCycles = attackCycles.some((c) => skillsBySlot.get(c.slot)?.kind === 'around');
      const hasBeamCycles = attackCycles.some((c) => {
        const sk = skillsBySlot.get(c.slot);
        return sk ? (!sk.melee && (sk.kind === 'direct' || sk.kind === 'laser' || sk.kind === 'control_beam' || sk.kind === 'sweep')) : false;
      });
      const hasControlBeams = (u.skills || []).some((sk) => sk.kind === 'control_beam');
      const hasSweeps = (u.skills || []).some((sk) => sk.kind === 'sweep');
      const controls = (u.controls || []).map((cs) => {
        const cn = cs.to - cs.from + 1;
        return {
          from: cs.from,
          to: cs.to,
          n: cn,
          progress: decode(cs.progress, cn),
          sources: cs.sources || [],
        };
      });
      const o = {
        what: 'unit', id: u.id,
        originalTeam: u.original_team, team: u.original_team,
        kind: u.kind, air: u.air, formation: u.formation ?? null,
        level: u.level, radius: u.radius / 100, maxLife: u.max_life,
        skills: u.skills || [], skillsBySlot,
        spans,
        teams: u.teams || [],
        controls,
        attackCycles, hasMeleeCycles, hasSpinCycles, hasBeamCycles, hasControlBeams, hasSweeps,
        skillStates: u.skill_states || [],
        skillTargets: u.skill_targets || [],
        skillLockTargets: u.skill_lock_targets || [],
        lockTargets: u.lock_targets || [],
        preemptive: u.preemptive || [],
        techDisabled: u.tech_disabled || [],
        buffs: u.buffs || [],
        flyTransitions: u.fly_transitions || [],
        customStates: u.custom_states || [],
        // First-span aliases for opening S(0) bounds, Mobile Beacon bindPaths, and 3D fit.
        from: first ? first.from : Infinity,
        to: last ? last.to : 0,
        n: first ? first.n : 0,
        X: first ? first.X : null, Y: first ? first.Y : null, Z: first ? first.Z : null,
        B: first ? first.B : null, R: first ? first.R : null, L: first ? first.L : null,
        fires: [], strikes: [], strikeMeta: [], spins: [],
        hits: [], deaths: [], death: null, spawn: null,
        underground: u.underground ? u.underground.transitions : null,
      };
      for (const s of spans) {
        s.stance = stances(o, s);
      }
      byRef.set(`u${u.id}`, o);
      return o;
    });
    const rebirths = (data.rebirths || []).map((r) => ({
      unitId: r.unit_id,
      spans: (r.spans || []).map((sp) => {
        const n = sp.to - sp.from + 1;
        return {
          from: sp.from, to: sp.to, n,
          team: sp.team, duration: sp.duration,
          X: decode(sp.x, n, 0.01), Y: decode(sp.y, n, 0.01), Z: decode(sp.z, n, 0.01),
          elapsed: decode(sp.elapsed, n),
        };
      }),
    }));
    const buildings = (data.buildings || []).map((b) => {
      const n = b.to - b.from + 1;
      const o = {
        what: 'building', id: b.id, team: b.team, kind: b.kind, group: b.group,
        x: b.x / 100, z: b.z / 100, width: b.width / 100, depth: b.depth / 100,
        maxLife: b.max_life, from: b.from, to: b.to, n, L: decode(b.life, n),
        weaponRotations: (b.weapon_rotations || []).map((wr) => ({
          slot: wr.slot,
          weaponIndex: wr.weapon_index,
          rot: decode(wr.rotation, n),
        })),
        fires: [], aims: [], hits: [], fall: null,
        rest: b.team === 0 ? 0 : 1800,
      };
      byRef.set(`b${b.id}`, o);
      return o;
    });
    const projectiles = new Map();
    for (const p of data.projectiles || []) {
      const n = p.to - p.from + 1;
      const owner = localRef(p.owner);
      const sk = owner && owner.what === 'unit' && p.skill_slot != null ? owner.skillsBySlot.get(p.skill_slot) : undefined;
      const weaponIndex = p.weapon_index ?? sk?.weapon_indices?.[0] ?? null;
      const skillKey = sk?.skill_key ?? null;
      const o = {
        what: 'projectile', id: p.id, team: p.team, owner: p.owner ?? null, target: p.target ?? null,
        kind: p.kind ?? null,
        skillSlot: p.skill_slot ?? null, weaponIndex, skillKey, fireIndex: 0,
        fired: p.fired_tick ?? p.from,
        from: p.from, to: p.to, n,
        X: decode(p.x, n, 0.01), Y: decode(p.y, n, 0.01), Z: decode(p.z, n, 0.01),
        gone: null, by: owner || null, splash: 0, mounts: null,
      };
      if (owner && (owner.what === 'unit' || owner.what === 'building')) {
        const dual = owner.what === 'unit' && owner.skills.some((s) => s.weapon_mode === 'side_arm');
        o.mounts = Sprites.weaponMuzzles(owner.kind, skillKey, weaponIndex, o.skillSlot, 0, dual ? 'dual' : 'default');
      }
      projectiles.set(p.id, o);
      byRef.set(`p${p.id}`, o);
    }
    const shields = (data.shields || []).map((s) => {
      const n = s.to - s.from + 1;
      const o = {
        what: 'shield', id: s.id, team: s.team, source: s.source, owner: s.owner ?? null, from: s.from, to: s.to, n,
        X: decode(s.x, n, 0.01), Z: decode(s.z, n, 0.01), Rad: decode(s.radius, n, 0.01),
        E: decode(s.energy, n), Emax: decode(s.max_energy, n), Act: decode(s.active, n),
        down: null,
      };
      byRef.set(`s${s.id}`, o);
      return o;
    });

    // ----------------------------------------------------------- the events
    const rawEvents = data.events || [];
    const events = [];
    const decals = [];
    const rings = new Set();
    const fallen = new Map();
    for (let i = 0; i < rawEvents.length; i++) {
      const raw = rawEvents[i];
      const kind = raw.kind;
      if (kind === 'buff_applied' || kind === 'buff_removed') continue;
      const e = { ...raw, seed: i };
      events.push(e);
      switch (kind) {
        case 'unit_created': {
          const unit = localRef(e.subject);
          if (unit && unit.spawn === null) unit.spawn = e.tick;
          break;
        }
        case 'projectile_released': {
          const owner = localRef(e.source);
          const projectile = e.subject?.kind === 'projectile' ? projectiles.get(e.subject.id) : undefined;
          const sk = owner?.what === 'unit' && e.skill_slot != null ? owner.skillsBySlot.get(e.skill_slot) : undefined;
          const weaponIndex = e.weapon_index ?? projectile?.weaponIndex ?? sk?.weapon_indices?.[0] ?? null;
          const skillKey = sk?.skill_key ?? projectile?.skillKey ?? null;
          let fireIndex = 0;
          if (owner) {
            fireIndex = owner.fires.length;
            owner.fires.push({ tick: e.tick, slot: e.skill_slot ?? null, weapon: weaponIndex, skillKey });
          }
          if (projectile) {
            projectile.by = owner || projectile.by;
            projectile.splash = (e.splash || 0) / 100;
            projectile.skillSlot = e.skill_slot ?? projectile.skillSlot;
            projectile.weaponIndex = weaponIndex;
            projectile.skillKey = skillKey;
            projectile.fireIndex = fireIndex;
            const dual = projectile.by?.what === 'unit'
              && projectile.by.skills.some((s) => s.weapon_mode === 'side_arm');
            projectile.mounts = Sprites.weaponMuzzles(
              projectile.by?.kind,
              skillKey,
              weaponIndex,
              projectile.skillSlot,
              fireIndex,
              dual ? 'dual' : 'default',
            );
            projectile.fired = e.tick;
          }
          if (owner && owner.what === 'building' && projectile) {
            const dx = projectile.X[0] - owner.x;
            const dz = projectile.Z[0] - owner.z;
            if (dx * dx + dz * dz > 0.01) owner.aims.push([e.tick, (Math.atan2(dx, dz) * 1800) / Math.PI]);
          }
          break;
        }
        case 'damage': {
          const target = localRef(e.target);
          if (target && target.hits) target.hits.push(e.tick);
          const by = localRef(e.source);
          const direct = e.subject == null;
          const sk = by?.what === 'unit' && e.skill_slot != null ? by.skillsBySlot.get(e.skill_slot) : undefined;
          const isSpin = by?.what === 'unit' && direct && Boolean(sk && sk.kind === 'around');
          if (isSpin) {
            // a spin's blows land on one tick, and it whirls once about its unit
            e.spin = true;
            if (by.spins[by.spins.length - 1] !== e.tick) {
              by.spins.push(e.tick);
              e.whirl = true;
            }
          } else if (by && by.what === 'unit' && direct) {
            const maxReach = unitRigAt(by, e.tick).attackMaxDistance;
            let meta = null;
            if (maxReach && target) {
              const bp = placeOfObj(by, e.tick);
              const tp = placeOfObj(target, e.tick);
              if (bp && tp) {
                const dist = Math.hypot(tp.x - bp.x, tp.z - bp.z);
                meta = {
                  reach: Math.max(0, Math.min(1, dist / maxReach)),
                  air: target.what === 'unit' && Boolean(target.air),
                };
              }
            }
            if (by.strikes[by.strikes.length - 1] !== e.tick) {
              by.strikes.push(e.tick);
              if (maxReach) by.strikeMeta.push(meta || { reach: 0.4, air: false });
            } else if (meta && maxReach) {
              const aimedRef = aimAt(by, e.tick);
              const aimed = aimedRef && e.target && aimedRef.kind === e.target.kind && aimedRef.id === e.target.id;
              if (aimed) by.strikeMeta[by.strikeMeta.length - 1] = meta;
            }
          }
          // a blow that splashes rings its splash once, however many it hits
          if (e.splash && e.source && !rings.has(`${refKey(e.source)}@${e.tick}`)) {
            rings.add(`${refKey(e.source)}@${e.tick}`);
            e.ring = e.splash / 100;
          }
          break;
        }
        case 'projectile_removed': {
          const projectile = e.subject?.kind === 'projectile' ? projectiles.get(e.subject.id) : undefined;
          if (projectile) {
            projectile.gone = e;
            e.by = projectile.by;
            e.splash = projectile.splash;
            e.skillKey = projectile.skillKey;
          }
          break;
        }
        case 'unit_died': {
          const unit = localRef(e.subject);
          if (unit) {
            unit.deaths.push(e);
            if (!unit.death) unit.death = e;
            e.unit = unit;
          }
          decals.push(e);
          break;
        }
        case 'building_destroyed': {
          const building = localRef(e.subject);
          if (building) { building.fall = e; e.building = building; fallen.set(building.id, e); }
          decals.push(e);
          break;
        }
        case 'shield_destroyed': {
          const shield = localRef(e.subject);
          if (shield) shield.down = e;
          break;
        }
        default:
      }
    }

    for (const u of units) {
      u.spinImpactSet = new Set(u.spins);
    }
    const terrains = (data.terrains || []).map((t) => ({
      id: t.id, frames: t.frames.map(TerrainEffects.prepare),
    }));
    const deployments = (data.deployments || []).map(SkillPreview.prepare);
    SkillPreview.bindPaths(deployments, units);
    SkillPreview.bindResolved(deployments, events);
    return { byRef, units, rebirths, buildings, projectiles, shields, terrains, deployments, events, decals, fallen };
  }
  let { byRef, units, rebirths, buildings, projectiles, shields, terrains, deployments, events, decals, fallen } = tracks();
  let opening = OpeningView.prepare(data, units);
  const START = 0;
  const ref = (r) => {
    const k = refKey(r);
    return k ? byRef.get(k) : undefined;
  };

  // ------------------------------------------------------------- sampling
  // The slot of tick `tau` in an object's tracks and how far past it.
  function slot(o, tau) {
    if (tau < o.from || tau >= o.to + 1) return null;
    const k = Math.floor(tau);
    return [k - o.from, tau - k];
  }
  function lerp(A, i, f, n) { return i + 1 < n ? A[i] + (A[i + 1] - A[i]) * f : A[i]; }
  function angle(A, i, f, n) {
    const a = A[i];
    if (i + 1 >= n) return a;
    const d = ((((A[i + 1] - a) % 3600) + 5400) % 3600) - 1800;
    return a + d * f;
  }
  function rad(tenths) { return (tenths * Math.PI) / 1800; }
  function blendAngle(a, b, f) {
    const d = ((((b - a) % 3600) + 5400) % 3600) - 1800;
    return a + d * f;
  }
  // The last index of a sorted list at or before `t`, or -1.
  function before(list, t) {
    let lo = 0;
    let hi = list.length - 1;
    let found = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const item = list[mid];
      const at = Array.isArray(item) ? item[0] : (typeof item === 'object' ? item.tick : item);
      if (at <= t) { found = mid; lo = mid + 1; } else hi = mid - 1;
    }
    return found;
  }
  function firstEvent(t) {
    let lo = 0;
    let hi = events.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (events[mid].tick < t) lo = mid + 1; else hi = mid;
    }
    return lo;
  }

  function unitAt(u, tau) {
    const sp = unitSpanAt(u, tau);
    if (!sp) return null;
    const k = Math.floor(tau);
    const i = k - sp.from;
    const f = tau - k;
    const n = sp.n;
    const body = angle(sp.B, i, f, n);
    return {
      span: sp,
      team: teamAt(u, k),
      x: lerp(sp.X, i, f, n), z: lerp(sp.Z, i, f, n), y: lerp(sp.Y, i, f, n),
      body, turret: sp.R ? angle(sp.R, i, f, n) : body,
      life: sp.L[i], maxLife: sp.Lmax ? sp.Lmax[i] : u.maxLife,
      shield: sp.S && (!sp.Sact || sp.Sact[i] > 0) ? sp.S[i] : 0,
      motion: sp.Mo[i], aim: aimAt(u, k),
      air: sp.Dom ? sp.Dom[i] > 0 : u.air,
      active: sp.Act ? sp.Act[i] > 0 : true,
      siege: sp.Siege ? sp.Siege[i] >= 0 : false,
      emp: isTechDisabledAt(u, k),
      visibility: sp.V ? sp.V[i] : 0,
      walk: lerp(sp.D, i, f, n), speed: i + 1 < n ? (sp.D[i + 1] - sp.D[i]) * TPS : 0,
      stance: sp.stance ? lerp(sp.stance, i, f, n) : 0,
    };
  }
  // Where an object named by an event stood at tick `t`, for an effect there.
  function placeOf(r, t) {
    return placeOfObj(ref(r), t);
  }
  function weaponRotationAt(sp, weaponIndex, skillSlot, tau2) {
    if (!sp?.weaponRotations?.length) return null;
    const wr = (weaponIndex != null && skillSlot != null
      && sp.weaponRotations.find((w) => w.weaponIndex === weaponIndex && w.slot === skillSlot))
      || (weaponIndex != null && sp.weaponRotations.find((w) => w.weaponIndex === weaponIndex))
      || (skillSlot != null && sp.weaponRotations.find((w) => w.slot === skillSlot));
    if (!wr) return null;
    const clamped = Math.min(Math.max(tau2, sp.from), sp.to);
    const k = Math.floor(clamped);
    const i = Math.min(Math.max(k - sp.from, 0), sp.n - 1);
    const f = Math.min(Math.max(clamped - (sp.from + i), 0), 1);
    return angle(wr.rot, i, f, sp.n);
  }
  // Rotate a model-space point by a recorded heading (tenths of a degree). World +z is up.
  function rotateLocal([lx, ly], heading) {
    const a = rad(heading);
    return { x: Math.cos(a) * lx - Math.sin(a) * ly, z: -(Math.sin(a) * lx + Math.cos(a) * ly) };
  }
  function muzzleWorldOffset(mount, body, turret, weaponRot = null) {
    const tipHeading = mount.frame === 'body'
      ? body
      : (mount.frame === 'weapon' && weaponRot != null ? weaponRot : turret);
    const tip = rotateLocal(mount.tip, tipHeading);
    const y = Number.isFinite(mount.height) ? mount.height : 0;
    if (!mount.pivot || (mount.pivot[0] === 0 && mount.pivot[1] === 0)) {
      return { x: tip.x, z: tip.z, y };
    }
    const pivHeading = mount.pivotFrame === 'turret' ? turret : body;
    const piv = rotateLocal(mount.pivot, pivHeading);
    return { x: piv.x + tip.x, z: piv.z + tip.z, y };
  }
  // A projectile's position, drawn from its muzzle: its recorded flight
  // carried out by its muzzle's offset in proportion to how far it has yet
  // to fly. In 3D mode (`lift3d`), also elevates launch `y` to the 3D barrel
  // height and smoothly converges to target altitude.
  function projectileAt(p, tau, nozzle = 0, lift3d = Boolean(camera)) {
    if (!p.mounts || !p.by || (p.by.what !== 'unit' && p.by.what !== 'building')) return flownAt(p, tau);
    if (tau === p.gone?.tick) return { x: p.gone.x / 100, y: p.gone.y / 100, z: p.gone.z / 100 };
    if (!p.launch) {
      const launchTick = p.fired - 1;
      if (p.by.what === 'unit') {
        const sp = unitSpanNearest(p.by, launchTick);
        const clamped = sp ? Math.min(Math.max(launchTick, sp.from), sp.to) : launchTick;
        const state = sp ? unitAt(p.by, clamped) : null;
        if (!state) return flownAt(p, tau);
        const liveMode = unitMode(p.by, state, clamped).mode;
        const liveMounts = Sprites.weaponMuzzles(
          p.by.kind, p.skillKey, p.weaponIndex, p.skillSlot, p.fireIndex, liveMode,
        );
        if (liveMounts) p.mounts = liveMounts;
        const weaponRot = weaponRotationAt(sp, p.weaponIndex, p.skillSlot, clamped);
        p.launch = { x: state.x, y: state.y, z: state.z };
        p.launchHeading = weaponRot ?? state.turret ?? state.body;
        p.offsets = p.mounts.map((mount) => muzzleWorldOffset(mount, state.body, state.turret, weaponRot));
      } else {
        const b = p.by;
        const clamped = Math.min(Math.max(launchTick, b.from), b.to);
        const turret = buildingTurret(b, clamped, p.weaponIndex);
        p.launch = { x: b.x, y: p.Y[0], z: b.z };
        p.launchHeading = turret;
        p.offsets = p.mounts.map((mount) => muzzleWorldOffset(mount, b.rest, turret, turret));
      }
      const last = p.n - 1;
      p.end = p.gone ? { x: p.gone.x / 100, z: p.gone.z / 100 } : { x: p.X[last], z: p.Z[last] };
      p.span = Math.hypot(p.end.x - p.launch.x, p.end.z - p.launch.z);
    }
    const at = flownAt(p, tau);
    if (!at) return null;
    const remaining = p.span > 0 ? Math.min(1, Math.hypot(p.end.x - at.x, p.end.z - at.z) / p.span) : 0;
    const scale = p.by.what === 'unit' ? unitScale(p.by, p.fired - 1) : 1;
    const offset = p.offsets[nozzle] || p.offsets[0];
    // Prevent point-blank shots (span < muzzle forward reach) from spawning past the target and flying backwards.
    let xyScale = scale;
    if (p.span > 1e-4) {
      const fwd = ((p.end.x - p.launch.x) * offset.x + (p.end.z - p.launch.z) * offset.z) / p.span;
      if (fwd * xyScale > p.span * 0.85) xyScale = (p.span * 0.85) / fwd;
    }
    const k = remaining * xyScale;
    const ky = lift3d ? remaining * scale : 0;
    return { x: at.x + offset.x * k, y: at.y + offset.y * ky, z: at.z + offset.z * k };
  }
  // A projectile's recorded position, from the muzzle one tick before its
  // first recorded place to where it was removed.
  function flownAt(p, tau) {
    if (tau < p.from - 1 || tau >= (p.gone ? p.gone.tick : p.to + 1)) return null;
    if (tau < p.from) {
      const f = tau - (p.from - 1);
      const back = p.n > 1 ? 1 : 0;
      const ox = p.launch?.x ?? (2 * p.X[0] - p.X[back]);
      const oy = p.launch?.y ?? (2 * p.Y[0] - p.Y[back]);
      const oz = p.launch?.z ?? (2 * p.Z[0] - p.Z[back]);
      return { x: ox + (p.X[0] - ox) * f, y: oy + (p.Y[0] - oy) * f, z: oz + (p.Z[0] - oz) * f };
    }
    const k = Math.floor(tau);
    const i = k - p.from;
    const f = tau - k;
    if (i >= p.n - 1) {
      const last = p.n - 1;
      const g = p.gone;
      if (!g) return { x: p.X[last], y: p.Y[last], z: p.Z[last] };
      const end = { x: g.x / 100, y: g.y / 100, z: g.z / 100 };
      return { x: p.X[last] + (end.x - p.X[last]) * f, y: p.Y[last] + (end.y - p.Y[last]) * f, z: p.Z[last] + (end.z - p.Z[last]) * f };
    }
    return { x: lerp(p.X, i, f, p.n), y: lerp(p.Y, i, f, p.n), z: lerp(p.Z, i, f, p.n) };
  }

  // Computes (windup, total) swing timing in seconds directly from the
  // catalog SkillSlotMeta.timing and runtime AttackCycle.interval_ticks,
  // mirroring native AnimationController.GetAttackAniSpeed().
  function skillSwingTiming(sk, cycle) {
    const t = sk?.timing;
    if (t && (t.attack_point_ms > 0 || t.backswing_ms > 0)) {
      const defPoint = t.attack_point_ms / 1000;
      const defBack = t.backswing_ms / 1000;
      const defTotal = Math.max(0.12, defPoint + defBack);
      const intervalSec = cycle?.interval_ticks > 0 ? cycle.interval_ticks / TPS : defTotal;
      const speed = defTotal > intervalSec && intervalSec > 0 ? defTotal / intervalSec : 1;
      return [defPoint / speed, defTotal / speed];
    }
    return DEFAULT_SWING;
  }

  function attackCyclePhase(cycle, tau, windup, length) {
    const start = cycle.start_tick - 0.5;
    if (tau < start) return -1;
    if (cycle.cancelled && tau > cycle.end_tick + 0.5) return -1;
    const impactPhase = Math.min(0.95, Math.max(0.05, windup / length));
    let s;
    if (cycle.impact_tick != null) {
      const impact = cycle.impact_tick - 0.5;
      if (tau <= impact) {
        s = impact > start ? ((tau - start) / (impact - start)) * impactPhase : impactPhase;
      } else {
        s = impactPhase + ((tau - impact) / TPS) / length;
      }
    } else {
      if (tau > cycle.end_tick + 0.5) return -1;
      s = ((tau - start) / TPS) / length;
    }
    return s >= 0 && s <= 1 ? s : -1;
  }

  function attackCycleTargetMeta(u, cycle) {
    const maxReach = unitRigAt(u, cycle.start_tick).attackMaxDistance;
    if (!maxReach) return null;
    if (!cycle.target) return { reach: 0.4, air: false };
    const bp = placeOfObj(u, cycle.start_tick);
    const targetObj = ref(cycle.target);
    const tp = placeOfObj(targetObj, cycle.start_tick);
    if (!bp || !tp) return { reach: 0.4, air: false };
    const dist = Math.hypot(tp.x - bp.x, tp.z - bp.z);
    return {
      reach: Math.max(0, Math.min(1, dist / maxReach)),
      air: Boolean(tp.air),
    };
  }

  // How a unit or building is moving its weapons at `tau` (strictly causal,
  // scoped to `span` so rebirth resets animation state cleanly).
  function weaponState(o, tau, pose, span = null) {
    const spanFrom = span ? span.from : 0;
    // A shot leaves between the tick before its release event and the event's tick.
    const last = before(o.fires, tau + 1);
    if (last >= 0) {
      const f = o.fires[last];
      if (f.tick >= spanFrom) {
        pose.fireAge = (tau - (f.tick - 1)) / TPS;
        pose.fireIndex = last;
        pose.fireSlot = f.slot;
        pose.fireWeapon = f.weapon;
        pose.fireSkillKey = f.skillKey;
      }
    }
    pose.chargeIn = Infinity;

    if (o.what === 'unit') {
      for (const ss of o.skillStates) {
        if (ss.from > tau) break;
        if (ss.to < spanFrom) continue;
        if (tau <= ss.to + 1 && ss.status === 'prepare') {
          pose.attacking = true;
          pose.chargeIn = Math.min(pose.chargeIn, Math.max(0, (ss.to + 1 - tau) / TPS));
        }
      }
      for (let j = o.attackCycles.length - 1; j >= 0; j--) {
        const cycle = o.attackCycles[j];
        if (cycle.start_tick < spanFrom) break;
        if (cycle.start_tick - 0.5 > tau) continue;
        if (tau - cycle.start_tick > 15 * TPS) break;
        const sk = o.skillsBySlot.get(cycle.slot);
        if (sk?.timing?.attack_point_ms > 0) {
          const [windup] = skillSwingTiming(sk, cycle);
          const remaining = windup - (tau - (cycle.start_tick - 0.5)) / TPS;
          if (remaining >= 0 && tau <= cycle.end_tick + 0.5) {
            pose.attacking = true;
            pose.chargeIn = Math.min(pose.chargeIn, remaining);
          }
        }
      }
    }

    let strikeStart = -Infinity;
    if (o.what === 'unit' && o.hasMeleeCycles) {
      for (let j = o.attackCycles.length - 1; j >= 0; j--) {
        const cycle = o.attackCycles[j];
        if (cycle.start_tick < spanFrom) break;
        const sk = o.skillsBySlot.get(cycle.slot);
        if (!sk || !sk.melee || sk.kind === 'around') continue;
        if (cycle.start_tick - 0.5 > tau) continue;
        if (tau - cycle.start_tick > 15 * TPS) break;
        const [windup, total] = skillSwingTiming(sk, cycle);
        const s = attackCyclePhase(cycle, tau, windup, total);
        if (s >= 0) {
          pose.strike = s;
          pose.strikeIndex = cycle.sequence ?? cycle.attack_index ?? j;
          strikeStart = cycle.start_tick;
          const meta = attackCycleTargetMeta(o, cycle);
          if (meta) {
            pose.strikeReach = meta.reach;
            pose.strikeAir = meta.air;
          }
          break;
        }
      }
    } else if (o.what === 'unit' && o.hasBeamCycles) {
      let sampledMain = false;
      const hasSlot0Main = o.skillsBySlot.get(0)?.kind === 'direct' && o.skillsBySlot.get(0)?.skill_key === 'main';
      // Sample the latest main direct cycle within the current life span with
      // NO arbitrary 15s cutoff, so post-attack recharge chains (e.g. Raiden
      // AttackA -> PreAttackA -> ReadyAttackA) persist across long chases.
      for (let j = o.attackCycles.length - 1; j >= 0; j--) {
        const cycle = o.attackCycles[j];
        if (cycle.start_tick < spanFrom) break;
        const sk = o.skillsBySlot.get(cycle.slot);
        if (!sk || sk.melee || !(sk.kind === 'direct' || sk.kind === 'laser' || sk.kind === 'control_beam' || sk.kind === 'sweep')) continue;
        if (cycle.start_tick - 0.5 > tau) continue;
        if (!sampledMain && sk.kind === 'direct' && sk.skill_key === 'main' && (!hasSlot0Main || cycle.slot === 0)) {
          sampledMain = true;
          const elapsed = tau - (cycle.start_tick - 0.5);
          if (cycle.impact_tick != null && cycle.impact_tick > cycle.start_tick) {
            const duration = cycle.impact_tick - cycle.start_tick;
            if (elapsed < duration) pose.mainWindup = elapsed / duration;
            else pose.mainImpactAge = (elapsed - duration) / TPS;
          } else if (cycle.impact_tick != null) {
            pose.mainImpactAge = elapsed / TPS;
          } else if (tau <= cycle.end_tick + 0.5 && sk.timing?.attack_point_ms > 0) {
            const [windup] = skillSwingTiming(sk, cycle);
            pose.mainWindup = Math.min(1, elapsed / (windup * TPS));
          }
        }
        if (tau - cycle.start_tick > 15 * TPS) {
          if (sampledMain) break;
          continue;
        }
        if (cycle.impact_tick != null && tau >= cycle.impact_tick - 1) {
          const age = (tau - (cycle.impact_tick - 1)) / TPS;
          if (age < pose.fireAge) {
            pose.fireAge = age;
            pose.fireIndex = cycle.sequence ?? cycle.attack_index ?? j;
            pose.fireSlot = cycle.slot;
            pose.fireWeapon = sk.weapon_indices?.[0] ?? null;
            pose.fireSkillKey = sk.skill_key;
          }
        }
        if (pose.strike < 0) {
          const start = cycle.start_tick - 0.5;
          const end = (cycle.attacking_end_tick ?? cycle.end_tick) + 0.5;
          if (sk.kind === 'direct') {
            const [windup, total] = skillSwingTiming(sk, cycle);
            const s = attackCyclePhase(cycle, tau, windup, total);
            if (s >= 0) {
              pose.strike = s;
              pose.strikeIndex = cycle.sequence ?? cycle.attack_index ?? j;
              strikeStart = cycle.start_tick;
            }
          } else if (tau >= start && tau <= end) {
            pose.strike = Math.max(0.05, Math.min(0.95, (tau - start) / Math.max(1, end - start)));
            pose.strikeIndex = cycle.sequence ?? cycle.attack_index ?? j;
            strikeStart = cycle.start_tick;
          }
        }
      }
    } else if (o.strikes && o.strikes.length) {
      const mainSk = o.skillsBySlot?.get(0);
      const hit = before(o.strikes, tau + 0.5);
      if (hit >= 0 && o.strikes[hit] >= spanFrom && mainSk?.kind === 'direct' && !mainSk.melee) {
        pose.mainImpactAge = (tau + 0.5 - o.strikes[hit]) / TPS;
      }
      const [windup, total] = skillSwingTiming(mainSk, null);
      const k = before(o.strikes, tau + windup * TPS + 0.5);
      for (const j of [k, k - 1]) {
        if (j < 0 || o.strikes[j] < spanFrom) continue;
        const blow = o.strikes[j] - 0.5;
        const s = ((tau - blow) / TPS + windup) / total;
        if (s >= 0 && s <= 1) {
          pose.strike = s;
          pose.strikeIndex = j;
          strikeStart = o.strikes[j];
          if (o.strikeMeta && o.strikeMeta[j]) {
            pose.strikeReach = o.strikeMeta[j].reach;
            pose.strikeAir = o.strikeMeta[j].air;
          }
          break;
        }
      }
    }

    if (o.what === 'unit' && o.hasSpinCycles) {
      for (let j = o.attackCycles.length - 1; j >= 0; j--) {
        const cycle = o.attackCycles[j];
        if (cycle.start_tick < spanFrom) break;
        const sk = o.skillsBySlot.get(cycle.slot);
        if (!sk || sk.kind !== 'around') continue;
        if (cycle.start_tick - 0.5 > tau) continue;
        if (tau - cycle.start_tick > 15 * TPS) break;
        const { length, nonInterruptible } = spinTimingFor(o, sk.skill_key, tau);
        // Native `TechAttack` plays at a fixed unscaled rate from `start_tick`
        // and cannot be interrupted by EMP, movement, or follow-up main strikes.
        const s = (tau - (cycle.start_tick - 0.5)) / (length * TPS);
        const after = !nonInterruptible && pose.strike >= 0 && strikeStart > cycle.start_tick;
        if (s >= 0 && s <= 1 && !after) {
          pose.spin = s;
          break;
        }
      }
    } else if (o.spins && o.spins.length) {
      const spinSk = (o.skills || []).find((sk) => sk.kind === 'around');
      const { windup, length, nonInterruptible } = spinTimingFor(o, spinSk?.skill_key, tau);
      const k = before(o.spins, tau + windup * TPS + 0.5);
      for (const j of [k, k - 1]) {
        if (j < 0 || o.spins[j] < spanFrom) continue;
        const s = ((tau - (o.spins[j] - 0.5)) / TPS + windup) / length;
        const after = !nonInterruptible && pose.strike >= 0 && strikeStart > o.spins[j];
        if (s >= 0 && s <= 1 && !after) { pose.spin = s; break; }
      }
    }
    const hit = before(o.hits, tau);
    pose.hurt = hit >= 0 && o.hits[hit] >= spanFrom ? Math.max(0, 1 - (tau - o.hits[hit]) / (0.15 * TPS)) : 0;
  }

  // Where a turret construction points: native recorded weapon rotation when
  // available, falling back to turning toward each shot it fires.
  function buildingTurret(b, tau, weaponIndex = null) {
    if (b.weaponRotations && b.weaponRotations.length) {
      const clamped = Math.min(Math.max(tau, b.from), b.to);
      const s = slot(b, clamped);
      if (s) {
        const wr = (weaponIndex != null && b.weaponRotations.find((w) => w.weaponIndex === weaponIndex))
          || b.weaponRotations[0];
        return angle(wr.rot, s[0], s[1], b.n);
      }
    }
    const turn = 0.5 * TPS;
    const k = before(b.aims, tau);
    const prev = k >= 0 ? b.aims[k][1] : b.rest;
    const next = b.aims[k + 1];
    if (next && next[0] - tau < turn) return blendAngle(prev, next[1], Sprites.ease(1 - (next[0] - tau) / turn));
    return prev;
  }

  // ------------------------------------------------------------- the view
  const canvas = document.getElementById('field');
  const canvasCtx = canvas.getContext('2d');
  let ctx = canvasCtx;
  const openingOverlayLayer = document.getElementById('opening-overlays');
  const openingOverlayEntries = new Map();
  const view = { x: 0, z: 0, s: 1, w: 1, h: 1, dpr: 1 };
  const options = { life: true, damage: false, panels: false, opening: true };
  const PANEL_LINGER_MS = 3000;
  let panelPointer = null;
  let panelsVisibleUntil = -Infinity;
  let tau = START;
  let cursor = START;
  let playing = hostBoot && hostBoot.autoPlay === false ? false : true;
  let speed = 1;
  let hover = null;
  let pointer = null;

  let camera = null, orbit = null, renderer = null;
  let pausedFrame;
  const topButton = document.getElementById('view-2d');
  const orbitButton = document.getElementById('view-3d');
  const exportButton = document.getElementById('export-svg');
  const project = (x,z,y=0) => camera ? camera.point(x,z,y) : {x:sx(x),y:sy(z)};
  const delta = (dx,dy) => camera ? camera.delta(dx,dy) : {x:dx/view.s,z:-dy/view.s};
  function unavailable(reason = '3D requires WebGL 2') {
    setMode(false);
    renderer = null;
    orbitButton.disabled = true;
    orbitButton.title = reason;
  }
  function setMode(enable) {
    if (enable === Boolean(camera) || (enable && orbitButton.disabled)) return;
    const zoom = view.s / fittedScale();
    if (enable) {
      if (!has3dRuntime) {
        unavailable('3D view unavailable');
        return;
      }
      try {
        renderer ??= Scene3D.renderer(unavailable);
      } catch (err) {
        console.warn('3D view unavailable',err);
        unavailable();
        return;
      }
    }
    camera = enable ? (orbit ??= new Scene3D.Camera(view)) : null;
    view.s = zoom * fittedScale();
    topButton.setAttribute('aria-pressed', String(!enable));
    orbitButton.setAttribute('aria-pressed', String(enable));
    exportButton.title = enable ? 'Pause and export this 3D view as PNG' : 'Pause and export this tick as SVG';
    exportButton.setAttribute('aria-label',enable ? 'Export 3D view as PNG' : 'Export tick as SVG');
    hover = null;
  }
  topButton.addEventListener('click', () => setMode(false));
  orbitButton.addEventListener('click', () => setMode(true));
  function fittedScale() {
    return camera ? camera.fit(ground.hw,ground.hd) : naturalFitScale();
  }
  function naturalFitScale() {
    const hd = data.field.half_depth / 100 + 30;
    return view.h / (2 * hd);
  }
  function fit() {
    if (orbit) orbit.orbit();
    view.s = fittedScale();
    view.x = 0;
    view.z = 0;
    resizeHud();
  }
  function resize() {
    const w = canvas.clientWidth || window.innerWidth;
    const h = canvas.clientHeight || window.innerHeight;
    if (w <= 0 || h <= 0) return;
    pausedFrame = null;
    view.dpr = window.devicePixelRatio || 1;
    view.w = w;
    view.h = h;
    canvas.width = Math.round(view.w * view.dpr);
    canvas.height = Math.round(view.h * view.dpr);
  }
  const sx = (x) => view.w / 2 + (x - view.x) * view.s;
  const sy = (z) => view.h / 2 - (z - view.z) * view.s;
  // Draw in metres at a world point, turned by a recorded facing.
  function place(x, z, facingTenths = 0, enlarge = 1, height = 0) {
    if (camera) return camera.plane(ctx,x,z,rad(facingTenths),enlarge,height);
    const k = view.s * view.dpr * enlarge;
    const a = rad(facingTenths);
    const cos = Math.cos(a) * k;
    const sin = Math.sin(a) * k;
    ctx.setTransform(cos, sin, -sin, cos, sx(x) * view.dpr, sy(z) * view.dpr);
  }
  function screen() {
    ctx.setTransform(view.dpr, 0, 0, view.dpr, 0, 0);
  }

  // A deterministic stream of numbers for one effect.
  function random(seed) {
    let a = (seed * 2654435761) >>> 0;
    return () => {
      a = (a + 0x6d2b79f5) >>> 0;
      let t = a;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  // ------------------------------------------------------------ the ground
  // The map, simplified: a ground of worn plates and sand, each side's half
  // washed in its colour, and the centre line. `drawGround` lays the
  // deployment grid and each side's deployment regions over it.
  function makeGround(vector = false) {
    const hw = data.field.half_width / 100 + 30;
    const hd = data.field.half_depth / 100 + 30;
    const res = 3;
    const g = document.createElement('canvas');
    g.width = Math.round(hw * 2 * res);
    g.height = Math.round(hd * 2 * res);
    const c = vector ? new SnapshotContext() : g.getContext('2d');
    if (vector) {
      c.prefix = 'ground-';
      c.width = g.width; c.height = g.height;
    }
    const rnd = random(7);
    c.fillStyle = '#1b2125';
    c.fillRect(0, 0, g.width, g.height);
    const blob = (x, y, r, colour, alpha) => {
      const gr = c.createRadialGradient(x, y, 0, x, y, r);
      gr.addColorStop(0, colour);
      gr.addColorStop(1, 'rgba(0,0,0,0)');
      c.globalAlpha = alpha;
      c.fillStyle = gr;
      c.fillRect(x - r, y - r, r * 2, r * 2);
    };
    for (let i = 0; i < 70; i++) {
      const colour = ['#2b3438', '#13181b', '#33312a', '#262d24'][i % 4];
      blob(rnd() * g.width, rnd() * g.height, (20 + rnd() * 70) * res, colour, 0.55);
    }
    c.globalAlpha = 1;
    // plates: a loose pattern of worn concrete slabs
    for (let i = 0; i < 260; i++) {
      const w = (8 + rnd() * 26) * res;
      const h = (8 + rnd() * 26) * res;
      c.fillStyle = rnd() < 0.5 ? 'rgba(255,255,255,0.025)' : 'rgba(0,0,0,0.06)';
      c.fillRect(Math.round(rnd() * g.width), Math.round(rnd() * g.height), w, h);
    }
    for (let i = 0; i < 5000; i++) {
      c.fillStyle = rnd() < 0.5 ? 'rgba(255,255,255,0.05)' : 'rgba(0,0,0,0.12)';
      c.fillRect(rnd() * g.width, rnd() * g.height, res * 0.5, res * 0.5);
    }
    // the two halves
    for (const [team, top] of [[1, true], [0, false]]) {
      const gr = c.createLinearGradient(0, top ? 0 : g.height, 0, g.height / 2);
      gr.addColorStop(0, `rgba(${TEAMS[team].rgb},0.10)`);
      gr.addColorStop(1, `rgba(${TEAMS[team].rgb},0.0)`);
      c.fillStyle = gr;
      c.fillRect(0, top ? 0 : g.height / 2, g.width, g.height / 2);
    }
    // the centre line
    c.fillStyle = 'rgba(255,255,255,0.035)';
    c.fillRect(0, g.height / 2 - 4 * res, g.width, 8 * res);
    c.strokeStyle = 'rgba(255,255,255,0.16)';
    c.lineWidth = 0.6 * res;
    c.setLineDash([6 * res, 6 * res]);
    c.beginPath();
    c.moveTo(0, g.height / 2);
    c.lineTo(g.width, g.height / 2);
    c.stroke();
    c.setLineDash([]);
    // the edge of the field
    const v = c.createRadialGradient(g.width / 2, g.height / 2, Math.min(g.width, g.height) * 0.35, g.width / 2, g.height / 2, Math.max(g.width, g.height) * 0.75);
    v.addColorStop(0, 'rgba(0,0,0,0)');
    v.addColorStop(1, 'rgba(0,0,0,0.55)');
    c.fillStyle = v;
    c.fillRect(0, 0, g.width, g.height);
    return { canvas: vector ? c : g, hw, hd, res };
  }
  let ground = makeGround();
  let vectorGround;

  function drawGround() {
    if (camera) return Board3D.draw(ctx,camera,ground,data.regions);
    screen();
    ctx.fillStyle = '#0e1114';
    ctx.fillRect(0, 0, view.w, view.h);
    const k = view.s * view.dpr;
    ctx.setTransform(k / ground.res, 0, 0, k / ground.res, sx(-ground.hw) * view.dpr, sy(ground.hd) * view.dpr);
    ctx.imageSmoothingEnabled = true;
    ctx.drawImage(ground.canvas, 0, 0);
    // the deployment grid
    screen();
    const minor = view.s > 1.6;
    ctx.lineWidth = 1;
    for (const step of minor ? [10, 50] : [50]) {
      ctx.strokeStyle = step === 50 ? 'rgba(255,255,255,0.06)' : 'rgba(255,255,255,0.025)';
      ctx.beginPath();
      for (let x = Math.ceil(-ground.hw / step) * step; x <= ground.hw; x += step) {
        if (step === 10 && x % 50 === 0) continue;
        const p = Math.round(sx(x)) + 0.5;
        ctx.moveTo(p, sy(ground.hd));
        ctx.lineTo(p, sy(-ground.hd));
      }
      for (let z = Math.ceil(-ground.hd / step) * step; z <= ground.hd; z += step) {
        if (step === 10 && z % 50 === 0) continue;
        const p = Math.round(sy(z)) + 0.5;
        ctx.moveTo(sx(-ground.hw), p);
        ctx.lineTo(sx(ground.hw), p);
      }
      ctx.stroke();
    }
    // each side's three deployment regions, dashed in its colour: its main
    // half and the two flanks on the other side's half. A flank shares an
    // edge with the other side's main half, so each is drawn just inside its
    // own edges, and the two lines stand side by side.
    ctx.lineWidth = 1;
    ctx.setLineDash([5, 6]);
    for (const r of data.regions) {
      ctx.strokeStyle = `rgba(${TEAMS[r.team].rgb},0.3)`;
      const left = Math.round(sx(r.x0 / 100)) + 2.5;
      const top = Math.round(sy(r.z1 / 100)) + 2.5;
      ctx.strokeRect(left, top, Math.round(sx(r.x1 / 100)) - 2.5 - left, Math.round(sy(r.z0 / 100)) - 2.5 - top);
    }
    ctx.setLineDash([]);
  }

  let terrainFrames = [];
  let terrainRegions = [];
  function drawTerrains(clouds = false) {
    place(0, 0);
    const active = [];
    for (const terrain of terrains) {
      const frames = terrain.frames;
      let lo = 0;
      let hi = frames.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (frames[mid].from <= tau) lo = mid + 1; else hi = mid;
      }
      const f = frames[lo - 1];
      if (f && tau < f.to + 1) active.push(f);
    }
    if (active.length !== terrainFrames.length || active.some((f, i) => f !== terrainFrames[i])) {
      terrainFrames = active;
      terrainRegions = TerrainEffects.merge(active);
    }
    for (const region of terrainRegions) {
      if (TerrainEffects.isCloud(region.kind) === clouds) TerrainEffects.draw(ctx, region, tau, TPS);
    }
  }

  // What fights leave on the ground: a scorch where a unit died, rubble
  // where a building fell.
  function drawDecals() {
    for (const d of decals) {
      if (d.tick > tau) break;
      const age = (tau - d.tick) / TPS;
      const x = d.x / 100;
      const z = d.z / 100;
      const isBuilding = d.kind === 'building_destroyed';
      const size = isBuilding
        ? Math.max(d.building ? d.building.width : 8, 6) * 0.8
        : Math.max(2.5, (d.unit ? d.unit.radius : 3) * 1.3) * (d.unit && d.unit.air ? 0.7 : 1);
      const alpha = Math.max(0.28, 0.75 - age * 0.02);
      place(x, z, (d.seed * 977) % 3600);
      const rnd = random(d.seed);
      ctx.globalAlpha = alpha;
      const g = ctx.createRadialGradient(0, 0, 0, 0, 0, size);
      g.addColorStop(0, 'rgba(8,8,8,0.9)');
      g.addColorStop(0.6, 'rgba(20,18,16,0.5)');
      g.addColorStop(1, 'rgba(0,0,0,0)');
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(0, 0, size, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = isBuilding ? '#3a3f47' : '#2a2d33';
      const pieces = isBuilding ? 14 : 5;
      for (let i = 0; i < pieces; i++) {
        const a = rnd() * Math.PI * 2;
        const r = rnd() * size * 0.7;
        const w = (0.3 + rnd() * 0.6) * size * 0.25;
        ctx.fillRect(Math.sin(a) * r - w / 2, Math.cos(a) * r - w / 2, w, w * (0.5 + rnd()));
      }
      ctx.globalAlpha = 1;
    }
  }

  // ------------------------------------------------------------ the scene
  function inView(kind,x,z,altitude,scale) {
    if (!camera || !MODEL_SIZES[kind]) return true;
    const p = camera.point(x,z);
    // Include the projected shadow, tall rigs and extended attack poses.
    const {width,depth,height}=MODEL_SIZES[kind];
    const pad = (altitude + Math.max(width,depth,height)*scale*2.5)*view.s;
    return p.x >= -pad && p.y >= -pad && p.x <= view.w+pad && p.y <= view.h+pad;
  }

  const pose = Sprites.pose();
  function resetPose(team, time = tau) {
    const p = pose;
    p.t = time / TPS;
    p.team = TEAMS[team] || TEAMS[0];
    p.turret = 0;
    p.speed = 0;
    p.walk = 0;
    p.fireAge = Infinity;
    p.fireIndex = 0;
    p.fireSlot = null;
    p.fireWeapon = null;
    p.fireSkillKey = null;
    p.weaponRotations = null;
    p.mode = 'default';
    p.modeBlend = 0;
    p.dualRanged = false;
    p.attackMode = 0;
    p.flyBlend = 0;
    p.invincible = false;
    p.emp = false;
    p.chargeIn = Infinity;
    p.mainWindup = 0;
    p.mainImpactAge = Infinity;
    p.strike = -1;
    p.strikeIndex = 0;
    p.strikeReach = 0.4;
    p.strikeAir = false;
    p.spin = -1;
    p.burrow = -1;
    p.emerge = -1;
    p.underground = 0;
    p.crater = 0;
    p.seed = 0;
    p.attacking = false;
    p.life = 1;
    p.hurt = 0;
    p.facing = 0;
    p.stance = 0;
    return p;
  }

  function drawBuildings(bars, isS0 = false) {
    for (const b of buildings) {
      if (isS0 && b.from !== 0) continue;
      const s = slot(b, tau);
      if (!s || !inView(b.kind,b.x,b.z,0,1)) continue;
      const p = resetPose(b.team, isS0 ? 0 : tau);
      p.life = isS0 ? 1 : b.L[s[0]] / b.maxLife;
      if (!isS0) weaponState(b, tau, p);
      const facing = isS0 || b.kind === 'defensive_wall' || b.kind === 'research_center' || b.kind === 'energy_tower'
        ? b.rest : buildingTurret(b, tau);
      // a construction's chassis keeps its rest facing; only its gun turns
      p.turret = rad(facing - b.rest);
      if (camera) {
        Models3D.draw(renderer.rig,b,p,b.x,b.z,0,rad(b.rest),1,view.s);
        if (!isS0 && p.life < 1) bars.push([b.x,b.z,Math.max(b.width,b.depth)*.55,b.L[s[0]],b.maxLife,b.team,true,
          b.kind==='energy_tower' || b.kind==='research_center' ? 30 : 10]);
        continue;
      }
      place(b.x, b.z, b.rest);
      // shadow
      ctx.fillStyle = 'rgba(0,0,0,0.18)';
      ctx.beginPath();
      ctx.ellipse(1.0, 1.4, b.width * 0.5, b.depth * 0.5, 0, 0, Math.PI * 2);
      ctx.fill();
      Sprites.setScale(1 / view.s);
      Sprites.drawBuilding(ctx, b.kind, p, b.width, b.depth);
      if (!isS0 && p.hurt > 0) hurtFlash(Math.max(b.width, b.depth) * 0.55, p.hurt);
      // a building shows its life once it has lost some, as a unit does; a
      // tower shows it on its own outer ring instead
      const tower = b.kind === 'energy_tower' || b.kind === 'research_center';
      if (!isS0 && !tower && b.L[s[0]] < b.maxLife) {
        bars.push([b.x, b.z, Math.max(b.width, b.depth) * 0.55, b.L[s[0]], b.maxLife, b.team, true]);
      }
    }
  }

  function hurtFlash(r, k) {
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 0.55 * k;
    const g = ctx.createRadialGradient(0, 0, 0, 0, 0, r);
    g.addColorStop(0, 'rgba(255,255,255,0.9)');
    g.addColorStop(1, 'rgba(255,255,255,0)');
    ctx.fillStyle = g;
    ctx.beginPath();
    ctx.arc(0, 0, r, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();
  }

  const AIR_SHADOW = [0.10, -0.16];
  // Only 2D icons grow at distant zooms. Hold the formation fit at S(0),
  // easing back to native size over one fight second.
  function unitScale(o, time = tau) {
    if (!camera) return Math.max(1, Math.min(1.6, 2.2 / view.s));
    const fit = o.fit3d ?? 1;
    return fit === 1 ? 1 : fit + (1 - fit) * Sprites.ease(time / TPS);
  }

  // Compute once per round on first use of 3D, even if entered mid-fight.
  // Keep recorded centres and facings. The most constrained member sets
  // the common, uniform fit at all the formation's opening positions.
  function fitFormations() {
    const probe = new Scene3D.Rig(), scales = new Map();
    for (const u of units) {
      if (u.from !== 0 || u.formation == null) continue;
      const box = OpeningView.boundsOf(opening, u.formation);
      if (!box) continue;
      const s = unitAt(u, 0);
      const ug = !u.air && u.underground ? undergroundState(u, 0, s) : null;
      const p = unitPose(u, s, ug, 0);
      const limit = Models3D.fit(probe, u, p, s.x, s.z, box);
      scales.set(u.formation, Math.min(scales.get(u.formation) ?? 1, limit));
    }
    for (const f of opening.formations) {
      let scale = f.source != null ? (scales.get(f.source) ?? 1) : 1;
      if (f.stance) {
        for (const m of OpeningView.membersAt(f, f.stance)) {
          const p = ghostUnitPose(f, m);
          scale = Math.min(scale, Models3D.fit(probe, m.m, p, m.x, m.z, f.stance));
        }
      }
      f.fit3d = scale;
      if (f.source != null) scales.set(f.source, scale);
    }
    for (const u of units) {
      if (u.from === 0) u.fit3d = scales.get(u.formation) ?? 1;
    }
    opening.sized3d = true;
  }
  // Distance-anchored earthen chevron trench left behind a moving burrowed
  // Sandworm or Larva (after efx_2023_sandworm_move_01 / _move_02), fading out
  // over 2.5 seconds of travel.
  function drawUndergroundWakes() {
    const maxAgeTicks = 2.5 * TPS;
    for (const u of units) {
      if (u.air || !u.underground) continue;
      const big = unitScale(u);
      const cur = unitAt(u, tau);
      for (const sp of u.spans) {
        if (!sp.V || tau < sp.from) continue;
        const tEnd = Math.min(Math.floor(tau), sp.to);
        const tStart = Math.max(sp.from, Math.floor(tau - maxAgeTicks));
        let lastBucket = -1;
        for (let t = tStart; t <= tEnd; t++) {
          const i = t - sp.from;
          if (sp.V[i] !== 3) continue;
          const rig = unitRigAt(u, t);
          if (!rig.wakeStep) continue;
          const step = rig.wakeStep;
          const wScale = rig.wakeScale;
          const d = sp.D[i];
          const bucket = Math.floor(d / step);
          if (bucket === lastBucket) continue;
          lastBucket = bucket;
          const movedIn = i > 0 ? d - sp.D[i - 1] : 0;
          const movedOut = i + 1 < sp.n ? sp.D[i + 1] - d : 0;
          if (movedIn < 0.05 && movedOut < 0.05) continue;
          const appear = cur && cur.span === sp && cur.visibility === 3
            ? Math.max(0, Math.min(1, (cur.walk - d - step * 0.45) / (step * 0.65)))
            : 1;
          if (appear <= 0.04) continue;
          const age = tau - t;
          const fade = Math.max(0, 1 - age / maxAgeTicks) * appear;
          if (fade <= 0.04) continue;
          const T = TEAMS[teamAt(u, t)] || TEAMS[0];
          place(sp.X[i], sp.Z[i], sp.B[i], big * wScale);
          ctx.save();
          ctx.globalAlpha = 0.72 * fade;
          ctx.fillStyle = '#241e18';
          ctx.beginPath();
          ctx.ellipse(0, 0, 2.2, 2.8, 0, 0, Math.PI * 2);
          ctx.fill();
          ctx.fillStyle = '#594b3c';
          ctx.strokeStyle = '#14100d';
          ctx.lineWidth = 0.28;
          for (const sx of [-1, 1]) {
            ctx.beginPath();
            ctx.moveTo(sx * 1.1, -1.6);
            ctx.lineTo(sx * 3.9, 1.3);
            ctx.lineTo(sx * 2.5, 2.4);
            ctx.lineTo(sx * 0.7, 0.2);
            ctx.closePath();
            ctx.fill();
            ctx.stroke();
          }
          ctx.globalAlpha = 0.36 * fade;
          ctx.fillStyle = T.accent;
          ctx.beginPath();
          ctx.ellipse(0, -0.2, 0.65, 1.1, 0, 0, Math.PI * 2);
          ctx.fill();
          ctx.restore();
        }
      }
      ctx.globalAlpha = 1;
    }
  }

  function drawRebirths() {
    for (const r of rebirths) {
      const u = ref({ kind: 'unit', id: r.unitId });
      for (const sp of r.spans) {
        if (tau < sp.from || tau >= sp.to + 1) continue;
        const k = Math.floor(tau);
        const i = k - sp.from;
        const f = tau - k;
        const x = lerp(sp.X, i, f, sp.n);
        const z = lerp(sp.Z, i, f, sp.n);
        const y = lerp(sp.Y, i, f, sp.n);
        const progress = sp.duration > 0 ? Math.max(0, Math.min(1, lerp(sp.elapsed, i, f, sp.n) / sp.duration)) : 1;
        const T = TEAMS[sp.team] || TEAMS[0];
        const radius = Math.max(3, (u ? u.radius : 4) * 0.9);
        place(x, z, 0, 1, y);
        ctx.save();
        ctx.globalAlpha = 0.45 + 0.35 * progress;
        ctx.strokeStyle = `rgba(${T.rgb},0.45)`;
        ctx.lineWidth = 0.5;
        ctx.setLineDash([1.6, 1.2]);
        ctx.beginPath();
        ctx.arc(0, 0, radius, 0, Math.PI * 2);
        ctx.stroke();
        ctx.setLineDash([]);
        ctx.strokeStyle = T.light;
        ctx.lineWidth = 0.85;
        ctx.beginPath();
        ctx.arc(0, 0, radius, -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * progress);
        ctx.stroke();
        ctx.restore();
      }
    }
  }

  function causalTechBlend(u, span, techKey, time, fadeSec = 0.3) {
    const key = `${u.originalTeam}:${u.kind}`;
    const techs = activeTechsByTeamKind.get(key);
    if (!techs || !techs.includes(techKey)) return 0;
    const immune = empImmuneTechsByTeamKind.get(key);
    if (immune && immune.includes(techKey)) return 1;
    const tds = u.techDisabled;
    if (!tds || !tds.length) return 1;
    const fadeTicks = Math.max(1, fadeSec * TPS);
    const spanFrom = span ? span.from : 0;
    let lastEnd = -Infinity;
    for (const td of tds) {
      if (td.to < spanFrom) continue;
      if (td.from > time) break;
      if (time <= td.to + 1) {
        return 1 - Sprites.ease((time - td.from) / fadeTicks);
      }
      lastEnd = td.to + 1;
    }
    if (lastEnd > -Infinity) {
      return Sprites.ease((time - lastEnd) / fadeTicks);
    }
    return 1;
  }

  function altitudeState(u, s, time) {
    const trs = u.flyTransitions;
    if (!trs || !trs.length) {
      const y = s.air ? s.y : 0;
      return { y, flyBlend: s.air ? 1 : 0 };
    }
    const airH = 70;
    for (const tr of trs) {
      if (time >= tr.from && time < tr.to) {
        const phase = Sprites.ease((time - tr.from) / Math.max(1, tr.duration));
        const flyBlend = tr.kind === 'ascend' ? phase : 1 - phase;
        return { y: airH * flyBlend, flyBlend };
      }
    }
    const y = s.air ? s.y : 0;
    return { y, flyBlend: s.air ? 1 : 0 };
  }

  function unitMode(u, s, time) {
    const sideArm = u.skills.find((sk) => sk.weapon_mode === 'side_arm');
    const dualRanged = Boolean(sideArm);
    for (const pre of u.preemptive) {
      if (time >= pre.from && time <= pre.to + 1) {
        const sk = u.skillsBySlot.get(pre.slot);
        const mode = sk?.kind === 'suicide' ? 'suicide_charge' : (sk?.melee ? 'melee' : 'preemptive');
        const duration = pre.ready_tick != null
          ? (pre.ready_tick - pre.from)
          : (pre.duration_ticks ?? 1.5 * TPS);
        const modeBlend = duration > 0
          ? Math.max(0, Math.min(1, (time - pre.from) / duration))
          : 1;
        return { mode, modeBlend, dualRanged };
      }
    }
    if (sideArm) {
      const techOff = !sideArm.emp_immune
        && (u.techDisabled?.some((sp) => time >= sp.from && time <= sp.to + 1) ?? false);
      const disabled = techOff || u.skillStates.some(
        (ss) => ss.slot === sideArm.slot && (ss.status === 'disabled' || ss.status === 'lock') && time >= ss.from && time <= ss.to + 1,
      );
      if (!disabled) return { mode: 'dual', modeBlend: 1, dualRanged: true };
    }
    if (u.customStates && u.customStates.length) {
      for (const cs of u.customStates) {
        if (cs.machine !== 'siege_mode_fsm') continue;
        if (time >= cs.from && time < cs.to + 1) {
          if (cs.state === 'entrenched') return { mode: 'siege', modeBlend: 1, dualRanged };
          if (cs.state === 'unpacking') {
            const blend = 1 - Math.max(0, Math.min(1, (time - cs.from) / Math.max(1, cs.to - cs.from + 1)));
            return { mode: 'siege_unpack', modeBlend: blend, dualRanged };
          }
          break;
        }
      }
    } else if (s?.siege) {
      return { mode: 'siege', modeBlend: 1, dualRanged };
    }
    return { mode: 'default', modeBlend: 0, dualRanged };
  }

  function unitPose(u, s, ug, time, altInfo = null) {
    const p = resetPose(s.team, time);
    p.facing = rad(s.body);
    p.turret = rad(s.turret - s.body);
    p.speed = s.speed;
    p.walk = s.walk + u.id * 1.7;
    p.attacking = s.motion === 2;
    p.life = s.maxLife > 0 ? s.life / s.maxLife : 1;
    p.stance = s.stance;
    p.seed = u.id;
    const modeInfo = unitMode(u, s, time);
    p.mode = modeInfo.mode;
    p.modeBlend = modeInfo.modeBlend;
    p.dualRanged = Boolean(modeInfo.dualRanged);
    const attackModeTech = visualsRoot?.units?.[u.kind]?.attack_mode_tech || (u.kind === 'scorpion' ? 'siege_mode' : null);
    p.attackMode = attackModeTech ? causalTechBlend(u, s.span, attackModeTech, time, 0.3) : 0;
    const resolvedAlt = altInfo || altitudeState(u, s, time);
    p.flyBlend = resolvedAlt.flyBlend;
    p.altitude = resolvedAlt.y;
    p.emp = Boolean(s.emp);
    p.invincible = Boolean(u.buffs?.some((b) => (
      visualsRoot?.buffs?.[b.key]?.vfx?.params?.shader === 'invincible' || b.key === 'scorching_charge'
    ) && time >= b.from && time <= b.to + 1));
    if (ug) {
      p.burrow = ug.burrow;
      p.emerge = ug.emerge;
      p.underground = ug.underground;
      p.crater = 1;
    }
    if (s.active && time <= LAST) {
      weaponState(u, time, p, s.span);
    }
    if (s.span.weaponRotations.length) {
      const clamped = Math.min(Math.max(time, s.span.from), s.span.to);
      const k = Math.floor(clamped);
      const i = Math.min(Math.max(k - s.span.from, 0), s.span.n - 1);
      const f = Math.min(Math.max(clamped - (s.span.from + i), 0), 1);
      const wrMap = new Map();
      for (const wr of s.span.weaponRotations) {
        wrMap.set(wr.weaponIndex, rad(angle(wr.rot, i, f, s.span.n) - s.body));
      }
      p.weaponRotations = wrMap;
      if (!s.span.R && u.kind !== 'wraith') {
        const active = p.fireWeapon != null && wrMap.has(p.fireWeapon)
          ? wrMap.get(p.fireWeapon)
          : wrMap.values().next().value;
        if (active != null) p.turret = active;
      }
    }
    return p;
  }
  function openingUnitPose(u, s) {
    const p = resetPose(s.team, 0);
    p.facing = rad(s.body);
    p.turret = rad(s.turret - s.body);
    p.seed = u.id;
    const modeInfo = unitMode(u, s, 0);
    p.mode = modeInfo.mode;
    p.modeBlend = 0;
    p.dualRanged = Boolean(modeInfo.dualRanged);
    if (unitRigAt(u, 0).underground) p.crater = 1;
    return p;
  }
  function drawUnits(air, bars, isS0 = false) {
    const drawStatusOverlays = (u, s, p, alt, big, opacity) => {
      if (isS0) return;
      if (p.invincible) {
        const pulse = 0.72 + 0.28 * Math.sin(p.t * 14 + u.id);
        place(s.x, s.z, s.body, big, alt);
        ctx.save();
        ctx.globalCompositeOperation = 'lighter';
        ctx.globalAlpha = 0.75 * pulse * opacity;
        ctx.strokeStyle = '#ffd15c';
        ctx.lineWidth = 0.75;
        ctx.beginPath();
        ctx.arc(0, 0, u.radius * 1.18, 0, Math.PI * 2);
        ctx.stroke();
        ctx.globalAlpha = 0.22 * pulse * opacity;
        ctx.fillStyle = '#ff9f2e';
        ctx.beginPath();
        ctx.arc(0, 0, u.radius * 1.05, 0, Math.PI * 2);
        ctx.fill();
        ctx.restore();
      }
      if (p.emp) {
        const phase = Math.floor(p.t * 18) + u.id * 7;
        place(s.x, s.z, 0, big, alt);
        ctx.save();
        ctx.globalCompositeOperation = 'lighter';
        ctx.globalAlpha = 0.65 * opacity;
        ctx.strokeStyle = '#6fe7ff';
        ctx.lineWidth = 0.4;
        const r = u.radius * 1.12;
        for (let k = 0; k < 2; k++) {
          const a0 = ((phase * 1.3 + k * 3.1) % (Math.PI * 2));
          ctx.beginPath();
          ctx.arc(0, 0, r, a0, a0 + 0.85);
          ctx.stroke();
        }
        ctx.restore();
      }
    };
    const drawOne = (u, s, ug, altInfo) => {
      const big = unitScale(u, isS0 ? 0 : tau);
      const p = isS0 ? openingUnitPose(u, s) : unitPose(u, s, ug, tau, altInfo);
      // a unit fades out over the tick its current life span dies in
      const diedHere = !isS0 && u.deaths.some((d) => d.tick >= s.span.to && d.tick <= s.span.to + 1);
      const dying = diedHere && tau > s.span.to ? 1 - (tau - s.span.to) : 1;
      const birth = isS0 ? null : SpawnEffects.state(u.spawn, u.from, tau, TPS);
      const opacity = dying * (birth ? birth.opacity : 1), bodySize = big * (birth ? birth.scale : 1);
      if (birth) {
        place(s.x, s.z); ctx.globalAlpha = 1;
        SpawnEffects.draw(ctx, birth, u.radius * big, air, TEAMS[s.team], view.s, u.id);
      }
      const alt = altInfo ? altInfo.y : (air ? s.y : 0);
      const ctrlProg = isS0 ? -1 : controlProgressAt(u, tau);
      if (camera) {
        Models3D.draw(renderer.rig, u, p, s.x, s.z, alt, p.facing, bodySize, view.s, opacity);
        drawStatusOverlays(u, s, p, alt, bodySize, opacity);
        if (s.shield > 0) {
          place(s.x, s.z, s.body, bodySize, alt);
          ctx.strokeStyle = TEAMS[s.team].light;
          ctx.lineWidth = .55;
          ctx.beginPath();
          ctx.arc(0, 0, u.radius * 1.15, 0, 2 * Math.PI);
          ctx.stroke();
        }
        if (!isS0 && (s.life < s.maxLife || ctrlProg >= 0)) {
          bars.push([s.x, s.z, u.radius * big, s.life, s.maxLife, s.team, false, alt + u.radius * big, ctrlProg]);
        }
        return;
      }
      if (air) {
        // its shadow on the ground, cast away from the sun by its height
        place(s.x + alt * AIR_SHADOW[0], s.z + alt * AIR_SHADOW[1], s.body, bodySize);
        ctx.globalAlpha = 0.24 * opacity;
        ctx.fillStyle = '#000';
        ctx.beginPath();
        // a flyer with a sprite casts the size its sprite is drawn; one
        // without, a cross the size of its collision
        const size = Sprites.SIZE[u.kind];
        if (size) {
          ctx.ellipse(0, 0, size[0] * 0.42, size[1] * 0.42, 0, 0, Math.PI * 2);
        } else {
          ctx.ellipse(0, -1, u.radius * 0.45, u.radius * 1.3, 0, 0, Math.PI * 2);
          ctx.ellipse(0, 0, u.radius * 1.2, u.radius * 0.35, 0, 0, Math.PI * 2);
        }
        ctx.fill();
      } else if (!ug) {
        place(s.x, s.z, s.body, bodySize);
        ctx.globalAlpha = 0.14 * opacity;
        ctx.fillStyle = '#000';
        ctx.beginPath();
        ctx.ellipse(0.4, 0.6, u.radius * 0.75, u.radius * 0.85, 0, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.globalAlpha = opacity;
      place(s.x, s.z, s.body, bodySize);
      Sprites.setScale(1 / (view.s * bodySize));
      Sprites.drawUnit(ctx, u.kind, p, u.radius, u.level);
      drawStatusOverlays(u, s, p, 0, bodySize, opacity);
      if (!isS0 && p.hurt > 0) hurtFlash(u.radius * 0.9, p.hurt);
      if (s.shield > 0) {
        ctx.globalAlpha = 0.5 * opacity;
        ctx.strokeStyle = `rgba(${TEAMS[s.team].rgb},0.9)`;
        ctx.lineWidth = 0.35;
        ctx.beginPath();
        ctx.arc(0, 0, u.radius * 1.15, 0, Math.PI * 2);
        ctx.stroke();
      }
      ctx.globalAlpha = 1;
      if (!isS0 && (s.life < s.maxLife || ctrlProg >= 0)) {
        bars.push([s.x, s.z, u.radius * big, s.life, s.maxLife, s.team, false, 0, ctrlProg]);
      }
    };

    const under = [], above = [];
    for (const u of units) {
      if (isS0 && u.from !== 0) continue;
      const s = unitAt(u, tau);
      if (!s) continue;
      const altInfo = isS0
        ? { y: s.air ? s.y : 0, flyBlend: s.air ? 1 : 0 }
        : altitudeState(u, s, tau);
      const inAirPass = u.flyTransitions && u.flyTransitions.length ? altInfo.y > 0.5 : s.air;
      if (inAirPass !== air || !inView(u.kind, s.x, s.z, altInfo.y, unitScale(u, isS0 ? 0 : tau))) continue;
      const ug = !isS0 && !air && u.underground ? undergroundState(u, tau, s) : null;
      const inUnder = ug && (ug.underground > 0.5 || ug.burrow > 0.78 || (ug.emerge >= 0 && ug.emerge < 0.25));
      if (inUnder) under.push([u, s, ug, altInfo]);
      else above.push([u, s, ug, altInfo]);
    }
    for (const [u, s, ug, altInfo] of under) drawOne(u, s, ug, altInfo);
    for (const [u, s, ug, altInfo] of above) drawOne(u, s, ug, altInfo);
  }

  function ghostUnitPose(f, member) {
    const m = member.m;
    const p = resetPose(f.team, 0);
    p.facing = rad(member.body);
    p.turret = rad(member.turret - member.body);
    p.seed = m.id;
    return p;
  }
  function drawGhostUnit(f, member, level, alpha) {
    if (alpha <= 0) return;
    const big = unitScale(f, 0);
    const m = member.m;
    const p = ghostUnitPose(f, member);
    if (camera) {
      Models3D.draw(renderer.rig, { ...m, level }, p, member.x, member.z, m.air ? member.y : 0,
        p.facing, big, view.s, alpha);
      return;
    }
    ctx.save();
    ctx.globalAlpha = alpha;
    place(member.x, member.z, member.body, big);
    Sprites.setScale(1 / (view.s * big));
    Sprites.drawUnit(ctx, m.kind, p, m.radius, level);
    ctx.restore();
  }
  function drawGhostBuilding(rc, x, z, alpha) {
    if (alpha <= 0) return;
    const p = resetPose(rc.team, 0);
    p.life = 1;
    const segW = rc.segmentOffsets.length > 1 ? 8 : rc.w;
    const segD = rc.segmentOffsets.length > 1 ? 8 : rc.d;
    if (camera) {
      Models3D.draw(renderer.rig, { kind: rc.kind, width: segW, depth: segD }, p, x, z, 0,
        rad(rc.facing), 1, view.s, alpha);
      return;
    }
    ctx.save();
    ctx.globalAlpha = alpha;
    place(x, z, rc.facing);
    Sprites.setScale(1 / view.s);
    Sprites.drawBuilding(ctx, rc.kind, p, segW, segD);
    ctx.restore();
  }
  function openingHelpers() {
    return {
      place,
      sx: (x, z) => project(x, z).x,
      sy: (z, x) => project(x, z).y,
      scale: view.s,
      teams: TEAMS,
      ui: HudFrame.uiScale(naturalFitScale()),
      unit: drawGhostUnit,
      building: drawGhostBuilding,
    };
  }

  // Resolves a projectile's visual appearance through the 5-layer ModPack visual resolver.
  function projectileLookFor(by, skillKey, tick) {
    const res = resolveEntitySkillVisual(by, skillKey || 'main', 'projectile', tick);
    return normalizeProjectileLook(res.vfx);
  }

  function drawDualFlameStream(p, look) {
    const impact = p.gone?.tick ?? p.to;
    const afterglowSec = look.params?.afterglow_s ?? 0.15;
    const lookbackSec = look.params?.lookback_s ?? 0.3;
    const fade = 1 - Math.max(0, tau - impact) / (afterglowSec * TPS);
    if (tau < p.from - 1 || fade <= 0) return;
    const front = Math.min(tau, impact);
    const back = Math.max(p.from - 1, front - lookbackSec * TPS * fade);
    for (let nozzle = 0; nozzle < p.mounts.length; nozzle++) {
      const head = projectileAt(p, front, nozzle);
      const tail = projectileAt(p, back, nozzle);
      drawFlamePuffs(head, tail, look, p.id * 13 + nozzle, fade);
    }
  }

  function has3dSentryMissile() {
    if (!has3dRuntime || typeof Models3D === 'undefined') return false;
    return Boolean(Models3D.resolve?.({ kind: 'sentry_missile' }) || Models3D.structures?.has?.('sentry_missile'));
  }

  function drawSentryMissiles3D() {
    if (!camera || !has3dSentryMissile()) return;
    for (const p of projectiles.values()) {
      if (p.kind !== 'missile') continue;
      if (tau < p.from - 1 || tau > p.to + 2) continue;
      const head = projectileAt(p, tau);
      if (!head) continue;
      const [back, facing] = flight(p, head, 0.6 / TPS);
      const horiz = Math.hypot(head.x - back.x, head.z - back.z);
      const dy = head.y - back.y;
      const pose = resetPose(p.team);
      pose.pitch = horiz > 1e-4 || Math.abs(dy) > 1e-4 ? Math.atan2(dy, Math.max(1e-4, horiz)) : 0;
      Models3D.draw(renderer.rig, { kind: 'sentry_missile' }, pose, head.x, head.z, head.y, rad(facing), 1, view.s);
    }
  }

  function drawProjectiles() {
    const sentry3d = camera && has3dSentryMissile();
    for (const p of projectiles.values()) {
      const look = projectileLookFor(p.by, p.skillKey, tau);
      if (look.preset === 'custom:mechabellum/vulcan_dual_flame' && p.mounts && p.mounts.length > 1) {
        drawDualFlameStream(p, look);
        continue;
      }
      if (tau < p.from - 1 || tau > p.to + 2) continue;
      const head = projectileAt(p, tau);
      if (!head) continue;
      if (p.kind === 'missile') {
        // a Sentry Missile is its own projectile: drawn along its flight,
        // over the smoke it trails
        const [back, facing] = flight(p, head, 0.6 / TPS);
        screen();
        ctx.save();
        ctx.lineCap = 'round';
        const start = project(back.x, back.z, back.y), end = project(head.x, head.z, head.y);
        const g = ctx.createLinearGradient(start.x, start.y, end.x, end.y);
        g.addColorStop(0, 'rgba(160,160,160,0)');
        g.addColorStop(1, 'rgba(200,200,200,0.5)');
        ctx.strokeStyle = g;
        ctx.lineWidth = Math.max(1.2, 1.6 * view.s);
        ctx.beginPath();
        ctx.moveTo(start.x, start.y);
        ctx.lineTo(end.x, end.y);
        ctx.stroke();
        ctx.restore();
        if (!sentry3d) {
          const pose = resetPose(p.team);
          placeAlongFlight(head, back, facing);
          Sprites.setScale(1 / view.s);
          Sprites.drawUnit(ctx, 'sentry_missile', pose, 1);
        }
        continue;
      }
      // a shot in the air casts a shadow, away from the sun by its height
      if (head.y > 1) {
        place(head.x + head.y * AIR_SHADOW[0], head.z + head.y * AIR_SHADOW[1]);
        ctx.globalAlpha = 0.2;
        ctx.fillStyle = '#000';
        ctx.beginPath();
        ctx.arc(0, 0, Math.max(0.5, (look.length || look.size || look.head * 2) * 0.4), 0, Math.PI * 2);
        ctx.fill();
        ctx.globalAlpha = 1;
      }
      SHOT_STYLES[look.style](p, head, look);
    }
  }

  // Where a shot was `ago` seconds since, and the facing it flies on.
  // Never snaps to 0° North when horizontal delta is zero (launch tick or vertical climb).
  function flight(p, head, ago, atTau = tau) {
    const back = projectileAt(p, Math.max(p.from - 1, atTau - ago * TPS)) || head;
    let dx = head.x - back.x;
    let dz = head.z - back.z;
    if (dx * dx + dz * dz < 1e-6) {
      const endTick = p.gone ? p.gone.tick : p.to;
      const ahead = projectileAt(p, Math.min(endTick, atTau + Math.max(0.5, ago * TPS)));
      if (ahead) {
        dx = ahead.x - head.x;
        dz = ahead.z - head.z;
      }
    }
    if (dx * dx + dz * dz < 1e-6 && p.end && p.launch) {
      dx = p.end.x - p.launch.x;
      dz = p.end.z - p.launch.z;
    }
    if (dx * dx + dz * dz < 1e-6 && p.n > 1) {
      dx = p.X[p.n - 1] - p.X[0];
      dz = p.Z[p.n - 1] - p.Z[0];
    }
    const facing = dx * dx + dz * dz >= 1e-6
      ? (Math.atan2(dx, dz) * 1800) / Math.PI
      : (p.launchHeading ?? 0);
    return [back, facing];
  }

  // Orients a projectile glyph strictly along its projected 3D flight tangent
  // when in 3D orbit view (so climbing/diving missiles pitch along their trail),
  // or by world heading in 2D top-down view.
  function placeAlongFlight(head, back, fallbackFacing) {
    if (!camera) return place(head.x, head.z, fallbackFacing, 1, head.y);
    const pH = project(head.x, head.z, head.y);
    const pB = project(back.x, back.z, back.y);
    const sdx = pH.x - pB.x;
    const sdy = pH.y - pB.y;
    if (sdx * sdx + sdy * sdy > 0.25) {
      const a = Math.atan2(sdx, -sdy);
      const k = view.s * view.dpr;
      const cos = Math.cos(a) * k;
      const sin = Math.sin(a) * k;
      ctx.setTransform(cos, sin, -sin, cos, pH.x * view.dpr, pH.y * view.dpr);
      return;
    }
    place(head.x, head.z, fallbackFacing, 1, head.y);
  }
  function streak(from, to, colour, tail, width, alpha = 1) {
    screen();
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = alpha;
    ctx.lineCap = 'round';
    const start = project(from.x,from.z,from.y), end = project(to.x,to.z,to.y);
    const g = ctx.createLinearGradient(start.x,start.y,end.x,end.y);
    g.addColorStop(0, tail);
    g.addColorStop(1, colour);
    ctx.strokeStyle = g;
    ctx.lineWidth = Math.max(1, width * view.s);
    ctx.beginPath();
    ctx.moveTo(start.x,start.y);
    ctx.lineTo(end.x,end.y);
    ctx.stroke();
    ctx.restore();
  }
  // A trail of smoke puffs behind a shot, older puffs wider and fainter.
  function smokeTrail(p, head, scale) {
    for (let j = 1; j <= 5; j++) {
      const at = projectileAt(p, Math.max(p.from - 1, tau - j * 1.6));
      if (!at || at === head) continue;
      place(at.x,at.z,0,1,at.y);
      ctx.globalAlpha = 0.16 * (1 - j / 6);
      ctx.fillStyle = '#c8c8c8';
      ctx.beginPath();
      ctx.arc(0, 0, scale * (0.8 + j * 0.45), 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
  }
  function drawFlamePuffs(head, tail, look, seed, fade = 1) {
    const rnd = random(seed + Math.floor(tau * 3));
    for (let j = 0; j < 6; j++) {
      const f = j / 6;
      const x = head.x + (tail.x - head.x) * f + (rnd() - 0.5) * look.size * 0.3;
      const z = head.z + (tail.z - head.z) * f + (rnd() - 0.5) * look.size * 0.3;
      place(x,z,0,1,head.y+(tail.y-head.y)*f);
      Sprites.glow(ctx, 0, 0, look.size * (0.5 + f * 0.6), j < 2 ? '#fff1b0' : look.colour, 0.75 * (1 - f * 0.7) * fade);
    }
  }
  const SHOT_STYLES = {
    bolt(p, head, look) {
      const [tail] = flight(p, head, look.trail / 40 / TPS);
      const far = look.tail ? look.tail.replace('#', '') : null;
      streak(tail, head, look.colour, far ? `rgba(${parseInt(far.slice(0, 2), 16)},${parseInt(far.slice(2, 4), 16)},${parseInt(far.slice(4, 6), 16)},0)` : 'rgba(255,255,255,0)', look.width);
      if (look.tail) streak(tail, head, look.tail, 'rgba(255,255,255,0)', look.width * 0.45, 0.8);
      place(head.x,head.z,0,1,head.y);
      Sprites.glow(ctx, 0, 0, look.head * 3, look.core || look.colour, 1);
      ctx.fillStyle = '#ffffff';
      ctx.beginPath();
      ctx.arc(0, 0, look.head * 0.5, 0, Math.PI * 2);
      ctx.fill();
    },
    shell(p, head, look) {
      const [tail, facing] = flight(p, head, 0.25);
      if (look.smoke) smokeTrail(p, head, look.smoke);
      streak(tail, head, look.sparks, 'rgba(255,255,255,0)', 0.35);
      placeAlongFlight(head, tail, facing);
      Sprites.glow(ctx, 0, 0, look.head * 2.4, look.colour, 0.9);
      ctx.fillStyle = '#3a3f47';
      ctx.beginPath();
      ctx.ellipse(0, 0, look.head * 0.32, look.head * 0.62, 0, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = look.colour;
      ctx.beginPath();
      ctx.ellipse(0, -look.head * 0.3, look.head * 0.2, look.head * 0.25, 0, 0, Math.PI * 2);
      ctx.fill();
    },
    missile(p, head, look) {
      const [tail, facing] = flight(p, head, 0.3);
      smokeTrail(p, head, look.smoke);
      const L = look.length, W = look.width;
      placeAlongFlight(head, tail, facing);
      Sprites.glow(ctx, 0, L * 0.55, W * 2.2, look.flame, 0.9);
      ctx.fillStyle = '#d9dde3';
      ctx.strokeStyle = '#0a0c0f';
      ctx.lineWidth = 0.12;
      ctx.beginPath();
      ctx.moveTo(0, -L / 2);
      ctx.lineTo(W / 2, -L / 2 + W);
      ctx.lineTo(W / 2, L / 2);
      ctx.lineTo(-W / 2, L / 2);
      ctx.lineTo(-W / 2, -L / 2 + W);
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = TEAMS[p.team] ? TEAMS[p.team].accent : '#888';
      ctx.fillRect(-W / 2, -L / 2 + W, W, W * 0.5);
      ctx.fillStyle = '#3a3f47';
      for (const s of [-1, 1]) {
        ctx.beginPath();
        ctx.moveTo(s * W / 2, L / 2 - W);
        ctx.lineTo(s * W * 1.1, L / 2);
        ctx.lineTo(s * W / 2, L / 2);
        ctx.closePath();
        ctx.fill();
      }
    },
    flame(p, head, look) {
      const [tail] = flight(p, head, FLAME_LOOKBACK_SECONDS);
      drawFlamePuffs(head, tail, look, p.id * 13);
    },
    orb(p, head, look) {
      const [tail] = flight(p, head, 0.15);
      streak(tail, head, look.ring, 'rgba(255,255,255,0)', look.size * 0.25, 0.7);
      place(head.x,head.z,0,1,head.y);
      Sprites.glow(ctx, 0, 0, look.size * 1.4, look.colour, 0.9);
      ctx.strokeStyle = look.ring;
      ctx.lineWidth = Math.max(0.15, look.size * 0.06);
      ctx.beginPath();
      ctx.arc(0, 0, look.size * 0.45, tau * 0.7, tau * 0.7 + Math.PI * 1.4);
      ctx.stroke();
      ctx.fillStyle = '#ffffff';
      ctx.beginPath();
      ctx.arc(0, 0, look.size * 0.18, 0, Math.PI * 2);
      ctx.fill();
    },
  };

  function shieldAt(sh, tau2) {
    const s = slot(sh, tau2);
    if (!s) return null;
    const [i, f] = s;
    return {
      x: lerp(sh.X, i, f, sh.n), z: lerp(sh.Z, i, f, sh.n), r: lerp(sh.Rad, i, f, sh.n),
      e: sh.E[i], max: sh.Emax[i], active: sh.Act[i] > 0,
    };
  }

  function drawShields() {
    for (const sh of shields) {
      const s = shieldAt(sh, tau);
      if (!s) continue;
      const T = TEAMS[sh.team] || TEAMS[0];
      const frac = s.max > 0 ? Math.max(0, Math.min(1, s.e / s.max)) : 0;
      if (sh.source === 'contraption') {
        place(s.x, s.z);
        Sprites.setScale(1 / view.s);
        Sprites.shieldGenerator(ctx, T, tau / TPS);
      }
      screen();
      const {x:cx,y:cy} = project(s.x,s.z);
      if (camera) {
        ctx.save();
        ctx.translate(cx,cy);
        ctx.scale(1,camera.rise);
        ctx.translate(-cx,-cy);
      }
      const r = s.r * view.s;
      ctx.save();
      if (!s.active) {
        ctx.setLineDash([6, 6]);
        ctx.strokeStyle = `rgba(${T.rgb},0.3)`;
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.arc(cx, cy, r, 0, Math.PI * 2);
        ctx.stroke();
        ctx.restore();
        if (camera) ctx.restore();
        continue;
      }
      const g = ctx.createRadialGradient(cx, cy, r * 0.2, cx, cy, r);
      g.addColorStop(0, `rgba(${T.rgb},0.02)`);
      g.addColorStop(0.85, `rgba(${T.rgb},${0.05 + 0.07 * frac})`);
      g.addColorStop(1, `rgba(${T.rgb},${0.12 + 0.16 * frac})`);
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.fill();
      // the hexagonal skin
      ctx.clip();
      ctx.strokeStyle = `rgba(${T.rgb},${0.05 + 0.06 * frac})`;
      ctx.lineWidth = 1;
      const hex = 7 * view.s;
      if (hex > 4) {
        ctx.beginPath();
        const h = hex * Math.sqrt(3) / 2;
        for (let row = -Math.ceil(r / h) - 1; row <= Math.ceil(r / h) + 1; row++) {
          for (let col = -Math.ceil(r / (hex * 3)) - 1; col <= Math.ceil(r / (hex * 3)) + 1; col++) {
            const hx = cx + col * hex * 3 + (row % 2 ? hex * 1.5 : 0);
            const hy = cy + row * h;
            for (let k = 0; k < 6; k++) {
              const a = (k * Math.PI) / 3;
              const px = hx + Math.cos(a) * hex;
              const py = hy + Math.sin(a) * hex;
              if (k === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
            }
            ctx.closePath();
          }
        }
        ctx.stroke();
      }
      ctx.restore();
      const shimmer = 0.5 + 0.2 * Math.sin(tau / TPS * 2 + sh.id);
      ctx.strokeStyle = `rgba(${T.rgb},${(0.35 + 0.45 * frac) * shimmer + 0.15})`;
      ctx.lineWidth = Math.max(1, 0.5 * view.s);
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.stroke();
      // energy left, as an arc on the rim
      ctx.strokeStyle = `rgba(${T.rgb},0.9)`;
      ctx.lineWidth = Math.max(2, 0.9 * view.s);
      ctx.beginPath();
      ctx.arc(cx, cy, r + Math.max(3, 1.2 * view.s), -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * frac);
      ctx.stroke();
      if (camera) ctx.restore();
    }
  }

  // ---------------------------------------------------------- the effects
  function burst(x, z, age, life, radius, colour, seed, debris = 0, y = 0) {
    if (age < 0 || age > life) return;
    const k = age / life;
    place(x, z, 0, 1, y);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    const core = radius * (0.4 + 0.8 * Sprites.ease(Math.min(1, k * 3)));
    const g = ctx.createRadialGradient(0, 0, 0, 0, 0, core);
    g.addColorStop(0, `rgba(255,255,240,${1 - k})`);
    g.addColorStop(0.35, colour);
    g.addColorStop(1, 'rgba(0,0,0,0)');
    ctx.globalAlpha = Math.max(0, 1 - k * 1.1);
    ctx.fillStyle = g;
    ctx.beginPath();
    ctx.arc(0, 0, core, 0, Math.PI * 2);
    ctx.fill();
    ctx.globalAlpha = Math.max(0, 0.8 - k);
    ctx.strokeStyle = colour;
    ctx.lineWidth = radius * 0.12 * (1 - k);
    ctx.beginPath();
    ctx.arc(0, 0, radius * (0.6 + 1.6 * k), 0, Math.PI * 2);
    ctx.stroke();
    if (debris) {
      const rnd = random(seed);
      ctx.fillStyle = '#ffd9a0';
      ctx.globalAlpha = Math.max(0, 1 - k);
      for (let i = 0; i < debris; i++) {
        const a = rnd() * Math.PI * 2;
        const v = radius * (1 + rnd() * 2.2);
        const d = v * Sprites.ease(Math.min(1, k * 1.5));
        const sz = radius * 0.06 * (1 + rnd());
        ctx.fillRect(Math.sin(a) * d - sz / 2, -Math.cos(a) * d - sz / 2, sz, sz);
      }
    }
    ctx.restore();
  }

  function smoke(x, z, age, life, radius, seed, y = 0) {
    if (age < 0 || age > life) return;
    const k = age / life;
    const rnd = random(seed + 99);
    place(x, z, 0, 1, y);
    for (let i = 0; i < 5; i++) {
      const a = rnd() * Math.PI * 2;
      const d = radius * 0.6 * rnd() * (0.4 + k);
      const r = radius * (0.5 + 0.9 * k) * (0.6 + rnd() * 0.5);
      ctx.globalAlpha = 0.35 * (1 - k);
      ctx.fillStyle = '#2b2b2e';
      ctx.beginPath();
      ctx.arc(Math.sin(a) * d, -Math.cos(a) * d - k * radius * 0.6, r, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
  }

  // Resolves a beam/control/sweep visual look through the 5-layer ModPack visual resolver.
  function beamLookFor(by, skillKey, pathKind, tick, runtime = null) {
    const res = resolveEntitySkillVisual(by, skillKey || 'main', pathKind || 'laser', tick, runtime);
    return normalizeBeamLook(res.vfx);
  }

  function beam(from, to, age, look, seed) {
    if (age > look.life) return;
    const k = 1 - age / look.life;
    const ax = from.x, az = from.z, bx = to.x, bz = to.z;
    const len = Math.hypot(bx - ax, bz - az);
    const pts = [[ax, az]];
    if (look.style === 'lightning') {
      // a new jag every frame of the arc's life
      const rnd = random(seed * 31 + Math.floor(age * 30));
      const nx = -(bz - az) / (len || 1), nz = (bx - ax) / (len || 1);
      const steps = Math.max(2, Math.round(len / 3));
      for (let i = 1; i < steps; i++) {
        const f = i / steps;
        const off = (rnd() - 0.5) * 2.4;
        pts.push([ax + (bx - ax) * f + nx * off, az + (bz - az) * f + nz * off]);
      }
    }
    pts.push([bx, bz]);
    screen();
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    const path = () => {
      ctx.beginPath();
      pts.forEach(([x,z],i) => {
        const t = i / (pts.length-1);
        const at = project(x,z,(from.y || 0)*(1-t)+(to.y || 0)*t);
        if (i) ctx.lineTo(at.x,at.y);
        else ctx.moveTo(at.x,at.y);
      });
    };
    path();
    ctx.globalAlpha = 0.5 * k;
    ctx.strokeStyle = look.outer;
    ctx.lineWidth = Math.max(2, look.width * view.s);
    ctx.stroke();
    path();
    ctx.globalAlpha = k;
    ctx.strokeStyle = look.inner;
    ctx.lineWidth = Math.max(1, look.width * 0.3 * view.s);
    ctx.stroke();
    if (look.chain) {
      path();
      ctx.setLineDash([Math.max(2, view.s * 1.2), Math.max(2, view.s * 0.8)]);
      ctx.lineDashOffset = -age * 60 * view.s;
      ctx.strokeStyle = look.chain;
      ctx.lineWidth = Math.max(1, look.width * 0.35 * view.s);
      ctx.stroke();
      ctx.setLineDash([]);
    }
    ctx.restore();
    place(bx,bz,0,1,to.y);
    Sprites.glow(ctx, 0, 0, look.width * 2.5, look.end || look.outer, k);
    place(ax,az,0,1,from.y);
    Sprites.glow(ctx, 0, 0, look.width * 1.6, look.outer, k * 0.8);
  }

  // Continuous control beams (`kind: "control_beam"`): driven directly from live
  // skill_states and skill_targets, styled via the 5-layer visual resolver.
  function drawControlBeam(from, to, timeSec, seed, strength = 1, look = null) {
    const beamLook = look || normalizeBeamLook(visualResolver.resolveUnitSkill({ unitKey: '', skillKey: 'main', pathKind: 'control_beam' }).vfx);
    const width = beamLook.width * strength;
    const pulse = 0.82 + 0.18 * Math.sin(timeSec * 14 + seed);
    const start = project(from.x, from.z, from.y || 0);
    const end = project(to.x, to.z, to.y || 0);
    screen();
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.lineCap = 'round';
    ctx.beginPath();
    ctx.moveTo(start.x, start.y);
    ctx.lineTo(end.x, end.y);
    ctx.globalAlpha = 0.42 * pulse;
    ctx.strokeStyle = beamLook.outer;
    ctx.lineWidth = Math.max(3, width * 2.1 * view.s);
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(start.x, start.y);
    ctx.lineTo(end.x, end.y);
    ctx.globalAlpha = 0.92 * pulse;
    ctx.strokeStyle = beamLook.inner;
    ctx.lineWidth = Math.max(1.2, width * 0.45 * view.s);
    ctx.stroke();
    if (beamLook.chain) {
      ctx.beginPath();
      ctx.moveTo(start.x, start.y);
      ctx.lineTo(end.x, end.y);
      ctx.setLineDash([Math.max(3, view.s * 1.6), Math.max(2, view.s * 1.0)]);
      ctx.lineDashOffset = -timeSec * 55 * view.s;
      ctx.globalAlpha = 0.95;
      ctx.strokeStyle = beamLook.chain;
      ctx.lineWidth = Math.max(1.5, width * 0.55 * view.s);
      ctx.stroke();
      ctx.setLineDash([]);
    }
    ctx.restore();
    place(from.x, from.z, 0, 1, from.y || 0);
    Sprites.glow(ctx, 0, 0, width * 2.0, beamLook.emitter_glow || '#1cfefc', 0.85 * pulse);
    place(to.x, to.z, 0, 1, to.y || 0);
    Sprites.glow(ctx, 0, 0, width * 2.8, beamLook.chain || beamLook.outer, 0.8 * pulse);
  }

  // Intersects the 2D ray from `from` to `to` against opposing active energy
  // shields, mirroring native `SweepLaser.Set` (`Utility.CalculatePointOnCricle`).
  function clipToOpposingShield(from, to, ownerTeam, time) {
    const dx = to.x - from.x;
    const dz = to.z - from.z;
    const lenSq = dx * dx + dz * dz;
    if (lenSq < 1e-6) return null;
    let bestT = Infinity;
    let hit = null;
    for (const sh of shields) {
      if (sh.team === ownerTeam) continue;
      const shState = shieldAt(sh, time);
      if (!shState || !shState.active || shState.r <= 0) continue;
      // Only clip if the sweep head enters the shield volume
      const hx = to.x - shState.x;
      const hz = to.z - shState.z;
      if (hx * hx + hz * hz > shState.r * shState.r) continue;
      const fx = from.x - shState.x;
      const fz = from.z - shState.z;
      const b = 2 * (fx * dx + fz * dz);
      const c = fx * fx + fz * fz - shState.r * shState.r;
      const disc = b * b - 4 * lenSq * c;
      if (disc < 0) continue;
      const t = (-b - Math.sqrt(disc)) / (2 * lenSq);
      if (t >= 0 && t <= 1 && t < bestT) {
        bestT = t;
        hit = {
          x: from.x + dx * t,
          z: from.z + dz * t,
          y: (from.y || 0) + ((to.y || 0) - (from.y || 0)) * t,
          shield: shState,
        };
      }
    }
    return hit;
  }

  function drawSweepBeam(from, stroke, targetY, ownerTeam, prog, active, fade, seed, look = null) {
    // Layer 5 runtime physical truth from Timeline (`SweepStroke`) always governs
    // start/end coordinates, sweep width, and shield clipping.
    const sweepLook = look || normalizeBeamLook(visualResolver.resolveUnitSkill({ unitKey: '', skillKey: 'main', pathKind: 'sweep' }).vfx);
    const sx = stroke.start[0] / 100;
    const sz = stroke.start[1] / 100;
    const ex = stroke.end[0] / 100;
    const ez = stroke.end[1] / 100;
    const width = Math.max(4, stroke.width / 100);
    const rawHead = {
      x: sx + (ex - sx) * prog,
      z: sz + (ez - sz) * prog,
      y: targetY,
    };
    const shieldHit = active && !stroke.crosses_shields
      ? clipToOpposingShield(from, rawHead, ownerTeam, tau)
      : null;
    const head = shieldHit || rawHead;
    const pStart = project(sx, sz, targetY);
    const pRawHead = project(rawHead.x, rawHead.z, rawHead.y);
    const pHead = project(head.x, head.z, head.y);
    screen();
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.lineCap = 'round';
    if (!shieldHit) {
      ctx.beginPath();
      ctx.moveTo(pStart.x, pStart.y);
      ctx.lineTo(pRawHead.x, pRawHead.y);
      ctx.globalAlpha = 0.28 * fade;
      ctx.strokeStyle = sweepLook.outer;
      ctx.lineWidth = Math.max(4, width * view.s);
      ctx.stroke();
      ctx.beginPath();
      ctx.moveTo(pStart.x, pStart.y);
      ctx.lineTo(pRawHead.x, pRawHead.y);
      ctx.globalAlpha = 0.62 * fade;
      ctx.strokeStyle = sweepLook.mid;
      ctx.lineWidth = Math.max(2, width * 0.34 * view.s);
      ctx.stroke();
      ctx.beginPath();
      ctx.moveTo(pStart.x, pStart.y);
      ctx.lineTo(pRawHead.x, pRawHead.y);
      ctx.globalAlpha = 0.85 * fade;
      ctx.strokeStyle = sweepLook.inner;
      ctx.lineWidth = Math.max(1, width * 0.12 * view.s);
      ctx.stroke();
    }

    if (active) {
      const pEnd = project(ex, ez, targetY);
      ctx.beginPath();
      ctx.moveTo(pRawHead.x, pRawHead.y);
      ctx.lineTo(pEnd.x, pEnd.y);
      ctx.setLineDash([Math.max(3, 2 * view.s), Math.max(3, 2 * view.s)]);
      ctx.globalAlpha = 0.22;
      ctx.strokeStyle = sweepLook.mid;
      ctx.lineWidth = Math.max(1, 0.7 * view.s);
      ctx.stroke();
      ctx.setLineDash([]);

      const pFrom = project(from.x, from.z, from.y || 0);
      ctx.beginPath();
      ctx.moveTo(pFrom.x, pFrom.y);
      ctx.lineTo(pHead.x, pHead.y);
      ctx.globalAlpha = 0.48;
      ctx.strokeStyle = sweepLook.beam_outer;
      ctx.lineWidth = Math.max(5, 5.4 * view.s);
      ctx.stroke();
      ctx.beginPath();
      ctx.moveTo(pFrom.x, pFrom.y);
      ctx.lineTo(pHead.x, pHead.y);
      ctx.globalAlpha = 0.85;
      ctx.strokeStyle = sweepLook.beam_mid;
      ctx.lineWidth = Math.max(2.5, 2.4 * view.s);
      ctx.stroke();
      ctx.beginPath();
      ctx.moveTo(pFrom.x, pFrom.y);
      ctx.lineTo(pHead.x, pHead.y);
      ctx.globalAlpha = 1;
      ctx.strokeStyle = sweepLook.beam_inner;
      ctx.lineWidth = Math.max(1.2, 0.95 * view.s);
      ctx.stroke();
    }
    ctx.restore();

    if (active) {
      place(head.x, head.z, 0, 1, head.y);
      Sprites.glow(ctx, 0, 0, width * (shieldHit ? 1.55 : 1.35), shieldHit ? sweepLook.shield_color : sweepLook.outer, 0.9);
      Sprites.glow(ctx, 0, 0, width * 0.55, '#ffffff', 0.95);
      const rnd = random(seed * 41 + Math.floor(tau * 4));
      ctx.save();
      ctx.globalCompositeOperation = 'lighter';
      ctx.fillStyle = shieldHit ? '#d4f6ff' : '#ffd6ff';
      for (let k = 0; k < 6; k++) {
        const a = rnd() * Math.PI * 2;
        const d = (0.3 + rnd() * 0.8) * width * 0.7;
        ctx.globalAlpha = 0.75 * (1 - k / 7);
        ctx.fillRect(Math.cos(a) * d - 0.35, Math.sin(a) * d - 0.35, 0.7, 0.7);
      }
      ctx.restore();
      place(from.x, from.z, 0, 1, from.y || 0);
      Sprites.glow(ctx, 0, 0, 6.5, sweepLook.mid, 0.9);
    }
  }

  // Draws continuous state-driven beams that do not emit per-frame damage
  // events (Hacker control beams and Abyss sweeps).
  function drawActiveBeams() {
    const timeSec = tau / TPS;
    const sweepFadeTicks = 0.7 * TPS;
    for (const u of units) {
      const s = unitAt(u, tau);
      // 1. Hacker continuous control beams (`main` 5th middle claw & `multi_control`
      // four side claws), driven from skill_states == 'attack' + skill_targets
      // (covering shields, buildings, and immune targets). When `multi_control`
      // is absent or EMP-disabled, the four side claws also emit converging
      // auxiliary beams onto the main target alongside the center claw.
      if (s && u.hasControlBeams) {
        const kScale = unitScale(u);
        const techOff = u.techDisabled?.some((sp) => tau >= sp.from - 0.5 && tau <= sp.to + 0.5) ?? false;
        const hasExtraGroup = !techOff && u.skills.some((extra) =>
          extra.skill_key === 'multi_control' && !u.skillStates.some(
            (ss) => ss.slot === extra.slot && ss.status === 'disabled' && tau >= ss.from - 0.5 && tau <= ss.to + 0.5,
          ));
        const emitClawBeam = (weaponIndex, slot, skillKey, at, tgtObj, seed, strength) => {
          const mount = Sprites.weaponMuzzles(u.kind, skillKey, weaponIndex, slot, 0)?.[0];
          const from = {
            x: s.x,
            z: s.z,
            y: (s.y || 0) + (camera ? ((mount?.height ?? 24) * kScale) : 0),
          };
          if (mount) {
            const offset = muzzleWorldOffset(mount, s.body, s.turret, weaponRotationAt(s.span, weaponIndex, slot, tau));
            from.x += offset.x * kScale;
            from.z += offset.z * kScale;
          }
          let to = { x: at.x, z: at.z, y: (at.y || 0) + (camera && !at.air ? 3 : 0) };
          if (tgtObj?.what === 'shield') {
            const shState = shieldAt(tgtObj, tau);
            if (shState && shState.r > 0) {
              const dx = to.x - from.x;
              const dz = to.z - from.z;
              const dist = Math.hypot(dx, dz);
              if (dist > shState.r) {
                const k = (dist - shState.r) / dist;
                to = { x: from.x + dx * k, z: from.z + dz * k, y: to.y };
              }
            }
          }
          const ctrlLook = beamLookFor(u, skillKey, 'control_beam', tau);
          drawControlBeam(from, to, timeSec, seed, strength, ctrlLook);
        };
        for (const sk of u.skills) {
          if (sk.kind !== 'control_beam') continue;
          const activeState = u.skillStates.some(
            (ss) => ss.slot === sk.slot && ss.status === 'attack' && tau >= ss.from - 0.5 && tau <= ss.to + 0.5,
          );
          let activeCycle = null;
          if (!activeState) {
            for (let j = u.attackCycles.length - 1; j >= 0; j--) {
              const c = u.attackCycles[j];
              if (c.slot !== sk.slot || c.cancelled) continue;
              if (c.start_tick - 0.5 <= tau && tau <= c.end_tick + 0.5) { activeCycle = c; break; }
            }
          }
          if (!activeState && !activeCycle) continue;
          let tgtRef = null;
          for (const st of u.skillTargets) {
            if (st.slot === sk.slot && tau >= st.from - 0.5 && tau <= st.to + 0.5) { tgtRef = st.target; break; }
          }
          if (!tgtRef) {
            for (const lt of u.skillLockTargets) {
              if (lt.slot === sk.slot && tau >= lt.from - 0.5 && tau <= lt.to + 0.5) { tgtRef = lt.target; break; }
            }
          }
          if (!tgtRef) tgtRef = activeCycle?.target || aimAt(u, tau);
          const tgtObj = ref(tgtRef);
          const at = placeOfObj(tgtObj, tau);
          if (!at) continue;
          const weaponIndex = sk.weapon_indices?.length === 1 ? sk.weapon_indices[0] : (sk.skill_key === 'main' ? 4 : undefined);
          emitClawBeam(weaponIndex, sk.slot, sk.skill_key, at, tgtObj, u.id * 17 + sk.slot, sk.skill_key === 'multi_control' ? 0.85 : 1.15);
          if (sk.skill_key === 'main' && !hasExtraGroup) {
            for (let w = 0; w < 4; w++) {
              emitClawBeam(w, sk.slot, sk.skill_key, at, tgtObj, u.id * 17 + 100 + w, 0.58);
            }
          }
        }
      }

      // 3. Continuous sweeping lasers & ground plasma cuts driven directly from
      // authoritative runtime `AttackCycle.sweep` (SweepStroke) and styled via
      // the 5-layer visual resolver.
      if (u.hasSweeps) {
        for (const cycle of u.attackCycles) {
          const stroke = cycle.sweep;
          if (!stroke) continue;
          const sk = u.skillsBySlot.get(cycle.slot);
          const sweepLook = beamLookFor(u, sk?.skill_key || 'main', 'sweep', tau, {
            sweep: stroke,
            start_tick: cycle.start_tick,
            end_tick: cycle.end_tick,
          });
          const localFadeTicks = (sweepLook.life || 0.7) * TPS;
          const start = (cycle.impact_tick ?? cycle.start_tick) - 0.5;
          const end = (cycle.attacking_end_tick ?? cycle.end_tick) + 0.5;
          if (tau < start || tau > end + localFadeTicks) continue;
          const total = Math.max(1, end - start);
          const prog = Math.max(0, Math.min(1, (tau - start) / total));
          const active = Boolean(s) && tau <= end;
          const fade = tau <= end ? 1 : Math.max(0, 1 - (tau - end) / localFadeTicks);
          const targetObj = cycle.target ? ref(cycle.target) : null;
          const targetY = stroke.targets_air
            ? (placeOfObj(targetObj, cycle.start_tick)?.y ?? (s?.air ? s.y : 0))
            : 0;
          const weaponIdx = sk?.weapon_indices?.[0];
          const mount = s ? Sprites.weaponMuzzles(u.kind, sk?.skill_key || 'main', weaponIdx, cycle.slot, 0)?.[0] : null;
          let emitter;
          if (s) {
            const kScale = unitScale(u);
            emitter = { x: s.x, z: s.z, y: s.air ? s.y : 0 };
            if (mount) {
              const off = muzzleWorldOffset(mount, s.body, s.turret, weaponRotationAt(s.span, weaponIdx, cycle.slot, tau));
              emitter.x += off.x * kScale;
              emitter.z += off.z * kScale;
              if (camera) emitter.y += (mount.height != null ? off.y : -12) * kScale;
            } else if (camera) {
              emitter.y -= 12 * kScale;
            }
          } else {
            emitter = { x: stroke.start[0] / 100, z: stroke.start[1] / 100, y: targetY };
          }
          drawSweepBeam(emitter, stroke, targetY, s ? s.team : teamAt(u, cycle.start_tick), prog, active, fade, u.id * 31 + cycle.start_tick, sweepLook);
        }
      }
    }
  }

  function drawEffects(numbers) {
    const start = firstEvent(tau - LONGEST_EFFECT);
    for (let i = start; i < events.length; i++) {
      const e = events[i];
      if (e.tick > tau + 1) break;
      const age = (tau - e.tick) / TPS;
      switch (e.kind) {
        case 'battle_skill_resolved': {
          if (age < 0 || age > 0.9) break;
          const x = e.x / 100, z = e.z / 100;
          if (e.interrupted_by != null) {
            shieldRipple(e.interrupted_by.id, x, z, age, e.seed);
          } else if (e.radius > 0) {
            const matched = deployments.find((d) => (d.skill_id != null ? d.skill_id === e.skill_id : (d.team === e.team && d.ordinal === e.layout_ordinal)));
            const dedicated = matched && (matched.key === 'orbital_bombardment' || matched.key === 'lightning_storm');
            if (!dedicated) splashRing(x, z, e.radius / 100, age, e.team === 0 ? '#74ceff' : '#ff897c');
          }
          break;
        }
        case 'projectile_removed': {
          if (age < 0) break;
          const x = e.x / 100;
          const z = e.z / 100;
          const y = camera ? (e.y || 0) / 100 : 0;
          if (e.absorbed_by) {
            shieldRipple(e.absorbed_by.id, x, z, age, e.seed, y);
            break;
          }
          if (e.intercepted) { burst(x, z, age, 0.35, 2.5, '#ffffff', e.seed, 6, y); break; }
          const look = projectileLookFor(e.by, e.skillKey, e.tick);
          const impactVfx = look.impact_preset && visualRegistry
            ? visualRegistry.resolveVfx(
              { preset: look.impact_preset, fallback: look.impact_fallback || 'builtin:explosion_ring', params: look.params },
              'builtin:explosion_ring',
            )
            : null;
          const suppressDefaultSplash = Boolean(impactVfx && impactVfx.isCustom);
          if (e.splash > 0 && !suppressDefaultSplash) {
            splashRing(x, z, e.splash, age, splashColour(e.by, e.skillKey, e.tick), y);
          }
          if (impactVfx?.isCustom && typeof impactVfx.handler === 'function') {
            impactVfx.handler(x, z, age, e.seed, e.splash || look.impact_radius || 7, y);
          } else if (impactVfx?.effectivePreset === 'builtin:explosion_ring') {
            const ringRadius = e.splash || look.impact_radius || Math.max(3, look.head * 3.5);
            if (!(e.splash > 0)) {
              splashRing(x, z, ringRadius, age, look.impact_color || look.color, y);
            }
            smoke(x, z, age, 1.4, ringRadius * 0.7, e.seed, y);
            burst(x, z, age, look.impact_life ?? 0.5, ringRadius, look.impact_color || look.color, e.seed, look.impact_sparks ?? 8, y);
          } else if (look.impact_color || look.impact_smoke) {
            if (look.impact_smoke) smoke(x, z, age, 1.6, look.impact_smoke, e.seed, y);
            burst(
              x, z, age,
              look.impact_life ?? 0.5,
              look.impact_radius ?? Math.max(2, look.head * 3.5),
              look.impact_color || look.core || look.color,
              e.seed,
              look.impact_sparks ?? 8,
              y,
            );
          } else if (look.style === 'missile' || look.style === 'shell') {
            const r = look.style === 'missile' ? look.length * 0.7 : look.head * 3.5;
            smoke(x, z, age, 1.4, r, e.seed, y);
            burst(x, z, age, 0.5, r, '#ff9a3a', e.seed, 8, y);
          } else if (look.style === 'orb') {
            burst(x, z, age, 0.45, look.size * 1.4, look.colour, e.seed, 8, y);
          } else if (look.style === 'flame') {
            burst(x, z, age, 0.5, look.size * 0.8, look.colour, e.seed, 6, y);
          } else {
            burst(x, z, age, 0.25, Math.max(1.6, look.head * 2.5), look.core || look.colour, e.seed, 3, y);
          }
          break;
        }
        case 'damage': {
          if (age < 0 || age > 0.9) break;
          if (e.subject == null && e.source) {
            const by = ref(e.source);
            const at = placeOf(e.target, e.tick);
            const from = placeOf(e.source, e.tick);
            const sk = by?.what === 'unit' && e.skill_slot != null ? by.skillsBySlot.get(e.skill_slot) : undefined;
            if (e.spin) {
              const spinRes = resolveEntitySkillVisual(by, sk?.skill_key || 'whirlwind', 'around', e.tick, { radius: e.ring || 0 });
              const ringColor = spinRes.vfx.params?.color || '#ffc46b';
              if (e.whirl && from) {
                if (spinRes.vfx.isCustom && typeof spinRes.vfx.handler === 'function') {
                  spinRes.vfx.handler(from.x, from.z, e.ring || 0, age, e.seed, spinRes.vfx.params);
                } else {
                  whirlwind(from.x, from.z, e.ring || 0, age, e.seed, spinRes.vfx.params);
                }
              }
              if (e.ring && from) splashRing(from.x, from.z, e.ring, age, ringColor);
              break;
            }
            if (sk?.kind === 'sweep') {
              // The sweeping beam itself is drawn continuously by drawActiveBeams;
              // draw a brief burn flash where each target is struck.
              const sweepLook = beamLookFor(by, sk.skill_key, 'sweep', e.tick);
              if (at && age <= 0.3) {
                place(at.x, at.z, 0, 1, at.y || 0);
                Sprites.glow(ctx, 0, 0, 4.5, sweepLook.mid || '#f975ff', 1 - age / 0.3);
              }
            } else if (sk?.kind === 'control_beam') {
              // Control beams are drawn continuously by drawActiveBeams; avoid double-drawing here.
            } else if (by && at && from) {
              const pathKind = sk?.kind || 'direct';
              const resolved = resolveEntitySkillVisual(by, sk?.skill_key || 'main', pathKind, e.tick, {
                from,
                to: at,
                radius: e.ring || 0,
              });
              const isBeamHit = !sk?.melee && (
                sk?.kind === 'laser'
                || resolved.vfx.effectivePreset === 'builtin:beam'
                || resolved.vfx.effectivePreset === 'builtin:lightning'
              );
              if (isBeamHit) {
                const bLook = normalizeBeamLook(resolved.vfx);
                // Channeled multi-weapon laser skills fire from every bound weapon socket simultaneously;
                // direct group lightning (e.g. Raiden [0,1,2] / [3,4]) cycles across all bound weapon indices.
                const multiWeapons = sk?.kind === 'laser' && sk.weapon_indices?.length > 1
                  ? sk.weapon_indices
                  : [e.weapon_index ?? (sk?.weapon_indices?.length === 1
                    ? sk.weapon_indices[0]
                    : (sk?.weapon_indices?.length > 1 ? sk.weapon_indices[e.seed % sk.weapon_indices.length] : undefined))];
                const sp = by.what === 'unit' ? unitSpanNearest(by, e.tick) : null;
                const clamped = sp ? Math.min(Math.max(e.tick, sp.from), sp.to) : e.tick;
                const uState = sp ? unitAt(by, clamped) : null;
                const k = by.what === 'unit' ? unitScale(by, e.tick) : 1;
                const targetAt = camera && !at.air ? { ...at, y: (at.y || 0) + 3 } : at;
                for (let wi = 0; wi < multiWeapons.length; wi++) {
                  const weaponIndex = multiWeapons[wi];
                  const emitter = { x: from.x, z: from.z, y: from.y || 0 };
                  const mount = Sprites.weaponMuzzles(by.kind, sk?.skill_key, weaponIndex, e.skill_slot, e.seed + wi)?.[0];
                  if (mount && uState) {
                    const weaponRot = weaponRotationAt(sp, weaponIndex, e.skill_slot, clamped);
                    const offset = muzzleWorldOffset(mount, uState.body, uState.turret, weaponRot);
                    emitter.x += offset.x * k;
                    emitter.z += offset.z * k;
                    if (camera) emitter.y += offset.y * k;
                  }
                  beam(emitter, targetAt, age, bLook, e.seed + wi * 13);
                }
              } else if (by.what === 'unit') {
                const mdx = at.x - from.x;
                const mdz = at.z - from.z;
                const heading = mdx * mdx + mdz * mdz > 1e-4 ? (Math.atan2(mdx, mdz) * 1800) / Math.PI : null;
                drawMeleeEffect(at.x, at.z, age, resolved.vfx, e.seed, Sprites.GLOW[by.kind], heading, camera ? (at.y || 0) : 0);
              }
            }
            if (e.ring && at) splashRing(at.x, at.z, e.ring, age, splashColour(by, sk?.skill_key, e.tick), camera ? (at.y || 0) : 0);
          }
          if (numbers) {
            const at = placeOf(e.target, e.tick);
            if (at) numbers.push([at.x, at.z, age, e.amount, e.seed, at.y]);
          }
          break;
        }
        case 'unit_died': {
          if (age < 0) break;
          const u = e.unit;
          const x = e.x / 100;
          const z = e.z / 100;
          const y = camera ? (e.y || 0) / 100 : 0;
          if (e.explosion_radius > 0 || e.reason === 'suicide') {
            const blastR = e.explosion_radius > 0
              ? e.explosion_radius / 100
              : Math.max(12, (u ? u.radius * 5 : 15));
            splashRing(x, z, blastR, age, '#ff7a2a', y);
            smoke(x, z, age, 2.8, blastR * 0.75, e.seed, y);
            burst(x, z, age, 0.95, blastR * 0.85, '#ff7a2a', e.seed, 20, y);
            burst(x, z, age - 0.06, 0.65, blastR * 0.5, '#fff1b0', e.seed + 1, 10, y);
          } else {
            const r = Math.max(2.5, (u ? u.radius : 3) * 1.5);
            smoke(x, z, age, 2.4, r * 1.1, e.seed, y);
            burst(x, z, age, 0.9, r, '#ff9a3a', e.seed, 14, y);
            burst(x, z, age - 0.08, 0.6, r * 0.6, '#fff1b0', e.seed + 1, 0, y);
          }
          break;
        }
        case 'building_destroyed': {
          if (age < 0) break;
          const b = e.building;
          const r = Math.max(6, b ? Math.max(b.width, b.depth) * 0.7 : 8);
          const x = e.x / 100;
          const z = e.z / 100;
          smoke(x, z, age, 3, r * 1.2, e.seed);
          for (let j = 0; j < 3; j++) {
            const rnd = random(e.seed * 7 + j);
            burst(x + (rnd() - 0.5) * r, z + (rnd() - 0.5) * r, age - j * 0.18, 1.1, r * (0.7 + 0.3 * rnd()), '#ff8f2e', e.seed + j, 12);
          }
          break;
        }
        case 'shield_destroyed': {
          if (age < 0 || age > 1.2) break;
          const sh = ref(e.subject);
          const last = sh ? sh.n - 1 : 0;
          const r = sh ? sh.Rad[last] : 20;
          const T = TEAMS[sh ? sh.team : 0];
          screen();
          const k = age / 1.2;
          ctx.save();
          ctx.globalCompositeOperation = 'lighter';
          ctx.strokeStyle = `rgba(${T.rgb},${1 - k})`;
          ctx.lineWidth = Math.max(1, 1.5 * view.s * (1 - k));
          ctx.beginPath();
          const center = project(e.x / 100, e.z / 100);
          const radius = r * view.s * (1 + 0.15 * k);
          ctx.ellipse(center.x, center.y, radius, radius * (camera?.rise ?? 1), 0, 0, Math.PI * 2);
          ctx.stroke();
          const rnd = random(e.seed);
          ctx.fillStyle = `rgba(${T.rgb},${0.8 * (1 - k)})`;
          for (let j = 0; j < 40; j++) {
            const a = rnd() * Math.PI * 2;
            const d = r * (0.9 + 0.35 * k * rnd());
            const point = project(e.x / 100 + Math.sin(a) * d, e.z / 100 + Math.cos(a) * d);
            ctx.fillRect(point.x - 2, point.y - 2, 4, 4);
          }
          ctx.restore();
          break;
        }
        default:
      }
    }
    // Causal `around` (spin) impact VFX fallback when an AttackCycle lands its
    // blow without emitting a `damage` event (e.g. fully absorbed by a shield).
    for (const u of units) {
      if (!u.hasSpinCycles) continue;
      for (const cycle of u.attackCycles) {
        if (cycle.cancelled || cycle.impact_tick == null) continue;
        const sk = u.skillsBySlot.get(cycle.slot);
        if (!sk || sk.kind !== 'around') continue;
        if (u.spinImpactSet?.has(cycle.impact_tick)) continue;
        const age = (tau - cycle.impact_tick) / TPS;
        if (age < 0 || age > 0.9) continue;
        const from = placeOfObj(u, cycle.impact_tick);
        if (!from) continue;
        const ring = Math.max(8, (u.radius || 8) * 1.6);
        const spinRes = resolveEntitySkillVisual(u, sk.skill_key || 'whirlwind', 'around', cycle.impact_tick, { radius: ring });
        const ringColor = spinRes.vfx.params?.color || '#ffc46b';
        const seed = u.id * 37 + cycle.impact_tick;
        if (spinRes.vfx.isCustom && typeof spinRes.vfx.handler === 'function') {
          spinRes.vfx.handler(from.x, from.z, ring, age, seed, spinRes.vfx.params);
        } else {
          whirlwind(from.x, from.z, ring, age, seed, spinRes.vfx.params);
        }
        splashRing(from.x, from.z, ring, age, ringColor);
      }
    }
  }

  function shieldRipple(id, x, z, age, seed, y = 0) {
    const life = 0.6;
    if (age > life) return;
    const sh = ref(`s${id}`);
    const T = TEAMS[sh ? sh.team : 0];
    const k = age / life;
    place(x, z, 0, 1, y);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 1 - k;
    ctx.strokeStyle = `rgba(${T.rgb},1)`;
    ctx.lineWidth = 0.5;
    for (let j = 0; j < 2; j++) {
      ctx.beginPath();
      const r = 2 + 9 * Sprites.ease(Math.min(1, k + j * 0.25));
      for (let h = 0; h < 6; h++) {
        const a = (h * Math.PI) / 3 + seed;
        const px = Math.cos(a) * r;
        const py = Math.sin(a) * r;
        if (h === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
      }
      ctx.closePath();
      ctx.stroke();
    }
    Sprites.glow(ctx, 0, 0, 5, `rgba(${T.rgb},1)`, 1 - k);
    ctx.restore();
  }

  // The ground a splash covers, its radius the one its weapon's skill held
  // when it fired: an edge running out to it, then holding as it and a
  // faint wash inside it fade. A dark line under the edge lets it read over
  // a white hull as well as the ground.
  function splashRing(x, z, radius, age, colour, y = 0) {
    const life = 0.6;
    if (age < 0 || age > life) return;
    const out = Sprites.ease(Math.min(1, age / 0.15));
    const fade = 1 - Sprites.ease(age / life);
    const r = radius * (0.25 + 0.75 * out);
    place(x, z, 0, 1, y);
    ctx.save();
    ctx.globalAlpha = 0.35 * fade;
    ctx.lineWidth = 0.9;
    ctx.strokeStyle = '#0b0d10';
    ctx.beginPath();
    ctx.arc(0, 0, r, 0, Math.PI * 2);
    ctx.stroke();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 0.14 * fade;
    ctx.fillStyle = colour;
    ctx.fill();
    ctx.globalAlpha = 0.9 * fade;
    ctx.lineWidth = 0.4;
    ctx.strokeStyle = colour;
    ctx.stroke();
    ctx.restore();
  }
  function whirlwind(x, z, radius, age, seed, params = null) {
    const life = params?.life ?? 1;
    if (age < 0 || age > life) return;
    const r = Math.max(radius, 8);
    const rnd = random(seed);
    const bladeColor = params?.blade_color || '#ffffff';
    const sparkColor = params?.spark_color || '#ffa13a';
    place(x, z);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    if (age < 0.75) {
      const k = age / 0.75;
      const fade = 1 - Sprites.ease(k);
      const g = ctx.createRadialGradient(0, 0, r * 0.15, 0, 0, r * (0.6 + 0.4 * Sprites.ease(Math.min(1, k * 4))));
      g.addColorStop(0, 'rgba(255,225,176,0.39)');
      g.addColorStop(0.7, 'rgba(255,225,176,0.18)');
      g.addColorStop(1, 'rgba(255,225,176,0)');
      ctx.globalAlpha = fade;
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(0, 0, r, 0, Math.PI * 2);
      ctx.fill();
      ctx.strokeStyle = '#ffe1b0';
      ctx.lineCap = 'round';
      const turn = age * 14;
      for (let i = 0; i < 6; i++) {
        const a0 = turn + (i * Math.PI) / 3;
        ctx.globalAlpha = 0.35 * fade;
        ctx.lineWidth = r * 0.05;
        ctx.beginPath();
        for (let j = 0; j <= 12; j++) {
          const f = j / 12;
          const a = a0 + f * 1.6;
          const d = r * (0.2 + 0.75 * f);
          if (j === 0) ctx.moveTo(Math.sin(a) * d, -Math.cos(a) * d);
          else ctx.lineTo(Math.sin(a) * d, -Math.cos(a) * d);
        }
        ctx.stroke();
      }
    }
    if (age < 0.58) {
      const k = age / 0.58;
      const fade = 1 - k;
      ctx.strokeStyle = bladeColor;
      ctx.lineCap = 'round';
      for (let i = 0; i < 8; i++) {
        const d = r * (0.45 + 0.5 * rnd());
        const a = rnd() * Math.PI * 2 + age * 16;
        const span = 0.6 + 0.6 * rnd();
        ctx.globalAlpha = (i % 4 === 1 ? 0.5 : 1) * fade;
        ctx.lineWidth = Math.max(0.3, r * 0.035 * fade);
        ctx.beginPath();
        ctx.arc(0, 0, d, a - Math.PI / 2 - span, a - Math.PI / 2);
        ctx.stroke();
      }
    }
    ctx.fillStyle = sparkColor;
    for (let i = 0; i < 24; i++) {
      const a = rnd() * Math.PI * 2;
      const d = r * (0.4 + 0.5 * rnd()) + age * (5 + 10 * rnd());
      ctx.globalAlpha = Math.max(0, 1 - age);
      const sz = 0.5 * (1 - age * 0.5);
      ctx.fillRect(Math.sin(a) * d - sz / 2, -Math.cos(a) * d - sz / 2, sz, sz);
    }
    ctx.restore();
  }

  // A splash takes its weapon's resolved visual colour, else its side's accent.
  function splashColour(by, skillKey = null, tick = tau) {
    if (!by) return '#ffe08a';
    const sk = by.what === 'unit' && skillKey
      ? (by.skills || []).find((s) => s.skill_key === skillKey)
      : (by.skills?.[0] || null);
    const pathKind = sk?.kind || 'projectile';
    const res = resolveEntitySkillVisual(by, skillKey || sk?.skill_key || 'main', pathKind, tick);
    const p = res.vfx.params || {};
    return p.impact_color || p.core || p.outer || p.color || p.colour || p.flame || (TEAMS[by.team] || TEAMS[0]).accent;
  }

  // Custom VFX (`custom:mechabellum/arc_splash`): dark-red glow, expanding double
  // white rings, pink sparks, and lingering smoke.
  function arcSplash(x, z, age, seed, radius, y = 0) {
    if (age < 3) smoke(x, z, age, 3, radius * 0.8, seed, y);
    const life = 0.5;
    if (age > life) return;
    const k = age / life;
    const out = Sprites.ease(Math.min(1, age / 0.25));
    const fade = 1 - Sprites.ease(k);
    const rnd = random(seed);
    place(x, z, 0, 1, y);
    Sprites.glow(ctx, 0, 0, radius * 1.6, '#804040', 0.8 * fade);
    Sprites.glow(ctx, 0, 0, radius * 0.7, '#ffffff', age < 0.2 ? 1 - age / 0.2 : 0);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.strokeStyle = '#ffffff';
    for (const [scale, width] of [[1, 0.5], [0.55, 0.3]]) {
      ctx.globalAlpha = fade * 0.9;
      ctx.lineWidth = width;
      ctx.beginPath();
      ctx.arc(0, 0, radius * scale * (0.3 + 0.7 * out), 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.strokeStyle = '#ffaeae';
    ctx.lineCap = 'round';
    ctx.lineWidth = 0.25;
    for (let j = 0; j < 10; j++) {
      const a = rnd() * Math.PI * 2;
      const d0 = radius * (0.2 + 0.9 * out) * (0.6 + 0.4 * rnd());
      ctx.globalAlpha = fade;
      ctx.beginPath();
      ctx.moveTo(Math.sin(a) * d0, -Math.cos(a) * d0);
      ctx.lineTo(Math.sin(a) * (d0 + 1.6), -Math.cos(a) * (d0 + 1.6));
      ctx.stroke();
    }
    ctx.restore();
  }

  // Custom VFX (`custom:mechabellum/lance_thrust`): pile-bunker bronze thrust
  // shockwave + bright lance flash + directional sparks.
  function drawLanceThrust(x, z, age, seed, params, heading = null, y = 0) {
    const life = params?.life ?? 0.3;
    if (age > life) return;
    const k = age / life;
    const color = params?.color || '#ff9513';
    const core = params?.core || '#fff2cc';
    const sparks = params?.sparks || '#ffd080';
    const rnd = random(seed);
    place(x, z, heading ?? ((seed * 1373) % 3600), 1, y);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 1 - k;
    ctx.strokeStyle = color;
    ctx.lineWidth = 1.4 * (1 - k);
    ctx.beginPath();
    ctx.arc(0, 0, 3.2 + 5.8 * Sprites.ease(k), -2.4, -0.7);
    ctx.stroke();
    ctx.strokeStyle = core;
    ctx.lineWidth = 0.65 * (1 - k);
    ctx.beginPath();
    ctx.moveTo(0, 3.5);
    ctx.lineTo(0, -6.0 - 4.5 * k);
    ctx.stroke();
    ctx.strokeStyle = sparks;
    ctx.lineWidth = 0.35 * (1 - k);
    ctx.beginPath();
    for (let j = 0; j < 7; j++) {
      const a = (rnd() - 0.5) * 1.8 - Math.PI / 2;
      const d = 1.5 + 5.5 * k * (0.4 + rnd());
      ctx.moveTo(Math.cos(a) * d * 0.3, Math.sin(a) * d * 0.3);
      ctx.lineTo(Math.cos(a) * d, Math.sin(a) * d);
    }
    ctx.stroke();
    Sprites.glow(ctx, 0, 0, params?.glow ?? 3, color, 1 - k);
    ctx.restore();
  }

  // Custom VFX (`custom:mechabellum/sandworm_bite`): expanding bite shockwave,
  // three 120-degree saw-claw arcs, and flying amber stone sparks.
  function drawSandwormBite(x, z, age, seed, params, heading = null, y = 0) {
    const life = params?.life ?? 0.4;
    if (age > life) return;
    const k = age / life;
    const sc = params?.bite_scale ?? 1.0;
    const glowColor = params?.color || '#32677e';
    const rnd = random(seed);
    place(x, z, heading ?? ((seed * 1373) % 3600), 1, y);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 1 - k;
    ctx.strokeStyle = '#ffa347';
    ctx.lineWidth = 1.1 * sc * (1 - k);
    ctx.beginPath();
    ctx.arc(0, 0, (2.2 + 6.4 * Sprites.ease(k)) * sc, 0, Math.PI * 2);
    ctx.stroke();
    for (let i = 0; i < 3; i++) {
      const a = (i * Math.PI * 2) / 3;
      ctx.strokeStyle = i === 0 ? glowColor : '#ffd38a';
      ctx.lineWidth = 0.85 * sc * (1 - k);
      ctx.beginPath();
      ctx.arc(Math.cos(a) * 1.8 * sc, Math.sin(a) * 1.8 * sc, (3.2 + 3.0 * k) * sc, a - 0.55, a + 0.55);
      ctx.stroke();
    }
    ctx.strokeStyle = '#ffbb66';
    ctx.lineWidth = 0.25 * sc;
    ctx.beginPath();
    for (let j = 0; j < 7; j++) {
      const a = rnd() * Math.PI * 2;
      const d = (1.0 + 4.8 * k * (0.4 + rnd())) * sc;
      ctx.moveTo(Math.cos(a) * d * 0.45, Math.sin(a) * d * 0.45);
      ctx.lineTo(Math.cos(a) * d, Math.sin(a) * d);
    }
    ctx.stroke();
    Sprites.glow(ctx, 0, 0, params?.bite_glow ?? 4.5, glowColor, 1 - k);
    ctx.restore();
  }

  // Dispatches a melee hit through the resolved `builtin:melee_arc` or registered `custom:*` preset.
  function drawMeleeEffect(x, z, age, resolvedVfx, seed, fallbackGlow, heading = null, y = 0) {
    if (resolvedVfx?.isCustom && typeof resolvedVfx.handler === 'function') {
      resolvedVfx.handler(x, z, age, seed, resolvedVfx.params || {}, heading, y);
      return;
    }
    const params = resolvedVfx?.params || {};
    const life = params.fade_s ?? params.life ?? 0.3;
    if (age > life) return;
    const k = age / life;
    const color = params.color || params.colour || fallbackGlow || '#ffffff';
    const core = params.core || '#ffffff';
    const style = params.style || 'arc';
    place(x, z, heading ?? ((seed * 1373) % 3600), 1, y);
    ctx.save();
    ctx.globalCompositeOperation = 'lighter';
    ctx.globalAlpha = 1 - k;
    if (style === 'arc') {
      ctx.strokeStyle = color;
      ctx.lineWidth = (params.width ?? 1.2) * (1 - k);
      ctx.beginPath();
      ctx.arc(0, 0, (params.radius ?? 5) + 3 * k, -2.2, -0.6);
      ctx.stroke();
      ctx.strokeStyle = core;
      ctx.lineWidth = 0.4 * (1 - k);
      ctx.stroke();
    } else {
      const rnd = random(seed);
      ctx.strokeStyle = color;
      ctx.lineWidth = 0.18;
      ctx.beginPath();
      for (let j = 0; j < 6; j++) {
        const a = rnd() * Math.PI * 2;
        const d = 0.6 + 2.4 * k * (0.5 + rnd());
        ctx.moveTo(Math.sin(a) * d * 0.4, -Math.cos(a) * d * 0.4);
        ctx.lineTo(Math.sin(a) * d, -Math.cos(a) * d);
      }
      ctx.stroke();
    }
    Sprites.glow(ctx, 0, 0, params.glow ?? 3, color, 1 - k);
    ctx.restore();
  }

  // ----------------------------------------------------------- overlays
  function drawBars(bars) {
    if (!options.life) return;
    screen();
    for (const [x, z, r, life, max, team, building, height, ctrlProg = -1] of bars) {
      const w = Math.max(building ? 26 : 14, Math.min(60, r * 2 * view.s));
      const h = building ? 4 : 3;
      const anchor = project(x,z,height);
      const px = anchor.x - w / 2;
      const py = anchor.y - r * view.s - (building ? 10 : 7);
      const frac = Math.max(0, Math.min(1, life / max));
      ctx.fillStyle = 'rgba(0,0,0,0.6)';
      ctx.fillRect(px - 1, py - 1, w + 2, h + 2);
      ctx.fillStyle = frac > 0.5 ? TEAMS[team].accent : frac > 0.25 ? '#f2b33d' : '#ff5a4a';
      ctx.fillRect(px, py, w * frac, h);
      // Native LifeBar3D._SpecialFill: control progress overlaid on HP bar as
      // progress / max_life, clamped to the remaining HP edge (flips once
      // progress >= life, mirroring TeamTranslationSystem + Custom/Unlit/LifeBar).
      if (ctrlProg > 0 && max > 0 && frac > 0) {
        const cFrac = Math.max(0, Math.min(frac, ctrlProg / max));
        ctx.fillStyle = '#a86bff';
        ctx.fillRect(px, py, w * cFrac, h);
      }
    }
  }

  function drawNumbers(numbers) {
    screen();
    ctx.save();
    ctx.textAlign = 'center';
    ctx.font = '600 11px system-ui, sans-serif';
    for (const [x, z, age, n, seed, y] of numbers) {
      const anchor = project(x,z,y);
      const k = age / 0.9;
      const jitter = ((seed * 37) % 11) - 5;
      ctx.globalAlpha = 1 - k * k;
      ctx.fillStyle = '#000';
      ctx.fillText(String(n), anchor.x + jitter + 1, anchor.y - 10 - k * 22 + 1);
      ctx.fillStyle = '#ffe9a8';
      ctx.fillText(String(n), anchor.x + jitter, anchor.y - 10 - k * 22);
    }
    ctx.restore();
  }

  // ---------------------------------------------------------------- frame
  function frame() {
    if (camera && !opening.sized3d) fitFormations();
    Sprites.setScale(1 / view.s);
    const isS0 = cursor === 0;
    const oh = openingHelpers();
    drawGround();
    if (!isS0) drawDecals();
    drawTerrains();
    place(0, 0);
    for (const d of deployments) SkillPreview.draw(ctx, d, isS0 ? 0 : tau, TPS, TEAMS[d.team], view.s);
    if (!isS0) {
      for (const d of deployments) SkillPreview.drawStrike(ctx, d, tau, TPS, TEAMS[d.team], view.s);
    }
    OpeningView.drawGround(ctx, opening, cursor, TPS, oh, options.opening);
    const bars = [];
    const numbers = !isS0 && options.damage ? [] : null;
    drawBuildings(bars, isS0);
    if (isS0) {
      OpeningView.drawGhosts(ctx, opening, cursor, oh, false, options.opening);
      drawUnits(false, bars, true);
      if (camera) {
        OpeningView.drawGhosts(ctx, opening, cursor, oh, true, options.opening);
        drawUnits(true, bars, true);
        renderer.paint(ctx, camera);
      }
      drawShields();
      if (!camera) {
        OpeningView.drawGhosts(ctx, opening, cursor, oh, true, options.opening);
        drawUnits(true, bars, true);
      }
      OpeningView.drawFrames(ctx, opening, cursor, TPS, oh, options.opening);
      screen();
    } else {
      drawUndergroundWakes();
      drawRebirths();
      drawUnits(false, bars, false);
      if (camera) {
        drawUnits(true, bars, false);
        drawSentryMissiles3D();
        renderer.paint(ctx, camera);
      }
      drawShields();
      if (!camera) drawUnits(true, bars, false);
      drawProjectiles();
      drawActiveBeams();
      drawEffects(numbers);
      drawTerrains(true);
      OpeningView.drawFrames(ctx, opening, cursor, TPS, oh, options.opening);
      screen();
    }
    OpeningView.drawOverlay(ctx, opening, cursor, TPS, oh, {
      enabled: options.opening,
      vectorSkills: ctx !== canvasCtx,
    });
    if (ctx === canvasCtx) syncOpeningOverlays(oh.ui);
    drawBars(bars);
    if (!isS0 && numbers) drawNumbers(numbers);
    drawHover();
    if (cursor > LAST) {
      const targets = coreViews.map(v => {
        const r = v.track.getBoundingClientRect();
        return { x: r.left, y: r.top, w: r.width, h: r.height };
      });
      ScoreSettlement.draw(ctx, settlement, (cursor - LAST) / TPS,
        p => camera ? project(p.x / 100, p.z / 100, p.y / 100) : ({ x: sx(p.x / 100), y: sy(p.z / 100) - p.y / 100 * view.s }), targets, TEAMS, view.w, view.h,
        HudFrame.uiScale(naturalFitScale()));
    }
  }

  // --------------------------------------------------------------- the HUD
  const clock = document.getElementById('clock');
  const seek = document.getElementById('seek');
  const playButton = document.getElementById('play');
  const coreViews = [0,1].map(i=>({
    panel:document.getElementById(`core-${i}`),
    frame:document.getElementById(`core-frame-${i}`),
    name:document.getElementById(`core-name-${i}`),
    value:document.getElementById(`core-value-${i}`),
    track:document.getElementById(`core-track-${i}`),
    fill:document.getElementById(`core-fill-${i}`),
  }));
  function resizeHud() {
    const scale=HudFrame.uiScale(naturalFitScale());
    document.getElementById('scoreboard').style.setProperty('--hud-scale',String(scale));
    for(const side of [0,1])document.getElementById(`unit-roster-${side}`).style.setProperty('--hud-scale',String(scale));
    for(const side of [0,1])document.getElementById(`arsenal-${side}`).style.setProperty('--hud-scale',String(scale));
    for(const side of [0,1])document.getElementById(`deploy-panel-${side}`).style.setProperty('--hud-scale',String(scale));
    for (const [i,v] of coreViews.entries()) {
      const width=Math.max(80,v.panel.getBoundingClientRect().width/scale);
      const cards=v.panel.querySelector('.core-cards');
      const shape=HudFrame.outline(width,cards.offsetWidth);
      cards.style.transform=`scale(${shape.cardScale})`;
      v.frame.setAttribute('viewBox',`0 0 ${width} 56`);
      v.frame.innerHTML=HudFrame.border(width,`core-border-${i}`,shape);
    }
    const middle=document.getElementById('battle-frame');
    const width=Math.max(80,document.getElementById('battle-clock').getBoundingClientRect().width/scale);
    middle.setAttribute('viewBox',`0 0 ${width} 30`);
    middle.innerHTML=HudFrame.center(width);
  }
  if(typeof ResizeObserver!=='undefined') {
    const observer=new ResizeObserver(resizeHud);
    coreViews.forEach(v=>{
      observer.observe(v.panel);
      observer.observe(v.panel.querySelector('.core-cards'));
    });
    observer.observe(document.getElementById('battle-clock'));
  }
  function renderTowerCards(core,side){
    const icon=(group,choiceKey,fallback)=>{
      const iconKey=towerAssets[group]?.[choiceKey];
      const src=iconKey?towerAssets.images?.[iconKey]:null;
      if(src)return `<img src="${src}" alt="" draggable="false">`;
      return `<span class="tower-icon-fallback" aria-hidden="true">${escapeHtml(badgeCode(fallback,String(choiceKey)))}</span>`;
    };
    const data=core.tower_cards||{energy:[],blueprints:[]};
    const active=(rows,key)=>rows.some(row=>row.key===key&&row.active===true);
    const attack=active(data.blueprints,'attack_enhancement_ii')?2:active(data.blueprints,'attack_enhancement')?1:0;
    const defense=active(data.blueprints,'defense_enhancement_ii')?2:active(data.blueprints,'defense_enhancement')?1:0;
    const cards=document.getElementById(`core-${side}`).querySelector('.core-cards');
    cards.querySelectorAll('.tower-menu').forEach(menu=>menu.remove());
    for(const kind of ['energy','blueprints']){
      const rows=data[kind],menu=document.createElement('div');menu.className='tower-menu';
      const button=document.createElement('button');button.type='button';button.className=`tower-summary ${kind}`;
      const title=kind==='energy'?'Energy Tower skills':'Research Center blueprints';
      button.setAttribute('aria-label',kind==='energy'?`${title}: Enhanced Range ${active(rows,'enhanced_range')?'active':'inactive'}, High Mobility ${active(rows,'high_mobility')?'active':'inactive'}`:`${title}: attack level ${attack}, defense level ${defense}`);
      button.setAttribute('aria-controls',`tower-list-${kind}-${side}`);
      if(kind==='energy'){
        button.innerHTML=[['enhanced_range','RG'],['high_mobility','MB']].map(([choiceKey,code])=>`<span class="tower-symbol ${active(rows,choiceKey)?'active':''}">${icon('energy',choiceKey,code)}</span>`).join('');
      }else{
        button.innerHTML=[['attack_enhancement','attack_enhancement_ii',attack,'A'],['defense_enhancement','defense_enhancement_ii',defense,'D']].map(([baseKey,upgradeKey,level,code])=>`<span class="tower-symbol ${level?'active':''}">${icon('blueprints',level===2?upgradeKey:baseKey,`${code}${Math.max(1,level)}`)}</span>`).join('');
      }
      const list=document.createElement('section');list.id=`tower-list-${kind}-${side}`;list.className='officer-list tower-list';list.setAttribute('aria-label',title);
      const heading=document.createElement('h3');heading.textContent=title;list.append(heading);
      for(const row of rows){
        const item=document.createElement('article');item.classList.toggle('active',row.active);
        const choiceName=towerAssets.names?.[kind]?.[row.key]||humanizeKind(row.key);
        const name=document.createElement('b');name.textContent=choiceName;
        const label=document.createElement('span');label.className='tower-choice-name';label.innerHTML=icon(kind,row.key,choiceName);label.append(name);
        const price=document.createElement('span');price.className='tower-price';
        price.setAttribute('aria-label',`${row.supply} supply`);
        const supplyIcon=document.getElementById(`supply-card-${side}`).querySelector('svg').cloneNode(true);
        const maskId=`tower-supply-${side}-${kind}-${row.key}`;
        supplyIcon.querySelector('mask').id=maskId;
        supplyIcon.querySelector('[mask]').setAttribute('mask',`url(#${maskId})`);
        supplyIcon.setAttribute('aria-hidden','true');
        const amount=document.createElement('span');amount.textContent=String(row.supply);
        price.append(supplyIcon,amount);
        item.append(label,price);list.append(item);
      }
      if(!rows.length){const empty=document.createElement('p');empty.textContent='No activations';list.append(empty);}
      menu.append(button,list);cards.insertBefore(menu,cards.querySelector('.supply-card'));
    }
  }
  function clearOpeningOverlays() {
    if (openingOverlayEntries.size) {
      openingOverlayEntries.clear();
      openingOverlayLayer.replaceChildren();
    }
    if (!openingOverlayLayer.hidden) openingOverlayLayer.hidden = true;
  }

  function syncOpeningOverlays(ui) {
    const { techs, skills } = OpeningView.domOverlays(opening, cursor, TPS, options.opening);
    if (!techs.length && !skills.length) {
      clearOpeningOverlays();
      return;
    }
    const techSize = Math.round(Math.max(15, Math.min(24, 18 * ui)));
    const skillSize = Math.round(Math.max(18, Math.min(28, 22 * ui)));
    const activeKeys = new Set();

    for (const info of techs) {
      const items = info.items || [];
      if (!items.length) continue;
      activeKeys.add(info.key);
      const sig = items.map((x) => `${x.key}:${x.isNew ? 1 : 0}`).join(',');
      let entry = openingOverlayEntries.get(info.key);
      if (!entry) {
        const el = document.createElement('div');
        el.className = `opening-formation-techs ${info.team ? 'red' : 'blue'}`;
        openingOverlayLayer.append(el);
        entry = { el, sig: '', size: 0, left: '', top: '', opacity: '' };
        openingOverlayEntries.set(info.key, entry);
      }
      if (entry.sig !== sig) {
        entry.sig = sig;
        const nodes = [];
        for (const item of items) {
          const tech = (item.unitKind && rosterAssets.techs[`${item.unitKind}:${item.key}`]) || rosterAssets.techs[item.key];
          const src = tech?.icon && rosterAssets.images[tech.icon];
          const badge = document.createElement('div');
          badge.className = `opening-tech-badge${item.isNew ? ' new' : ''}`;
          if (src) {
            const img = document.createElement('img');
            img.src = src;
            img.alt = '';
            img.draggable = false;
            badge.append(img);
          } else {
            const span = document.createElement('span');
            span.className = 'opening-fallback-code';
            span.textContent = badgeCode(tech?.name || item.key, 'T');
            badge.append(span);
          }
          nodes.push(badge);
        }
        entry.el.replaceChildren(...nodes);
      }
      if (entry.size !== techSize) {
        entry.size = techSize;
        entry.el.style.setProperty('--opening-tech-size', `${techSize}px`);
      }
      const anchor = project(info.anchor.x, info.anchor.z);
      const left = `${anchor.x.toFixed(1)}px`;
      const top = `${anchor.y.toFixed(1)}px`;
      const opacity = info.alpha.toFixed(3);
      if (entry.left !== left) { entry.left = left; entry.el.style.left = left; }
      if (entry.top !== top) { entry.top = top; entry.el.style.top = top; }
      if (entry.opacity !== opacity) { entry.opacity = opacity; entry.el.style.opacity = opacity; }
    }

    for (const info of skills) {
      const items = info.items || [];
      if (!items.length) continue;
      activeKeys.add(info.key);
      const sig = items.map((x) => x.skill_key).join(',');
      let entry = openingOverlayEntries.get(info.key);
      if (!entry) {
        const el = document.createElement('div');
        el.className = `opening-formation-skills ${info.team ? 'red' : 'blue'}`;
        openingOverlayLayer.append(el);
        entry = { el, sig: '', size: 0, left: '', top: '', opacity: '' };
        openingOverlayEntries.set(info.key, entry);
      }
      if (entry.sig !== sig) {
        entry.sig = sig;
        const nodes = [];
        for (const item of items) {
          const asset = arsenalAssets.skills[item.skill_key];
          const src = asset?.icon && arsenalAssets.images[asset.icon];
          const badge = document.createElement('div');
          badge.className = 'opening-skill-badge';
          if (src) {
            const img = document.createElement('img');
            img.src = src;
            img.alt = '';
            img.draggable = false;
            badge.append(img);
          } else {
            const span = document.createElement('span');
            span.className = 'opening-fallback-code';
            span.textContent = badgeCode(asset?.name || item.skill_key || item.kind, 'SK');
            badge.append(span);
          }
          nodes.push(badge);
        }
        entry.el.replaceChildren(...nodes);
      }
      if (entry.size !== skillSize) {
        entry.size = skillSize;
        entry.el.style.setProperty('--opening-skill-size', `${skillSize}px`);
      }
      const anchor = project(info.anchor.x, info.anchor.z);
      const left = `${anchor.x.toFixed(1)}px`;
      const top = `${anchor.y.toFixed(1)}px`;
      const opacity = info.alpha.toFixed(3);
      if (entry.left !== left) { entry.left = left; entry.el.style.left = left; }
      if (entry.top !== top) { entry.top = top; entry.el.style.top = top; }
      if (entry.opacity !== opacity) { entry.opacity = opacity; entry.el.style.opacity = opacity; }
    }

    for (const [key, entry] of openingOverlayEntries) {
      if (!activeKeys.has(key)) {
        entry.el.remove();
        openingOverlayEntries.delete(key);
      }
    }
    openingOverlayLayer.hidden = openingOverlayEntries.size === 0;
  }

  const DEPLOY_COLLAPSED_ROWS = 5;
  function syncDeployToggle(st, total) {
    const showBar = total > DEPLOY_COLLAPSED_ROWS || st.expanded;
    st.bar.hidden = !showBar;
    if (!showBar) return;
    if (st.expanded) {
      st.toggle.textContent = `Less (${total}) \u25B4`;
      st.toggle.title = 'Show up to 5 actions';
    } else {
      st.toggle.textContent = `More (${DEPLOY_COLLAPSED_ROWS}/${total}) \u25BE`;
      st.toggle.title = 'Show more actions or scroll above';
    }
  }
  const deployLogPanels = [0, 1].map((side) => {
    const panel = document.getElementById(`deploy-panel-${side}`);
    const log = document.getElementById(`deploy-log-${side}`);
    const bar = document.getElementById(`deploy-bar-${side}`);
    const toggle = document.getElementById(`deploy-toggle-${side}`);
    const st = { panel, log, bar, toggle, expanded: false, count: 0 };
    toggle.addEventListener('click', () => {
      st.expanded = !st.expanded;
      panel.classList.toggle('expanded', st.expanded);
      toggle.setAttribute('aria-expanded', String(st.expanded));
      syncDeployToggle(st, st.count);
    });
    return st;
  });
  function renderDeployLog(side) {
    const st = deployLogPanels[side];
    const items = (data.opening && data.opening.sides && data.opening.sides[side] && data.opening.sides[side].actions) || [];
    st.expanded = false;
    st.count = items.length;
    st.panel.classList.remove('expanded');
    st.toggle.setAttribute('aria-expanded', 'false');
    st.log.replaceChildren();
    st.log.scrollTop = 0;
    st.panel.hidden = !items.length;
    if (!items.length) {
      st.bar.hidden = true;
      return;
    }
    const displayNames = {};
    for (const [k, u] of Object.entries(rosterAssets.units)) {
      if (u?.name) displayNames[k] = u.name;
    }
    for (const entry of items) {
      const info = OpeningView.describeAction(entry, displayNames, rosterAssets.techs);
      if (!info) continue;
      const li = document.createElement('li');
      const tag = document.createElement('span');
      tag.className = 'deploy-tag';
      tag.textContent = info.tag;
      const label = document.createElement('span');
      label.className = 'deploy-label';
      label.textContent = info.label;
      li.append(tag, label);
      if (info.delta) {
        const d = document.createElement('span');
        d.className = 'deploy-delta';
        d.textContent = info.delta;
        li.append(d);
      }
      st.log.append(li);
    }
    syncDeployToggle(st, items.length);
  }

  function resetHud() {
    panelsVisibleUntil = -Infinity;
    clearOpeningOverlays();
    const tip=document.getElementById('roster-tooltip');tip.hidden=true;
    for(const side of [0,1])UnitRoster.render(document.getElementById(`roster-list-${side}`),data.rosters[side],rosterAssets,side,tip);
    for(const side of [0,1]){
      const width=Math.max(122,...data.rosters[side].map(entry=>UnitRoster.geometry(entry.techs.length).width));
      const arsenal=data.arsenals[side];
      const hasArsenal=Boolean(arsenal.skills.length||arsenal.equipment.length);
      document.getElementById(`arsenal-${side}`).style.setProperty('--roster-offset',String(width+20));
      document.getElementById(`deploy-panel-${side}`).style.setProperty('--deploy-offset',String(width+20+(hasArsenal?58:0)));
      ArsenalPanel.render(document.getElementById(`arsenal-content-${side}`),arsenal,arsenalAssets,side,tip);
      renderDeployLog(side);
    }
    seek.min = String(START);
    seek.max = String(END);
    document.getElementById('previous-round').disabled = roundIndex === 0;
    document.getElementById('next-round').disabled = roundIndex === rounds.length-1;
    document.getElementById('previous-round').hidden = rounds.length < 2;
    document.getElementById('next-round').hidden = rounds.length < 2;
    document.getElementById('battle-round').textContent=`Round ${data.round}`;
    for (const [i,v] of coreViews.entries()) {
      const core=data.cores[i];
      const coreLabel=core.seat==='red'?'Red':core.seat==='blue'?'Blue':TEAMS[i].name;
      v.name.textContent=HudFrame.displayName(coreLabel);
      const length=Array.from(new Intl.Segmenter(undefined,{granularity:'grapheme'}).segment(v.name.textContent)).length;
      v.name.style.setProperty('--name-length',String(Math.max(1,length)));
      v.name.title=coreLabel;
      v.name.setAttribute('aria-label',coreLabel);
      const supply=document.getElementById(`supply-card-${i}`);
      const investment=core.supply+data.rosters[i].reduce((sum,row)=>sum+(row.investment_supply??0),0);
      document.getElementById(`supply-value-${i}`).textContent=`${core.supply}/${investment}`;
      supply.setAttribute('aria-label',`${coreLabel}: ${core.supply} supply available, ${investment} effective investment`);
      supply.title='Available supply / effective investment (available supply + held formation values + researched technology costs)';
      renderTowerCards(core,i);
      const officers=core.officers || [];
      const list=document.getElementById(`officer-list-${i}`);
      document.getElementById(`officer-count-${i}`).textContent=String(officers.length);
      document.getElementById(`officer-button-${i}`).setAttribute('aria-label',`${coreLabel}: ${officers.length} officers`);
      list.setAttribute('aria-label',`${coreLabel} officers`);
      list.replaceChildren();
      for(const officer of officers){
        const asset=officerAssets[officer.key];
        const card=document.createElement('article');
        const name=document.createElement('h3');name.textContent=asset?.name||humanizeKind(officer.key);
        const effect=document.createElement('p');effect.textContent=asset?.effect||'Description unavailable';
        card.append(name,effect);list.append(card);
      }
      if(!officers.length){const empty=document.createElement('p');empty.textContent='No officers';list.append(empty);}
      v.panel.classList.toggle('unknown',core.begin===null || core.maximum===null);
      v.track.setAttribute('aria-label',`${coreLabel} reactor core`);
    }
  }
  resetHud();

  function pointerNearPanels(panels, side) {
    if (!panelPointer) return false;
    const {x,y} = panelPointer;
    // Use the fitted deployment bounds even after the camera moves or zooms.
    const left = side === 0;
    const boundary = left ? Math.min(...data.regions.map(r=>r.x0)) : Math.max(...data.regions.map(r=>r.x1));
    const edge = view.w/2 + boundary/100 * naturalFitScale();
    if (left ? x >= edge : x <= edge) return false;
    return panels.some(panel=>{
      const list = panel.firstElementChild;
      if (panel.hidden || !list.childElementCount) return false;
      const box = list.getBoundingClientRect();
      // The slide animates only X. Anchor the hit area to the resting column.
      const inner = left ? panel.offsetLeft + box.width : panel.offsetLeft + panel.offsetWidth - box.width;
      return y >= box.top && y < box.bottom && (left ? x < inner : x >= inner);
    });
  }

  function frameTime(frame) {
    const tenths = Math.max(0, Math.round(frame * 10 / TPS));
    return `${Math.floor(tenths / 600)}:${((tenths % 600) / 10).toFixed(1).padStart(4, '0')}`;
  }

  function updateHud() {
    const isS0 = cursor === 0;
    clock.textContent = `${frameTime(cursor)} / ${frameTime(END)}`;
    clock.title = isS0 ? 'Opening (S0)' : `Tick ${Math.floor(tau)} / ${LAST}`;
    document.getElementById('battle-time').textContent = frameTime(isS0 ? 0 : tau);
    const ending=ScoreSettlement.sample(settlement,(cursor-LAST)/TPS);
    const sidePanels=[0,1].map(i=>[
      document.getElementById(`unit-roster-${i}`),
      document.getElementById(`arsenal-${i}`),
      document.getElementById(`deploy-panel-${i}`),
    ]);
    const focused=sidePanels.flat().some(panel=>panel.contains(document.activeElement));
    const hoveredDeploy=deployLogPanels.some(st=>!st.panel.hidden&&!st.panel.classList.contains('panels-hidden')&&st.panel.matches(':hover'));
    const now = performance.now();
    if (focused || hoveredDeploy || sidePanels.some((panels,i)=>pointerNearPanels(panels.slice(0,2),i))) panelsVisibleUntil = Infinity;
    else if (panelsVisibleUntil === Infinity) panelsVisibleUntil = now + PANEL_LINGER_MS;
    const hidePanels=!options.panels&&!isS0&&cursor/TPS>=3&&now>=panelsVisibleUntil;
    for (const [i,v] of coreViews.entries()) {
      const arsenal=data.arsenals[i];
      for(const panel of sidePanels[i]){
        if(hidePanels&&!panel.classList.contains('panels-hidden'))document.getElementById('roster-tooltip').hidden=true;
        panel.classList.toggle('panels-hidden',hidePanels);
        panel.inert=hidePanels;
        panel.setAttribute('aria-hidden',String(hidePanels));
      }
      document.getElementById(`arsenal-${i}`).hidden=!arsenal.skills.length&&!arsenal.equipment.length;
      const core=data.cores[i], known=core.begin!==null;
      const investment=core.supply+data.rosters[i].reduce((sum,row)=>sum+(row.investment_supply??0),0);
      document.getElementById(`supply-value-${i}`).textContent=`${core.supply}/${investment}`;
      const damage=ending.damage[i];
      const value=known?core.begin-damage:null;
      v.fill.style.filter=`brightness(${1+ending.flash[i]*1.5})`;
      v.fill.style.width=known && core.maximum>0?`${Math.max(0,Math.min(100,100*value/core.maximum))}%`:'0%';
      v.value.textContent=known?String(value):'—';
      if (known && core.maximum!==null) {
        v.track.setAttribute('aria-valuemin',String(Math.min(0,value)));
        v.track.setAttribute('aria-valuemax',String(core.maximum));
        v.track.setAttribute('aria-valuenow',String(value));
      } else {
        v.track.removeAttribute('aria-valuenow');
        v.track.removeAttribute('aria-valuemax');
      }
    }
    seek.value = String(cursor);
    document.getElementById('seek-progress').style.width=`${100*(cursor-START)/Math.max(1,END-START)}%`;
    playButton.classList.toggle('playing',playing);
    playButton.setAttribute('aria-label',playing?'Pause':'Play');
  }

  // the timeline's marks: opening frame and who died when
  function drawMarks() {
    const marks = document.getElementById('marks');
    const dpr = window.devicePixelRatio || 1;
    marks.width = Math.round(marks.clientWidth * dpr);
    marks.height = Math.round(marks.clientHeight * dpr);
    const c = marks.getContext('2d');
    c.scale(dpr, dpr);
    const w = marks.clientWidth;
    const h = marks.clientHeight;
    const total = Math.max(1, END - START);
    const xAt = (t) => ((t - START) / total) * w;
    if (END > LAST) {
      const x = xAt(LAST);
      c.fillStyle = 'rgba(255,211,129,.2)'; c.fillRect(x, 0, w - x, h);
      c.fillStyle = 'rgba(255,211,129,.65)'; c.fillRect(x, 0, 1, h);
    }
    for (const d of decals) {
      const team = d.unit ? teamAt(d.unit, d.tick) : d.building ? d.building.team : 0;
      const isBuilding = d.kind === 'building_destroyed';
      const x = xAt(d.tick);
      c.fillStyle = `rgba(${TEAMS[team].rgb},${isBuilding ? 1 : 0.55})`;
      const tall = Math.max(0, h / 2 - 2);
      if (team === 0) c.fillRect(x, h / 2 + 2, isBuilding ? 2 : 1, tall);
      else c.fillRect(x, h / 2 - 2 - tall, isBuilding ? 2 : 1, tall);
    }
  }

  // ------------------------------------------------------------- hovering
  const tooltip = document.getElementById('tooltip');
  function pick(px, py) {
    const offset = delta(px-view.w/2,py-view.h/2);
    const x = view.x+offset.x, z = view.z+offset.z;
    let best = null;
    let bestD = Infinity;
    for (const u of units) {
      const s = unitAt(u, tau);
      if (!s) continue;
      const anchor = project(s.x,s.z,u.air ? s.y : u.radius*unitScale(u)*.65);
      const d = Math.hypot(anchor.x-px,anchor.y-py)/view.s;
      const reach = Math.max(u.radius * (camera ? unitScale(u) : 1) * 1.2, 8 / view.s);
      if (d < reach && d < bestD) { best = { o: u, state: s }; bestD = d; }
    }
    if (!best) {
      for (const b of buildings) {
        if (!slot(b, tau)) continue;
        if (Math.abs(b.x - x) < Math.max(b.width * 0.6, 5) && Math.abs(b.z - z) < Math.max(b.depth * 0.6, 5)) best = { o: b };
      }
    }
    return best;
  }
  function drawHover() {
    if (!hover || !pointer) { tooltip.hidden = true; return; }
    const o = hover.o;
    let lines;
    if (o.what === 'unit') {
      const s = unitAt(o, tau);
      if (!s) { tooltip.hidden = true; return; }
      screen();
      ctx.strokeStyle = 'rgba(255,255,255,0.8)';
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      const anchor = project(s.x,s.z,o.air ? s.y : o.radius*unitScale(o)*.65);
      ctx.arc(anchor.x, anchor.y, Math.max(8, o.radius * (camera ? unitScale(o) : 1) * 1.4 * view.s), 0, Math.PI * 2);
      ctx.stroke();
      const name = displayKindName(o.kind);
      const aim = s.aim ? `${s.aim.kind} ${s.aim.id}` : 'nothing';
      let motionText = MOTION[s.motion] || s.motion;
      if (o.underground) {
        const ug = undergroundState(o, tau, s);
        if (ug.burrow >= 0) motionText = 'burrowing';
        else if (ug.emerge >= 0) motionText = 'emerging';
        else if (ug.underground > 0.5) motionText = s.motion === 1 ? 'moving underground' : 'underground';
      }
      lines = [
        `<b>${name}</b>${o.level == null ? '' : ` · Lv.${o.level}`} <span class="dim">#${o.id} · ${TEAMS[s.team].name}</span>`,
        `life ${Math.round(s.life)} / ${Math.round(s.maxLife)}${s.shield > 0 ? ` · shield ${Math.round(s.shield)}` : ''}`,
        `${motionText} · aiming at ${aim}`,
        `<span class="dim">x ${s.x.toFixed(1)} · z ${s.z.toFixed(1)}${o.air ? ` · height ${s.y.toFixed(0)}` : ''}</span>`,
      ];
    } else {
      const s = slot(o, tau);
      if (!s) { tooltip.hidden = true; return; }
      const name = displayKindName(o.kind);
      lines = [
        `<b>${name}</b> <span class="dim">#${o.id} · ${TEAMS[o.team].name}</span>`,
        `life ${Math.round(o.L[s[0]])} / ${o.maxLife}`,
      ];
    }
    tooltip.innerHTML = lines.join('<br>');
    tooltip.hidden = false;
    const x = Math.min(pointer[0] + 16, window.innerWidth - tooltip.offsetWidth - 8);
    const y = Math.min(pointer[1] + 16, window.innerHeight - tooltip.offsetHeight - 70);
    tooltip.style.left = `${x}px`;
    tooltip.style.top = `${y}px`;
  }

  // -------------------------------------------------------------- control
  function setTau(value) {
    cursor = Math.max(START, Math.min(END, value));
    tau = Math.max(START, Math.min(LAST, cursor));
    updateHud();
  }

  // Render the same frame through the vector context, including the ground.
  // CSS pixels are the SVG viewBox; device pixel density does not affect it.
  function snapshot(value = Math.floor(cursor)) {
    if (!Number.isInteger(value) || value < START || value > END) throw new RangeError(`frame must be an integer from ${START} to ${END}`);
    playing = false;
    setTau(value);
    const previous = [ctx, ground, view.dpr, hover, camera];
    const svg = new SnapshotContext();
    try {
      camera = null;
      ctx = svg;
      ground = vectorGround || (vectorGround = makeGround(true));
      view.dpr = 1;
      hover = null;
      frame();
      const stage = value === 0 ? 'opening' : value > LAST ? `settlement frame ${value - LAST}` : `tick ${value}`;
      const title = `${document.title} · round ${data.round} · ${stage}`;
      return svg.snapshot(title, view.w, view.h);
    } finally {
      [ctx, ground, view.dpr, hover, camera] = previous;
      frame(); updateHud();
    }
  }
  exportButton.addEventListener('click', () => {
    if (camera) {
      playing = false;
      setTau(Math.floor(cursor));
      frame();
      const link = document.createElement('a');
      link.href = canvas.toDataURL('image/png');
      link.download = `mechcore-round-${data.round}-frame-${cursor}.png`;
      link.click();
      return;
    }
    const svg = snapshot();
    const url = URL.createObjectURL(new Blob([svg], { type: 'image/svg+xml' }));
    const link = document.createElement('a');
    link.href = url;
    const stage = cursor === 0 ? 'opening' : cursor > LAST ? `settlement-frame-${Math.floor(cursor - LAST)}` : `tick-${tau}`;
    link.download = `${document.title.replace(/ · mechcore player$/, '').replace(/[^a-zA-Z0-9_.-]/g, '_')}-round-${data.round}-${stage}.svg`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  });
  const speedSelect = document.getElementById('speed');
  const SPEEDS = Array.from(speedSelect.options, option => Number(option.value));
  function setSpeed(value) {
    speed = value;
    speedSelect.value = String(value);
  }
  const autoplay = document.getElementById('opt-autoplay');
  if (rounds.length < 2) autoplay.closest('label').remove();
  const roundSelect = document.getElementById('round');
  roundSelect.hidden = !isMultiRound;
  (isLive ? liveMeta : rounds).forEach((round, i) => {
    const option = document.createElement('option');
    option.value = String(i);
    option.textContent = `Round ${round.round}`;
    roundSelect.append(option);
  });
  roundSelect.value = String(roundIndex);
  const pendingRounds = new Map();
  function fetchRound(index) {
    if (rounds[index]) return Promise.resolve(rounds[index]);
    if (pendingRounds.has(index)) return pendingRounds.get(index);
    const request = hostFetchRound
      ? Promise.resolve(hostFetchRound(index))
      : fetch(`/api/round/${index}`).then((response) => {
          if (!response.ok) {
            throw new Error(`round ${index} failed (${response.status})`);
          }
          return response.json();
        });
    const promise = request
      .then((timeline) => {
        rounds[index] = timeline;
        pendingRounds.delete(index);
        return timeline;
      })
      .catch((error) => {
        pendingRounds.delete(index);
        throw error;
      });
    pendingRounds.set(index, promise);
    return promise;
  }
  function applyRound(index) {
    roundIndex = index;
    desiredRound = index;
    roundSelect.value = String(index);
    data = rounds[index];
    TPS = data.ticks_per_second;
    LAST = data.ticks;
    settlement=ScoreSettlement.prepare(data);
    END=LAST+Math.ceil(settlement.duration*TPS);
    LONGEST_EFFECT = 3 * TPS;
    ({ byRef, units, rebirths, buildings, projectiles, shields, terrains, deployments, events, decals, fallen } = tracks());
    opening = OpeningView.prepare(data, units);
    tau = START;
    cursor = START;
    hover = null;
    pointer = null;
    ground = makeGround();
    vectorGround = undefined;
    resetHud();
    fit(); drawMarks(); frame(); updateHud();
  }
  function selectRound(index) {
    if (!Number.isInteger(index) || index < 0 || index >= rounds.length) throw new RangeError('unknown round');
    desiredRound = index;
    if (rounds[index]) {
      const switching = index !== roundIndex;
      if (switching && !autoplay.checked) {
        playing = false;
      } else if (resumeAfterLoad) {
        playing = true;
      }
      resumeAfterLoad = false;
      applyRound(index);
      return;
    }
    roundSelect.value = String(index);
    if (playing) {
      resumeAfterLoad = true;
      playing = false;
      updateHud();
    }
    const label = document.getElementById('battle-round');
    if (label && liveMeta && liveMeta[index]) {
      label.textContent = `Round ${liveMeta[index].round}…`;
    }
    return fetchRound(index).then(() => {
      if (desiredRound !== index) return;
      const shouldPlay = autoplay.checked && (playing || resumeAfterLoad);
      resumeAfterLoad = false;
      playing = shouldPlay;
      applyRound(index);
    }).catch((error) => {
      if (desiredRound === index) {
        desiredRound = roundIndex;
        resumeAfterLoad = false;
        if (label && liveMeta && liveMeta[index]) {
          label.textContent = `Round ${liveMeta[index].round} unavailable`;
        }
        roundSelect.value = String(roundIndex);
      }
      console.error(error);
    });
  }
  roundSelect.addEventListener('change', () => selectRound(Number(roundSelect.value)));
  document.getElementById('previous-round').addEventListener('click',()=>{
    if(desiredRound>0)selectRound(desiredRound-1);
  });
  document.getElementById('next-round').addEventListener('click',()=>{
    if(desiredRound+1<rounds.length)selectRound(desiredRound+1);
  });
  let destroyed = false;
  window.addEventListener('pagehide', () => { destroyed = true; });
  if (isLive && rounds.length > 1) {
    (async () => {
      for (let i = 1; i < rounds.length; i++) {
        if (destroyed || (window.frameElement && !window.frameElement.isConnected)) break;
        if (rounds[i]) continue;
        try {
          await fetchRound(i);
        } catch (error) {
          if (destroyed || (window.frameElement && !window.frameElement.isConnected)) break;
          console.error(`prefetch round ${i}:`, error);
        }
      }
    })();
  }
  const settings=document.getElementById('display-settings');
  const controls=document.getElementById('controls');
  let controlsActiveAt=performance.now();
  function showControls(){
    controlsActiveAt=performance.now();
    controls.classList.remove('inactive');
  }
  window.addEventListener('pointermove',showControls);
  window.addEventListener('pointermove',e=>{
    panelPointer=e.pointerType==='touch'?null:{x:e.clientX,y:e.clientY};
  });
  document.documentElement.addEventListener('pointerleave',()=>{panelPointer=null;});
  window.addEventListener('blur',()=>{panelPointer=null;});
  window.addEventListener('pointerdown',showControls);
  window.addEventListener('keydown',showControls);
  controls.addEventListener('focusin',showControls);
  window.addEventListener('pointerdown',e=>{
    if(!settings.contains(e.target))settings.open=false;
  });

  playButton.addEventListener('click', () => {
    resumeAfterLoad = false;
    if (!playing && cursor >= END) setTau(START);
    playing = !playing;
  });
  seek.addEventListener('input', () => setTau(Number(seek.value)));
  speedSelect.addEventListener('change', () => setSpeed(Number(speedSelect.value)));
  document.getElementById('fit').addEventListener('click', fit);
  const fullscreenButton = document.getElementById('fullscreen');
  let fullscreenPending = false;
  function syncFullscreen() {
    const active = Boolean(document.fullscreenElement);
    const label = active ? 'Exit fullscreen' : 'Enter fullscreen';
    fullscreenButton.hidden = !active && !document.fullscreenEnabled;
    fullscreenButton.classList.toggle('active', active);
    fullscreenButton.setAttribute('aria-label', label);
    fullscreenButton.title = label + ' (F)';
  }
  async function toggleFullscreen() {
    if (fullscreenButton.hidden || fullscreenPending) return;
    fullscreenPending = true;
    try {
      if (document.fullscreenElement) await document.exitFullscreen();
      else await document.documentElement.requestFullscreen();
    } catch (error) {
      fullscreenButton.title = error.message;
    } finally {
      fullscreenPending = false;
    }
  }
  syncFullscreen();
  document.addEventListener('fullscreenchange', syncFullscreen);
  fullscreenButton.addEventListener('click', toggleFullscreen);
  for (const key of ['life', 'damage', 'opening', 'panels']) {
    const box = document.getElementById(`opt-${key}`);
    box.checked = options[key];
    box.addEventListener('change', () => { options[key] = box.checked; pausedFrame = null; updateHud(); });
  }
  const cameraKeys = new Set();
  const cameraShortcuts = new Set(['w', 'a', 's', 'd', 't', 'g']);
  const clampZoom = scale => Math.max(0.3, Math.min(40, scale));
  function moveCamera(keys, dt) {
    const x = Number(keys.has('d')) - Number(keys.has('a'));
    const z = Number(keys.has('w')) - Number(keys.has('s'));
    const distance = 0.65 * view.h * dt / Math.max(1, Math.hypot(x, z));
    const move = delta(x * distance, -z * distance);
    view.x += move.x;
    view.z += move.z;
    const zoom = Number(keys.has('t')) - Number(keys.has('g'));
    if (zoom) view.s = clampZoom(view.s * 2 ** (zoom * dt));
  }
  window.addEventListener('keyup', e => cameraKeys.delete(e.key.toLowerCase()));
  window.addEventListener('blur', () => cameraKeys.clear());
  window.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && document.fullscreenElement) {
      if (!e.repeat) toggleFullscreen();
      return;
    }
    if(e.key==='Escape' && settings.open){settings.open=false;settings.querySelector('summary').focus();return;}
    if(e.key===' ' && e.target instanceof HTMLInputElement && e.target.type==='checkbox') return;
    if (e.target instanceof HTMLInputElement && e.target.type !== 'checkbox' && e.target.type !== 'range') return;
    if (e.target instanceof HTMLSelectElement) return;
    const key = e.key.toLowerCase();
    if (cameraShortcuts.has(key)) {
      if (e.ctrlKey || e.metaKey || e.altKey || e.target.isContentEditable) return;
      if (!e.repeat && !cameraKeys.has(key)) {
        // Give even a tap between animation frames one frame of movement.
        moveCamera(new Set([key]), 1 / 60);
        cameraKeys.add(key);
      }
      e.preventDefault();
      return;
    }
    const step = e.shiftKey ? TPS : 1;
    switch (e.key) {
      case 'v': case 'V':
        if (e.ctrlKey || e.metaKey || e.altKey || e.repeat || e.target.isContentEditable) return;
        setMode(!camera);
        break;
      case 'r': case 'R':
        if (e.ctrlKey || e.metaKey || e.altKey || e.repeat || e.target.isContentEditable) return;
        fit();
        break;
      case 'f': case 'F':
        if (e.ctrlKey || e.metaKey || e.altKey || e.repeat || fullscreenButton.hidden) return;
        toggleFullscreen();
        break;
      case ' ': playButton.click(); break;
      case 'ArrowRight': playing = false; setTau(Math.floor(cursor) + step); break;
      case 'ArrowLeft': playing = false; setTau(Math.ceil(cursor) - step); break;
      case 'Home': setTau(START); break;
      case 'End': setTau(END); break;
      case '+': case '=': setSpeed(SPEEDS[Math.min(SPEEDS.length - 1, SPEEDS.indexOf(speed) + 1)]); break;
      case '-': case '_': setSpeed(SPEEDS[Math.max(0, SPEEDS.indexOf(speed) - 1)]); break;
      default: return;
    }
    e.preventDefault();
  });

  canvas.addEventListener('contextmenu', e => { if (camera) e.preventDefault(); });
  const pointers = new Map();
  let pinch = null;
  canvas.addEventListener('pointerdown', (e) => {
    canvas.setPointerCapture(e.pointerId);
    pointers.set(e.pointerId, [e.clientX, e.clientY]);
    canvas.classList.add('dragging');
    if (pointers.size === 2) {
      const [a, b] = [...pointers.values()];
      pinch = { d: Math.hypot(a[0] - b[0], a[1] - b[1]), s: view.s };
    }
  });
  canvas.addEventListener('pointermove', (e) => {
    pointer = [e.clientX, e.clientY];
    const last = pointers.get(e.pointerId);
    if (last) {
      if (pointers.size === 1) {
        const dx=e.clientX-last[0], dy=e.clientY-last[1];
        if (camera && (e.shiftKey || (e.buttons & 2))) {
          camera.dragOrbit(dx,dy);
        } else {
          const move = delta(dx,dy);
          view.x -= move.x;
          view.z -= move.z;
        }
      }
      pointers.set(e.pointerId, [e.clientX, e.clientY]);
      if (pointers.size === 2 && pinch) {
        const [a, b] = [...pointers.values()];
        view.s = clampZoom(pinch.s * Math.hypot(a[0] - b[0], a[1] - b[1]) / pinch.d);
      }
    }
    hover = pointers.size ? null : pick(e.clientX, e.clientY);
  });
  const release = (e) => {
    pointers.delete(e.pointerId);
    if (pointers.size < 2) pinch = null;
    if (!pointers.size) canvas.classList.remove('dragging');
  };
  canvas.addEventListener('pointerup', release);
  canvas.addEventListener('pointercancel', release);
  canvas.addEventListener('pointerleave', () => { pointer = null; hover = null; });
  canvas.addEventListener('wheel', (e) => {
    e.preventDefault();
    const dx=e.clientX-view.w/2, dy=e.clientY-view.h/2;
    const before = delta(dx,dy);
    view.s = clampZoom(view.s * Math.exp(-e.deltaY * 0.0015));
    const after = delta(dx,dy);
    view.x += before.x-after.x;
    view.z += before.z-after.z;
  }, { passive: false });

  window.addEventListener('resize', () => { resize(); fit(); drawMarks(); });
  if (typeof ResizeObserver === 'function') {
    new ResizeObserver(() => {
      const w = canvas.clientWidth;
      const h = canvas.clientHeight;
      if (w <= 0 || h <= 0) return;
      const waking = view.w <= 1 || view.h <= 1;
      if (w === view.w && h === view.h && !waking) return;
      resize();
      if (waking) fit();
      drawMarks();
    }).observe(canvas);
  }
  resize();
  fit();
  if (window.location?.hash === '#3d') setMode(true);
  drawMarks();

  let then = performance.now();
  let hudAt = 0;
  function tick(now) {
    const dt = Math.min(0.1, (now - then) / 1000);
    then = now;
    if (cameraKeys.size) moveCamera(cameraKeys, dt);
    controls.classList.toggle('inactive', playing && now-controlsActiveAt>2000 && !settings.open && !controls.matches(':hover, :focus-within'));
    if (playing && cursor >= END) {
      if (autoplay.checked && roundIndex + 1 < rounds.length) selectRound(roundIndex + 1);
      else playing = false;
    } else if (playing) {
      cursor=Math.max(START,Math.min(END,cursor+dt*TPS*speed));
      tau=Math.max(START,Math.min(LAST,cursor));
    }
    try {
      // A paused mesh pass can be expensive on software WebGL. The HUD
      // still has its own wall-clock timers for panel and control fades.
      const key = camera && !playing ? [roundIndex,cursor,view.w,view.h,view.dpr,view.x,view.z,
        view.s,camera.yaw,camera.pitch,options.life,options.damage,options.opening,pointer,hover] : null;
      if (!key || !pausedFrame || key.some((value,i)=>value!==pausedFrame[i])) frame();
      pausedFrame = key;
      if (now - hudAt > 100 || cursor >= END || !playing) { updateHud(); hudAt = now; }
    } finally {
      requestAnimationFrame(tick);
    }
  }
  requestAnimationFrame(tick);

  // For a reader of the page who wants the state, and for checking it.
  window.player = {
    get data() { return data; }, get units() { return units; },
    get rebirths() { return rebirths; }, get events() { return events; },
    get buildings() { return buildings; }, get projectiles() { return projectiles; },
    get shields() { return shields; },
    get deployments() { return deployments; },
    rounds, selectRound, get roundIndex() { return roundIndex; },
    seek: (t) => setTau(t), play: () => { playing = true; }, pause: () => { playing = false; },
    get tau() { return tau; }, view, fit, snapshot,
    get startTick() { return START; }, get playhead() { return cursor; }, get endTick() { return END; },
    visualResolver,
    sampleUnitRig: (u, t) => unitRigAt(u, t),
    sampleProjectile: (p, t, nozzle = 0, lift3d = Boolean(camera)) => projectileAt(p, t, nozzle, lift3d),
    sampleFlight: (p, t, ago = 0.3, lift3d = Boolean(camera)) => {
      const head = projectileAt(p, t, 0, lift3d);
      return head ? flight(p, head, ago, t) : null;
    },
    samplePose: (u, t) => {
      const s = unitAt(u, t);
      if (!s) return null;
      const ug = !u.air && u.underground ? undergroundState(u, t, s) : null;
      return { ...unitPose(u, s, ug, t) };
    },
  };
})();
