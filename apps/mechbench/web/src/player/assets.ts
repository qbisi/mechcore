import type { CatalogJson } from '../types/engine';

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
  names?: {
    energy: Record<string, string>;
    blueprints: Record<string, string>;
  };
  images: Record<string, string>;
}

export interface OfficerAsset {
  id?: number;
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
 * Hydrates a loaded (or empty fallback) asset bundle with semantic-keyed
 * display names, tech labels, base supply prices, commander skills,
 * equipments, tower cards, and officers from `catalog` so the workbench
 * consumes Timeline v2 semantic keys cleanly even with zero artwork files.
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
    energy: { ...(bundle.towers?.energy ?? {}) },
    blueprints: { ...(bundle.towers?.blueprints ?? {}) },
    names: {
      energy: { ...(bundle.towers?.names?.energy ?? {}) },
      blueprints: { ...(bundle.towers?.names?.blueprints ?? {}) },
    },
    images: bundle.towers?.images ?? {},
  };
  const rawOfficers: Record<string, OfficerAsset> = bundle.officers ?? {};
  const officers: Record<string, OfficerAsset> = {};
  for (const [k, v] of Object.entries(rawOfficers)) {
    if (!/^\d+$/.test(k)) {
      officers[k] = v;
    }
  }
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

    const rawRosterTechs = bundle.roster?.techs ?? {};
    for (const [unitKind, unitTechs] of Object.entries(catalog.technologies ?? {})) {
      for (const [slug, tech] of Object.entries(unitTechs ?? {})) {
        const idKey = String(tech.id);
        const scopedKey = `${unitKind}:${slug}`;
        const displayName = tech.localization?.en || tech.name || humanizeSlug(slug);
        const exactRaw = rawRosterTechs[scopedKey] ?? rawRosterTechs[idKey];
        const raw = exactRaw ?? rawRosterTechs[slug];
        const entry: TechPanelAsset = raw
          ? {
              ...raw,
              name: raw.name || displayName,
              base_supply: exactRaw ? (exactRaw.base_supply ?? tech.supply) : tech.supply,
            }
          : {
              name: displayName,
              effect: '',
              icon: '',
              base_supply: tech.supply,
            };
        roster.techs[idKey] = entry;
        roster.techs[scopedKey] = entry;
        if (!roster.techs[slug]) {
          roster.techs[slug] = entry;
        }
      }
    }

    for (const [slug, skill] of Object.entries(catalog.commander_skills ?? {})) {
      const idKey = String(skill.id);
      const displayName = skill.localization?.en || skill.name || humanizeSlug(slug);
      const raw = arsenal.skills[slug] ?? arsenal.skills[idKey];
      arsenal.skills[slug] = raw
        ? { ...raw, kind: raw.kind || slug, name: raw.name || displayName }
        : { kind: slug, name: displayName, effect: '', icon: '' };
    }

    for (const [slug, eq] of Object.entries(catalog.equipments ?? {})) {
      const idKey = String(eq.id);
      const displayName = eq.localization?.en || eq.name || humanizeSlug(slug);
      const raw = arsenal.equipment[slug] ?? arsenal.equipment[idKey];
      arsenal.equipment[slug] = raw
        ? { ...raw, kind: raw.kind || slug, name: raw.name || displayName }
        : { kind: slug, name: displayName, effect: '', icon: '' };
    }

    for (const [slug, skill] of Object.entries(catalog.energy_tower_skills ?? {})) {
      const idKey = String(skill.id);
      const iconKey = towers.energy[slug] ?? towers.energy[idKey];
      if (iconKey) towers.energy[slug] = iconKey;
      towers.names!.energy[slug] = skill.localization?.en || skill.name || humanizeSlug(slug);
    }

    for (const [slug, bp] of Object.entries(catalog.blueprints ?? {})) {
      const idKey = String(bp.id);
      const iconKey = towers.blueprints[slug] ?? towers.blueprints[idKey];
      if (iconKey) towers.blueprints[slug] = iconKey;
      towers.names!.blueprints[slug] = bp.localization?.en || bp.name || humanizeSlug(slug);
    }

    for (const [slug, officer] of Object.entries(catalog.officers ?? {})) {
      const idKey = String(officer.id);
      const displayName = officer.localization?.en || officer.name || humanizeSlug(slug);
      const raw = rawOfficers[slug] ?? rawOfficers[idKey];
      officers[slug] = {
        id: officer.id,
        name: raw?.name || displayName,
        effect: raw?.effect || '',
      };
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
