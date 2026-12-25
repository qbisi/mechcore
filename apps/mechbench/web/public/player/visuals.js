// 5-layer ModPack visual resolution engine and namespaced (`builtin:*` / `custom:*`)
// VFX preset & model rig registry per `docs/spec/document/pack.md`.
//
// Resolution order (lowest to highest priority):
//   1) Procedural geometric fallback (`PROCEDURAL_DEFAULTS`)
//   2) `manifest.defaults` (`skills.<SkillPathKind>`, `terrains.<key>`, `shields.<key>`)
//   3) Entity visual spec (`manifest.units.<unit_key>`, `buildings.<key>`, `commander_skills.<key>`, `buffs.<key>`)
//   4) Active modifiers' `visual_overrides` (`technologies` -> `equipments` -> `buffs`,
//      lexicographical within each tier, applied via RFC 7396 dot-path merge)
//   5) Runtime physical truth from `Timeline` (`radius`, `sweep`, `start_tick`, `end_tick`,
//      `impact_tick`, targets) — never overridden by static manifest entries.
'use strict';

const Visuals = (() => {
  const BUILTIN_VFX_NAMES = new Set([
    'builtin:projectile',
    'builtin:beam',
    'builtin:lightning',
    'builtin:control_beam',
    'builtin:sweep_beam',
    'builtin:melee_arc',
    'builtin:ring_slash',
    'builtin:explosion_ring',
    'builtin:area_ring',
    'builtin:orbital_beam',
    'builtin:shield_dome',
    'builtin:ground_patch',
  ]);

  const BUILTIN_RIG_NAMES = new Set([
    'builtin:default',
    'builtin:turret',
    'builtin:standing',
  ]);

  const FORBIDDEN_PATH_SEGMENTS = new Set(['__proto__', 'constructor', 'prototype']);

  // Layer 1: host procedural geometric fallback by SkillPathKind.
  const PROCEDURAL_SKILL_DEFAULTS = {
    projectile: {
      vfx: {
        preset: 'builtin:projectile',
        params: { style: 'bolt', color: '#f4f4f4', trail: 8, head: 0.6, width: 0.5 },
      },
    },
    direct: {
      anim: { type: 'melee_swing', windup_s: 0.25, duration_s: 0.6 },
      vfx: {
        preset: 'builtin:melee_arc',
        params: { style: 'sparks', color: '#ff9f43', life: 0.3 },
      },
    },
    laser: {
      vfx: {
        preset: 'builtin:beam',
        params: { outer: '#3f78ff', inner: '#ffffff', width: 1.8, fade_s: 0.3 },
      },
    },
    sweep: {
      vfx: {
        preset: 'builtin:sweep_beam',
        params: {
          outer: '#bc35ff',
          mid: '#f975ff',
          inner: '#fff0ff',
          beam_outer: '#9933ff',
          beam_mid: '#f975ff',
          beam_inner: '#ffffff',
          shield_color: '#74d8ff',
          fade_s: 0.7,
        },
      },
    },
    around: {
      anim: { type: 'spin', windup_s: 0.65, duration_s: 1.7 },
      vfx: {
        preset: 'builtin:ring_slash',
        params: { color: '#ffc46b', blade_color: '#ffffff', spark_color: '#ffa13a', life: 0.85 },
      },
    },
    control_beam: {
      vfx: {
        preset: 'builtin:control_beam',
        params: {
          outer: '#3200ff',
          inner: '#9fb6ff',
          chain: '#ff00a0',
          emitter_glow: '#1cfefc',
          width: 1.2,
          fade_s: 0.5,
        },
      },
    },
    suicide: {
      vfx: {
        preset: 'builtin:explosion_ring',
        params: { color: '#ff9a3a', life: 0.5 },
      },
    },
    support: {
      vfx: {
        preset: 'builtin:area_ring',
        params: { color: '#38bdf8' },
      },
    },
  };

  const PROCEDURAL_SHIELD_DEFAULT = {
    preset: 'builtin:shield_dome',
    params: { color: '#38bdf8', opacity: 0.35 },
  };

  const PROCEDURAL_TERRAIN_DEFAULT = {
    preset: 'builtin:ground_patch',
    params: { color: '#1f2937', opacity: 0.55 },
  };

  function isPlainObject(value) {
    return typeof value === 'object' && value !== null && !Array.isArray(value);
  }

  function deepClone(value) {
    if (Array.isArray(value)) return value.map(deepClone);
    if (isPlainObject(value)) {
      const out = {};
      for (const [k, v] of Object.entries(value)) {
        out[k] = deepClone(v);
      }
      return out;
    }
    return value;
  }

  // RFC 7396 JSON Merge Patch (deterministic object merge, null deletes key,
  // arrays and scalars replace wholesale).
  function mergePatch(target, patch) {
    if (!isPlainObject(patch)) {
      return deepClone(patch);
    }
    const base = isPlainObject(target) ? deepClone(target) : {};
    for (const key of Object.keys(patch).sort()) {
      if (FORBIDDEN_PATH_SEGMENTS.has(key)) continue;
      const val = patch[key];
      if (val === null) {
        delete base[key];
      } else if (val !== undefined) {
        base[key] = mergePatch(base[key], val);
      }
    }
    return base;
  }

  function applyDotPathOverride(root, dotPath, value) {
    if (typeof dotPath !== 'string' || !dotPath) return root;
    const segments = dotPath.split('.');
    if (segments.some((s) => !s || FORBIDDEN_PATH_SEGMENTS.has(s))) {
      return root;
    }
    let cursor = root;
    for (let i = 0; i < segments.length - 1; i++) {
      const seg = segments[i];
      if (!isPlainObject(cursor[seg])) {
        cursor[seg] = {};
      }
      cursor = cursor[seg];
    }
    const leaf = segments[segments.length - 1];
    if (value === null) {
      delete cursor[leaf];
    } else if (value !== undefined) {
      cursor[leaf] = mergePatch(cursor[leaf], value);
    }
    return root;
  }

  function applyVisualOverrides(target, overridesMap) {
    if (!isPlainObject(overridesMap)) return target;
    for (const dotPath of Object.keys(overridesMap).sort()) {
      applyDotPathOverride(target, dotPath, overridesMap[dotPath]);
    }
    return target;
  }

  function sortedUniqueStrings(items) {
    if (!Array.isArray(items) || items.length === 0) return [];
    const seen = new Set();
    const out = [];
    for (const item of items) {
      if (typeof item === 'string' && item && !seen.has(item)) {
        seen.add(item);
        out.push(item);
      }
    }
    out.sort();
    return out;
  }

  // Converts a resolved `VfxRef` into normalized projectile drawing parameters.
  function normalizeProjectileLook(vfx) {
    const p = vfx?.params || {};
    const style = p.style || 'bolt';
    const scale = typeof p.scale === 'number' && p.scale > 0 ? p.scale : 1;
    const color = p.color || p.colour || '#f4f4f4';
    const look = {
      preset: vfx?.effectivePreset || vfx?.preset || 'builtin:projectile',
      requestedPreset: vfx?.preset || 'builtin:projectile',
      usedFallback: Boolean(vfx?.usedFallback),
      style,
      colour: color,
      color,
      core: p.core,
      tail: p.tail,
      sparks: p.sparks || color,
      flame: p.flame || color,
      ring: p.ring || color,
      trail: (typeof p.trail === 'number' ? p.trail : 8) * (style === 'bolt' ? 1 : scale),
      head: (typeof p.head === 'number' ? p.head : 0.6) * scale,
      width: (typeof p.width === 'number' ? p.width : (style === 'missile' ? 0.9 : 0.5)) * scale,
      length: (typeof p.length === 'number' ? p.length : 3.6) * scale,
      size: (typeof p.size === 'number' ? p.size : 4) * scale,
      smoke: typeof p.smoke === 'number' ? p.smoke : (style === 'missile' ? 0.9 : 0),
      impact_preset: p.impact_preset,
      impact_fallback: p.impact_fallback,
      impact_color: p.impact_color,
      impact_radius: p.impact_radius,
      impact_life: p.impact_life,
      impact_smoke: p.impact_smoke,
      impact_sparks: p.impact_sparks,
      params: p,
    };
    return look;
  }

  // Converts a resolved `VfxRef` into normalized beam drawing parameters.
  function normalizeBeamLook(vfx) {
    const p = vfx?.params || {};
    const effective = vfx?.effectivePreset || vfx?.preset || 'builtin:beam';
    const style = p.style
      || (effective === 'builtin:lightning' ? 'lightning'
        : effective === 'builtin:control_beam' ? 'control'
          : 'laser');
    const outer = p.outer || p.color || p.colour || '#3f78ff';
    return {
      preset: effective,
      requestedPreset: vfx?.preset || 'builtin:beam',
      usedFallback: Boolean(vfx?.usedFallback),
      style,
      outer,
      inner: p.inner || '#ffffff',
      end: p.end,
      chain: p.chain,
      emitter_glow: p.emitter_glow || '#1cfefc',
      mid: p.mid || '#f975ff',
      beam_outer: p.beam_outer || outer,
      beam_mid: p.beam_mid || p.mid || '#f975ff',
      beam_inner: p.beam_inner || p.inner || '#ffffff',
      shield_color: p.shield_color || '#74d8ff',
      width: typeof p.width === 'number' && p.width > 0 ? p.width : 1.8,
      life: typeof p.fade_s === 'number' ? p.fade_s : (typeof p.life === 'number' ? p.life : 0.3),
      params: p,
    };
  }

  function createRegistry() {
    const customVfx = new Map();
    const customRigs = new Map();

    function registerCustomVfx(id, handler) {
      if (typeof id !== 'string' || !id.startsWith('custom:')) {
        throw new Error(`custom VFX preset id must start with "custom:", got ${JSON.stringify(id)}`);
      }
      customVfx.set(id, handler);
    }

    function unregisterCustomVfx(id) {
      return customVfx.delete(id);
    }

    function hasCustomVfx(id) {
      return customVfx.has(id);
    }

    function registerCustomRig(id, spec) {
      if (typeof id !== 'string' || !id.startsWith('custom:')) {
        throw new Error(`custom rig id must start with "custom:", got ${JSON.stringify(id)}`);
      }
      customRigs.set(id, spec);
    }

    function unregisterCustomRig(id) {
      return customRigs.delete(id);
    }

    function hasCustomRig(id) {
      return customRigs.has(id);
    }

    function resolveVfx(vfxRef, defaultBuiltin = 'builtin:projectile') {
      const ref = isPlainObject(vfxRef) ? vfxRef : {};
      const requested = typeof ref.preset === 'string' && ref.preset ? ref.preset : defaultBuiltin;
      const params = isPlainObject(ref.params) ? deepClone(ref.params) : {};
      if (requested.startsWith('custom:')) {
        if (customVfx.has(requested)) {
          return {
            preset: requested,
            effectivePreset: requested,
            fallback: ref.fallback || defaultBuiltin,
            isCustom: true,
            usedFallback: false,
            handler: customVfx.get(requested),
            params,
          };
        }
        // Unregistered custom:* silently degrades to mandatory fallback (builtin:*).
        const fb = typeof ref.fallback === 'string' && BUILTIN_VFX_NAMES.has(ref.fallback)
          ? ref.fallback
          : defaultBuiltin;
        return {
          preset: requested,
          effectivePreset: fb,
          fallback: fb,
          isCustom: false,
          usedFallback: true,
          handler: null,
          params,
        };
      }
      const effective = BUILTIN_VFX_NAMES.has(requested) ? requested : defaultBuiltin;
      return {
        preset: requested,
        effectivePreset: effective,
        fallback: null,
        isCustom: false,
        usedFallback: effective !== requested,
        handler: null,
        params,
      };
    }

    function resolveRig(modelRef) {
      const ref = isPlainObject(modelRef) ? modelRef : {};
      const requested = typeof ref.rig === 'string' && ref.rig ? ref.rig : 'builtin:default';
      const scale = typeof ref.scale === 'number' && ref.scale > 0 ? ref.scale : 1;
      if (requested.startsWith('custom:')) {
        if (customRigs.has(requested)) {
          return {
            rig: requested,
            effectiveRig: requested,
            fallbackRig: ref.fallback_rig || 'builtin:default',
            isCustom: true,
            usedFallback: false,
            spec: customRigs.get(requested),
            scale,
            src: ref.src || null,
          };
        }
        const fb = typeof ref.fallback_rig === 'string' && BUILTIN_RIG_NAMES.has(ref.fallback_rig)
          ? ref.fallback_rig
          : 'builtin:default';
        return {
          rig: requested,
          effectiveRig: fb,
          fallbackRig: fb,
          isCustom: false,
          usedFallback: true,
          spec: null,
          scale,
          src: ref.src || null,
        };
      }
      const effective = BUILTIN_RIG_NAMES.has(requested) ? requested : 'builtin:default';
      return {
        rig: requested,
        effectiveRig: effective,
        fallbackRig: null,
        isCustom: false,
        usedFallback: effective !== requested,
        spec: null,
        scale,
        src: ref.src || null,
      };
    }

    return {
      BUILTIN_VFX_NAMES,
      BUILTIN_RIG_NAMES,
      registerCustomVfx,
      unregisterCustomVfx,
      hasCustomVfx,
      registerCustomRig,
      unregisterCustomRig,
      hasCustomRig,
      resolveVfx,
      resolveRig,
    };
  }

  function createResolver(manifest, registry = createRegistry()) {
    const safeManifest = isPlainObject(manifest) ? manifest : {};
    // Thin ModPack manifests nest renderer-owned rules under `manifest.visuals`;
    // private legacy `./player/manifest.json` keeps them at top level.
    const visualRoot = isPlainObject(safeManifest.visuals) ? safeManifest.visuals : safeManifest;
    const defaults = isPlainObject(visualRoot.defaults) ? visualRoot.defaults : {};
    const unitsMap = isPlainObject(visualRoot.units) ? visualRoot.units : {};
    const techsMap = isPlainObject(visualRoot.technologies) ? visualRoot.technologies : {};
    const equipsMap = isPlainObject(visualRoot.equipments) ? visualRoot.equipments : {};
    const buffsMap = isPlainObject(visualRoot.buffs) ? visualRoot.buffs : {};
    const buildingsMap = isPlainObject(visualRoot.buildings) ? visualRoot.buildings : {};
    const commanderSkillsMap = isPlainObject(visualRoot.commander_skills) ? visualRoot.commander_skills : {};

    // Applies Layer 4 `visual_overrides` in strict spec order:
    //   technologies (lexicographical) -> equipments (lexicographical) -> buffs (lexicographical)
    function applyModifierTiers(tree, unitKey, modifiers) {
      if (!modifiers) return tree;
      const unitTechSpecs = isPlainObject(techsMap[unitKey]) ? techsMap[unitKey] : null;
      if (unitTechSpecs) {
        for (const techKey of sortedUniqueStrings(modifiers.technologies)) {
          const spec = unitTechSpecs[techKey];
          if (spec && isPlainObject(spec.visual_overrides)) {
            applyVisualOverrides(tree, spec.visual_overrides);
          }
        }
      }
      for (const equipKey of sortedUniqueStrings(modifiers.equipments)) {
        const spec = equipsMap[equipKey];
        if (spec && isPlainObject(spec.visual_overrides)) {
          applyVisualOverrides(tree, spec.visual_overrides);
        }
      }
      for (const buffKey of sortedUniqueStrings(modifiers.buffs)) {
        const spec = buffsMap[buffKey];
        if (spec && isPlainObject(spec.visual_overrides)) {
          applyVisualOverrides(tree, spec.visual_overrides);
        }
      }
      return tree;
    }

    // Resolves a unit's skill binding through all 5 layers.
    function resolveUnitSkill({
      unitKey,
      skillKey = 'main',
      pathKind = 'projectile',
      modifiers = null,
      runtime = null,
    }) {
      // Layer 1: procedural geometric fallback
      const layer1 = deepClone(PROCEDURAL_SKILL_DEFAULTS[pathKind] || PROCEDURAL_SKILL_DEFAULTS.projectile);
      // Layer 2: manifest.defaults.skills.<pathKind>
      const defaultSkill = isPlainObject(defaults.skills) ? defaults.skills[pathKind] : null;
      let binding = defaultSkill ? mergePatch(layer1, defaultSkill) : layer1;
      // Layer 3: manifest.units.<unitKey>.skills.<skillKey>
      const unitSpec = isPlainObject(unitsMap[unitKey]) ? unitsMap[unitKey] : {};
      const entitySkill = isPlainObject(unitSpec.skills) ? unitSpec.skills[skillKey] : null;
      if (entitySkill) {
        binding = mergePatch(binding, entitySkill);
      }

      // Layer 4: active modifiers visual_overrides (technologies -> equipments -> buffs)
      const tree = {
        model: unitSpec.model ? deepClone(unitSpec.model) : undefined,
        skills: { [skillKey]: binding },
        states: isPlainObject(unitSpec.states) ? deepClone(unitSpec.states) : {},
      };
      applyModifierTiers(tree, unitKey, modifiers);

      const finalBinding = isPlainObject(tree.skills?.[skillKey]) ? tree.skills[skillKey] : binding;
      const defaultBuiltin = PROCEDURAL_SKILL_DEFAULTS[pathKind]?.vfx?.preset || 'builtin:projectile';
      const resolvedVfx = registry.resolveVfx(finalBinding.vfx, defaultBuiltin);
      const resolvedAnim = isPlainObject(finalBinding.anim) ? deepClone(finalBinding.anim) : null;

      // Layer 5: runtime physical truth from Timeline always wins unconditionally.
      const resolvedRuntime = isPlainObject(runtime) ? { ...runtime } : {};
      return {
        unitKey,
        skillKey,
        pathKind,
        anim: resolvedAnim,
        vfx: resolvedVfx,
        runtime: resolvedRuntime,
      };
    }

    // Resolves a unit's custom state machine visual (`states.<machine>.<state>`) through layers 1-5.
    function resolveUnitState({
      unitKey,
      machine,
      state,
      modifiers = null,
      runtime = null,
    }) {
      const unitSpec = isPlainObject(unitsMap[unitKey]) ? unitsMap[unitKey] : {};
      const baseState = isPlainObject(unitSpec.states?.[machine]?.[state])
        ? deepClone(unitSpec.states[machine][state])
        : {};
      const tree = {
        states: { [machine]: { [state]: baseState } },
      };
      applyModifierTiers(tree, unitKey, modifiers);
      const finalBinding = isPlainObject(tree.states?.[machine]?.[state])
        ? tree.states[machine][state]
        : baseState;
      return {
        unitKey,
        machine,
        state,
        anim: isPlainObject(finalBinding.anim) ? deepClone(finalBinding.anim) : null,
        vfx: finalBinding.vfx ? registry.resolveVfx(finalBinding.vfx, 'builtin:area_ring') : null,
        runtime: isPlainObject(runtime) ? { ...runtime } : {},
      };
    }

    // Resolves a unit's model rig (layers 1, 3, 4).
    function resolveUnitModel(unitKey, modifiers = null) {
      const unitSpec = isPlainObject(unitsMap[unitKey]) ? unitsMap[unitKey] : {};
      const tree = {
        model: unitSpec.model ? deepClone(unitSpec.model) : {},
      };
      applyModifierTiers(tree, unitKey, modifiers);
      return registry.resolveRig(tree.model);
    }

    // Resolves a building's VFX & model rig.
    function resolveBuilding(buildingKey, defaultPathKind = 'projectile') {
      const layer1 = deepClone(PROCEDURAL_SKILL_DEFAULTS[defaultPathKind] || PROCEDURAL_SKILL_DEFAULTS.projectile);
      const defaultSkill = isPlainObject(defaults.skills) ? defaults.skills[defaultPathKind] : null;
      const base = defaultSkill ? mergePatch(layer1, defaultSkill) : layer1;
      const spec = isPlainObject(buildingsMap[buildingKey]) ? buildingsMap[buildingKey] : {};
      const mergedVfx = spec.vfx ? mergePatch(base.vfx, spec.vfx) : base.vfx;
      const defaultBuiltin = PROCEDURAL_SKILL_DEFAULTS[defaultPathKind]?.vfx?.preset || 'builtin:projectile';
      return {
        buildingKey,
        model: spec.model ? registry.resolveRig(spec.model) : registry.resolveRig(null),
        vfx: registry.resolveVfx(mergedVfx, defaultBuiltin),
      };
    }

    // Resolves a commander skill's telegraph & impact VFX.
    function resolveCommanderSkill(skillKey) {
      const spec = isPlainObject(commanderSkillsMap[skillKey]) ? commanderSkillsMap[skillKey] : {};
      return {
        skillKey,
        telegraph: spec.telegraph ? registry.resolveVfx(spec.telegraph, 'builtin:area_ring') : null,
        vfx: spec.vfx ? registry.resolveVfx(spec.vfx, 'builtin:explosion_ring') : null,
      };
    }

    // Resolves a shield dome visual (Layer 1 -> Layer 2 defaults.shields.<key>).
    function resolveShield(shieldKey = 'default') {
      const def = isPlainObject(defaults.shields)
        ? (defaults.shields[shieldKey] || defaults.shields.default || null)
        : null;
      const merged = def ? mergePatch(PROCEDURAL_SHIELD_DEFAULT, def) : deepClone(PROCEDURAL_SHIELD_DEFAULT);
      return registry.resolveVfx(merged, 'builtin:shield_dome');
    }

    // Resolves a terrain patch visual (Layer 1 -> Layer 2 defaults.terrains.<key>).
    function resolveTerrain(terrainKey) {
      const def = isPlainObject(defaults.terrains)
        ? (defaults.terrains[terrainKey] || defaults.terrains.default || null)
        : null;
      const merged = def ? mergePatch(PROCEDURAL_TERRAIN_DEFAULT, def) : deepClone(PROCEDURAL_TERRAIN_DEFAULT);
      return registry.resolveVfx(merged, 'builtin:ground_patch');
    }

    // Resolves a buff's own surface/status VFX.
    function resolveBuff(buffKey) {
      const spec = isPlainObject(buffsMap[buffKey]) ? buffsMap[buffKey] : null;
      if (!spec || !spec.vfx) return null;
      return registry.resolveVfx(spec.vfx, 'builtin:area_ring');
    }

    return {
      manifest: safeManifest,
      registry,
      resolveUnitSkill,
      resolveUnitState,
      resolveUnitModel,
      resolveBuilding,
      resolveCommanderSkill,
      resolveShield,
      resolveTerrain,
      resolveBuff,
    };
  }

  return {
    BUILTIN_VFX_NAMES,
    BUILTIN_RIG_NAMES,
    PROCEDURAL_SKILL_DEFAULTS,
    mergePatch,
    applyVisualOverrides,
    normalizeProjectileLook,
    normalizeBeamLook,
    createRegistry,
    createResolver,
  };
})();
