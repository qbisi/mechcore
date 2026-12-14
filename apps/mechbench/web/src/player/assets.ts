import type { CatalogJson, Timeline } from '../types/engine';

export interface UnitPanelAsset {
  id: number;
  name: string;
  portrait: string;
}

export interface TechPanelAsset {
  name: string;
  effect: string;
  icon: string;
  base_supply?: number;
}

export interface RosterAssetsBundle {
  units: Record<string, UnitPanelAsset>;
  techs: Record<string, TechPanelAsset>;
  images: Record<string, string>;
}

export interface ArsenalAssetEntry {
  kind: string;
  name: string;
  effect: string;
  icon: string;
}

export interface ArsenalAssetsBundle {
  skills: Record<string, ArsenalAssetEntry>;
  equipment: Record<string, ArsenalAssetEntry>;
  images: Record<string, string>;
}

export interface TowerAssetsBundle {
  energy: Record<string, string>;
  blueprints: Record<string, string>;
  images: Record<string, string>;
}

export interface OfficerAsset {
  id: number;
  name: string;
  effect: string;
}

export interface BilingualCopy {
  en: string;
  zh: string;
}

export interface UnitTagRef {
  id: number;
  tech_id: number;
}

export interface TagCodexEntry {
  name: BilingualCopy;
  description: BilingualCopy;
  sort: number;
}

export interface UnitCodexEntry {
  sort: number;
  subtitle: BilingualCopy;
  description: BilingualCopy;
  default_loadout: number[];
  tech_order: number[];
  tags?: UnitTagRef[];
}

export interface UnitCodexBundle {
  units: Record<string, UnitCodexEntry>;
  techs: Record<string, { effect: BilingualCopy }>;
  tags?: Record<string, TagCodexEntry>;
}

export interface PlayerAssetsBundle {
  roster: RosterAssetsBundle;
  arsenal: ArsenalAssetsBundle;
  towers: TowerAssetsBundle;
  officers: Record<string, OfficerAsset>;
  codex: UnitCodexBundle;
}

let cachedPromise: Promise<PlayerAssetsBundle> | null = null;

async function fetchJson<T>(relativePath: string): Promise<T> {
  const res = await fetch(relativePath);
  if (!res.ok) {
    throw new Error(`Failed to load ${relativePath} (${res.status})`);
  }
  return (await res.json()) as T;
}

/**
 * Loads the embedded native visual artwork bundles once (portraits, tech icons,
 * skill/equipment icons, tower icons, and officer descriptions). Base tech
 * supply prices are hydrated dynamically from `catalog` so prices stay single-sourced.
 */
export function loadPlayerAssets(catalog: CatalogJson | null): Promise<PlayerAssetsBundle> {
  if (!cachedPromise) {
    cachedPromise = Promise.all([
      fetchJson<RosterAssetsBundle>('./player/unit-panels.json'),
      fetchJson<ArsenalAssetsBundle>('./player/arsenal.json'),
      fetchJson<TowerAssetsBundle>('./player/tower-cards.json'),
      fetchJson<Record<string, OfficerAsset>>('./player/officers.json'),
      fetchJson<UnitCodexBundle>('./player/unit-codex.json'),
    ]).then(([roster, arsenal, towers, officers, codex]) => ({
      roster,
      arsenal,
      towers,
      officers,
      codex,
    }));
  }
  return cachedPromise.then((bundle) => {
    if (catalog) {
      applyCatalogTechPrices(bundle.roster, catalog);
    }
    return bundle;
  });
}

function applyCatalogTechPrices(roster: RosterAssetsBundle, catalog: CatalogJson): void {
  for (const unitTechs of Object.values(catalog.technologies)) {
    for (const tech of Object.values(unitTechs)) {
      const entry = roster.techs[String(tech.id)];
      if (entry && entry.base_supply == null) {
        entry.base_supply = tech.supply;
      }
    }
  }
}

/**
 * Populates officer effect prose from `officers.json` before passing a pure
 * `mechcore-engine` Timeline into the 1:1 player stage.
 */
export function enrichTimelineOfficers(
  timeline: Timeline,
  officers: Record<string, OfficerAsset>,
): Timeline {
  const cores = timeline.cores.map((core) => ({
    ...core,
    officers: (core.officers ?? []).map((off) => {
      const entry = officers[String(off.id)];
      return entry
        ? { id: off.id, name: entry.name, effect: entry.effect }
        : {
            id: off.id,
            name: off.name,
            effect: off.effect || 'Description unavailable',
          };
    }),
  })) as [Timeline['cores'][0], Timeline['cores'][1]];
  return { ...timeline, cores };
}
