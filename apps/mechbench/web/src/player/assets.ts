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

export interface LoadPlayerAssetsOptions {
  fetchImpl?: typeof fetch;
  bypassCache?: boolean;
}

let cachedPromise: Promise<PlayerAssetsBundle> | null = null;

export function emptyRosterAssets(): RosterAssetsBundle {
  return { units: {}, techs: {}, images: {} };
}

export function emptyArsenalAssets(): ArsenalAssetsBundle {
  return { skills: {}, equipment: {}, images: {} };
}

export function emptyTowerAssets(): TowerAssetsBundle {
  return { energy: {}, blueprints: {}, images: {} };
}

export function emptyCodexAssets(): UnitCodexBundle {
  return { units: {}, techs: {}, tags: {} };
}

export function emptyPlayerAssets(): PlayerAssetsBundle {
  return {
    roster: emptyRosterAssets(),
    arsenal: emptyArsenalAssets(),
    towers: emptyTowerAssets(),
    officers: {},
    codex: emptyCodexAssets(),
  };
}

export function resetPlayerAssetsCache(): void {
  cachedPromise = null;
}

function humanizeSlug(slug: string): string {
  return slug
    .replaceAll('_', ' ')
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function normalizeRoster(raw: unknown): RosterAssetsBundle {
  if (!isRecord(raw)) return emptyRosterAssets();
  return {
    units: isRecord(raw.units) ? (raw.units as Record<string, UnitPanelAsset>) : {},
    techs: isRecord(raw.techs) ? (raw.techs as Record<string, TechPanelAsset>) : {},
    images: isRecord(raw.images) ? (raw.images as Record<string, string>) : {},
  };
}

function normalizeArsenal(raw: unknown): ArsenalAssetsBundle {
  if (!isRecord(raw)) return emptyArsenalAssets();
  return {
    skills: isRecord(raw.skills) ? (raw.skills as Record<string, ArsenalAssetEntry>) : {},
    equipment: isRecord(raw.equipment) ? (raw.equipment as Record<string, ArsenalAssetEntry>) : {},
    images: isRecord(raw.images) ? (raw.images as Record<string, string>) : {},
  };
}

function normalizeTowers(raw: unknown): TowerAssetsBundle {
  if (!isRecord(raw)) return emptyTowerAssets();
  return {
    energy: isRecord(raw.energy) ? (raw.energy as Record<string, string>) : {},
    blueprints: isRecord(raw.blueprints) ? (raw.blueprints as Record<string, string>) : {},
    images: isRecord(raw.images) ? (raw.images as Record<string, string>) : {},
  };
}

function normalizeOfficers(raw: unknown): Record<string, OfficerAsset> {
  return isRecord(raw) ? (raw as Record<string, OfficerAsset>) : {};
}

function normalizeCodex(raw: unknown): UnitCodexBundle {
  if (!isRecord(raw)) return emptyCodexAssets();
  return {
    units: isRecord(raw.units) ? (raw.units as Record<string, UnitCodexEntry>) : {},
    techs: isRecord(raw.techs) ? (raw.techs as Record<string, { effect: BilingualCopy }>) : {},
    tags: isRecord(raw.tags) ? (raw.tags as Record<string, TagCodexEntry>) : {},
  };
}

export async function fetchOptionalJson<T>(
  relativePath: string,
  emptyDefault: () => T,
  normalize?: (raw: unknown) => T,
  fetchImpl: typeof fetch = fetch,
): Promise<T> {
  try {
    const res = await fetchImpl(relativePath);
    if (!res.ok) {
      return emptyDefault();
    }
    const raw: unknown = await res.json();
    if (normalize) {
      return normalize(raw);
    }
    return isRecord(raw) ? (raw as T) : emptyDefault();
  } catch {
    return emptyDefault();
  }
}

/**
 * Hydrates a loaded (or empty fallback) asset bundle with display names, tech
 * labels, base supply prices, and commander skill names from `catalog` so the
 * workbench remains functional with zero commercial artwork files.
 */
export function hydratePlayerAssets(
  bundle: PlayerAssetsBundle,
  catalog: CatalogJson | null,
): PlayerAssetsBundle {
  const roster: RosterAssetsBundle = {
    units: { ...(bundle.roster?.units ?? {}) },
    techs: { ...(bundle.roster?.techs ?? {}) },
    images: bundle.roster?.images ?? {},
  };
  const arsenal: ArsenalAssetsBundle = {
    skills: { ...(bundle.arsenal?.skills ?? {}) },
    equipment: { ...(bundle.arsenal?.equipment ?? {}) },
    images: bundle.arsenal?.images ?? {},
  };
  const towers: TowerAssetsBundle = {
    energy: bundle.towers?.energy ?? {},
    blueprints: bundle.towers?.blueprints ?? {},
    images: bundle.towers?.images ?? {},
  };
  const officers: Record<string, OfficerAsset> = bundle.officers ?? {};
  const codex: UnitCodexBundle = {
    units: bundle.codex?.units ?? {},
    techs: bundle.codex?.techs ?? {},
    tags: bundle.codex?.tags ?? {},
  };

  if (catalog) {
    for (const [kind, unit] of Object.entries(catalog.units ?? {})) {
      const displayName = unit.localization?.en || humanizeSlug(kind);
      const existing = roster.units[kind];
      if (!existing) {
        roster.units[kind] = { id: unit.id, name: displayName, portrait: '' };
      } else if (!existing.name) {
        roster.units[kind] = { ...existing, name: displayName };
      }
    }

    for (const unitTechs of Object.values(catalog.technologies ?? {})) {
      for (const [slug, tech] of Object.entries(unitTechs ?? {})) {
        const key = String(tech.id);
        const displayName = tech.localization?.en || tech.name || humanizeSlug(slug);
        const existing = roster.techs[key];
        if (!existing) {
          roster.techs[key] = {
            name: displayName,
            effect: '',
            icon: '',
            base_supply: tech.supply,
          };
        } else {
          roster.techs[key] = {
            ...existing,
            name: existing.name || displayName,
            base_supply: existing.base_supply ?? tech.supply,
          };
        }
      }
    }

    for (const [slug, skill] of Object.entries(catalog.commander_skills ?? {})) {
      const key = String(skill.id);
      const displayName = skill.localization?.en || humanizeSlug(slug);
      const existing = arsenal.skills[key];
      if (!existing) {
        arsenal.skills[key] = {
          kind: slug,
          name: displayName,
          effect: '',
          icon: '',
        };
      } else if (!existing.name) {
        arsenal.skills[key] = { ...existing, name: displayName };
      }
    }
  }

  return { roster, arsenal, towers, officers, codex };
}

/**
 * Loads the optional visual artwork bundles once (portraits, tech icons,
 * skill/equipment icons, tower icons, and officer descriptions). Missing or
 * HTTP 404 bundles degrade cleanly to empty defaults, and display names / tech
 * supply prices are synthesized from `catalog`.
 */
export function loadPlayerAssets(
  catalog: CatalogJson | null,
  options?: LoadPlayerAssetsOptions,
): Promise<PlayerAssetsBundle> {
  const fetchImpl = options?.fetchImpl ?? fetch;
  const fetchAll = () =>
    Promise.all([
      fetchOptionalJson<RosterAssetsBundle>(
        './player/unit-panels.json',
        emptyRosterAssets,
        normalizeRoster,
        fetchImpl,
      ),
      fetchOptionalJson<ArsenalAssetsBundle>(
        './player/arsenal.json',
        emptyArsenalAssets,
        normalizeArsenal,
        fetchImpl,
      ),
      fetchOptionalJson<TowerAssetsBundle>(
        './player/tower-cards.json',
        emptyTowerAssets,
        normalizeTowers,
        fetchImpl,
      ),
      fetchOptionalJson<Record<string, OfficerAsset>>(
        './player/officers.json',
        () => ({}),
        normalizeOfficers,
        fetchImpl,
      ),
      fetchOptionalJson<UnitCodexBundle>(
        './player/unit-codex.json',
        emptyCodexAssets,
        normalizeCodex,
        fetchImpl,
      ),
    ]).then(([roster, arsenal, towers, officers, codex]) => ({
      roster,
      arsenal,
      towers,
      officers,
      codex,
    }));

  const pending = options?.bypassCache
    ? fetchAll()
    : (cachedPromise ??= fetchAll());

  return pending.then((bundle) => hydratePlayerAssets(bundle, catalog));
}

/**
 * Populates officer effect prose from `officers.json` before passing a pure
 * `mechcore-engine` Timeline into the 1:1 player stage.
 */
export function enrichTimelineOfficers(
  timeline: Timeline,
  officers: Record<string, OfficerAsset> | null | undefined,
): Timeline {
  const officerMap = officers ?? {};
  const cores = timeline.cores.map((core) => ({
    ...core,
    officers: (core.officers ?? []).map((off) => {
      const entry = officerMap[String(off.id)];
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
