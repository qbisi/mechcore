import type {
  AssetRefJson,
  AssetsManifestJson,
  CatalogJson,
  I18nEntryJson,
  I18nLocaleTableJson,
  ModPackAssetsJson,
} from '../types/engine';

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

export type PlayerAssetsSource = 'modpack' | 'private' | 'fallback';

export interface PlayerAssetsBundle {
  source: PlayerAssetsSource;
  manifest: AssetsManifestJson | null;
  i18n: Record<string, I18nLocaleTableJson>;
  roster: RosterAssetsBundle;
  arsenal: ArsenalAssetsBundle;
  towers: TowerAssetsBundle;
  officers: Record<string, OfficerAsset>;
  codex: UnitCodexBundle;
}

export interface LoadPlayerAssetsOptions {
  packAssets?: ModPackAssetsJson | null;
  locale?: string;
  resolveAssetUrl?: (ref: AssetRefJson) => Promise<string | null>;
  fetchImpl?: typeof fetch;
  bypassCache?: boolean;
}

export interface HydratePlayerAssetsOptions {
  packAssets?: ModPackAssetsJson | null;
  locale?: string;
}

export type FlatI18nDomain =
  | 'units'
  | 'equipments'
  | 'commander_skills'
  | 'officers'
  | 'energy_tower_skills'
  | 'buildings'
  | 'buffs';

export type I18nFieldName = keyof I18nEntryJson;

let cachedPrivatePromise: Promise<PlayerAssetsBundle> | null = null;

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
    source: 'fallback',
    manifest: null,
    i18n: {},
    roster: emptyRosterAssets(),
    arsenal: emptyArsenalAssets(),
    towers: emptyTowerAssets(),
    officers: {},
    codex: emptyCodexAssets(),
  };
}

export function resetPlayerAssetsCache(): void {
  cachedPrivatePromise = null;
}

/**
 * Converts a `snake_case` or `kebab-case` semantic key into Title Case for
 * the final localization fallback (matching `mechcore_document::prettify_key`).
 */
export function prettifyKey(slug: string): string {
  const words = String(slug)
    .split(/[_-]+/)
    .filter(Boolean)
    .map((segment) => segment.charAt(0).toUpperCase() + segment.slice(1));
  return words.length > 0 ? words.join(' ') : slug;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isAssetRef(value: unknown): value is AssetRefJson {
  return (
    isRecord(value) &&
    typeof value.pack_id === 'string' &&
    value.pack_id.length > 0 &&
    typeof value.path === 'string' &&
    value.path.length > 0
  );
}

function assetRefKey(ref: AssetRefJson | string | undefined): string {
  if (!ref) return '';
  if (typeof ref === 'string') return ref;
  return `${ref.pack_id}:${ref.path}`;
}

const Q32_ONE = 4294967296; // 2^32

function formatScalarParam(key: string, value: unknown): string | null {
  if (typeof value === 'string') return value;
  if (typeof value === 'boolean') return String(value);
  if (typeof value === 'number' && Number.isFinite(value)) {
    const leaf = key.split('.').pop() ?? key;
    // Format Q32.32 fixed-point raw integers cleanly for human display.
    if (leaf.endsWith('_rate') && Math.abs(value) >= 1_000_000) {
      const pct = (value / Q32_ONE) * 100;
      const rounded = Math.round(pct * 10) / 10;
      return `${Number.isInteger(rounded) ? rounded : rounded.toFixed(1)}%`;
    }
    if (Math.abs(value) >= 1_000_000_000) {
      const decoded = value / Q32_ONE;
      const rounded = Math.round(decoded * 100) / 100;
      return String(rounded);
    }
    return String(value);
  }
  if (Array.isArray(value) && value.length > 0) {
    return formatScalarParam(key, value[0]);
  }
  return null;
}

function lookupContextField(context: Record<string, unknown>, key: string): string | null {
  // 1. Direct property or dotted path traversal.
  if (Object.hasOwn(context, key)) {
    const formatted = formatScalarParam(key, context[key]);
    if (formatted !== null) return formatted;
  }
  if (key.includes('.')) {
    let cursor: unknown = context;
    for (const seg of key.split('.')) {
      if (!isRecord(cursor) || !Object.hasOwn(cursor, seg)) {
        cursor = undefined;
        break;
      }
      cursor = cursor[seg];
    }
    if (cursor !== undefined) {
      const formatted = formatScalarParam(key, cursor);
      if (formatted !== null) return formatted;
    }
  }
  // 2. Common entity sub-objects (`effect`, `economy`, `card`, `attack`, `price`).
  for (const branch of ['effect', 'economy', 'card', 'attack', 'price']) {
    const sub = context[branch];
    if (!isRecord(sub)) continue;
    if (Object.hasOwn(sub, key)) {
      const formatted = formatScalarParam(key, sub[key]);
      if (formatted !== null) return formatted;
    }
    const valueAlias = `${key}_value`;
    if (Object.hasOwn(sub, valueAlias)) {
      const formatted = formatScalarParam(valueAlias, sub[valueAlias]);
      if (formatted !== null) return formatted;
    }
  }
  return null;
}

const VALID_PLACEHOLDER_KEY = /^[A-Za-z0-9_.-]+$/;

/**
 * Replaces `{field}` placeholders in `template` using scalar values looked up
 * from `context`. Unmatched placeholders are preserved verbatim per `pack.md`.
 */
export function interpolateTemplate(
  template: string,
  context: Record<string, unknown> | null | undefined,
): string {
  if (!template || !context || !template.includes('{')) return template;
  let out = '';
  let rest = template;
  while (true) {
    const open = rest.indexOf('{');
    if (open < 0) {
      out += rest;
      return out;
    }
    out += rest.slice(0, open);
    const afterOpen = rest.slice(open + 1);
    const close = afterOpen.indexOf('}');
    if (close < 0) {
      out += rest.slice(open);
      return out;
    }
    const inside = afterOpen.slice(0, close);
    const nestedOpen = inside.indexOf('{');
    if (nestedOpen >= 0) {
      out += '{' + inside.slice(0, nestedOpen);
      rest = afterOpen.slice(nestedOpen);
      continue;
    }
    if (VALID_PLACEHOLDER_KEY.test(inside)) {
      const replaced = lookupContextField(context, inside);
      out += replaced !== null ? replaced : `{${inside}}`;
    } else {
      out += `{${inside}}`;
    }
    rest = afterOpen.slice(close + 1);
  }
}

function nonEmptyField(entry: I18nEntryJson | undefined, field: I18nFieldName): string | undefined {
  const val = entry?.[field];
  return typeof val === 'string' && val.length > 0 ? val : undefined;
}

/**
 * Resolves a localized entity field following `target locale -> "en"`.
 */
export function resolveI18nField(
  i18n: Record<string, I18nLocaleTableJson> | null | undefined,
  locale: string,
  domain: FlatI18nDomain,
  key: string,
  field: I18nFieldName,
): string | undefined {
  if (!i18n) return undefined;
  const direct = nonEmptyField(i18n[locale]?.[domain]?.[key], field);
  if (direct !== undefined) return direct;
  if (locale !== 'en') {
    return nonEmptyField(i18n.en?.[domain]?.[key], field);
  }
  return undefined;
}

/**
 * Resolves a localized entity display name following `target locale -> "en" -> prettifyKey(key)`.
 */
export function resolveI18nName(
  i18n: Record<string, I18nLocaleTableJson> | null | undefined,
  locale: string,
  domain: FlatI18nDomain,
  key: string,
): string {
  return resolveI18nField(i18n, locale, domain, key, 'name') ?? prettifyKey(key);
}

/**
 * Resolves a localized technology field following `target locale -> "en"`.
 */
export function resolveI18nTechField(
  i18n: Record<string, I18nLocaleTableJson> | null | undefined,
  locale: string,
  unitKey: string,
  techKey: string,
  field: I18nFieldName,
): string | undefined {
  if (!i18n) return undefined;
  const direct = nonEmptyField(i18n[locale]?.technologies?.[unitKey]?.[techKey], field);
  if (direct !== undefined) return direct;
  if (locale !== 'en') {
    return nonEmptyField(i18n.en?.technologies?.[unitKey]?.[techKey], field);
  }
  return undefined;
}

/**
 * Resolves a localized technology display name following `target locale -> "en" -> prettifyKey(techKey)`.
 */
export function resolveI18nTechName(
  i18n: Record<string, I18nLocaleTableJson> | null | undefined,
  locale: string,
  unitKey: string,
  techKey: string,
): string {
  return resolveI18nTechField(i18n, locale, unitKey, techKey, 'name') ?? prettifyKey(techKey);
}

export function renderI18nField(
  i18n: Record<string, I18nLocaleTableJson> | null | undefined,
  locale: string,
  domain: FlatI18nDomain,
  key: string,
  field: I18nFieldName,
  context?: Record<string, unknown> | null,
): string | undefined {
  const raw = resolveI18nField(i18n, locale, domain, key, field);
  return raw !== undefined ? interpolateTemplate(raw, context) : undefined;
}

export function renderI18nTechField(
  i18n: Record<string, I18nLocaleTableJson> | null | undefined,
  locale: string,
  unitKey: string,
  techKey: string,
  field: I18nFieldName,
  context?: Record<string, unknown> | null,
): string | undefined {
  const raw = resolveI18nTechField(i18n, locale, unitKey, techKey, field);
  return raw !== undefined ? interpolateTemplate(raw, context) : undefined;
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

function normalizeManifest(raw: unknown): AssetsManifestJson | null {
  if (!isRecord(raw) || raw.schema_version !== 1) return null;
  return raw as unknown as AssetsManifestJson;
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

async function resolveModPackImageMap(
  manifest: AssetsManifestJson,
  resolveAssetUrl?: (ref: AssetRefJson) => Promise<string | null>,
): Promise<Record<string, string>> {
  const images: Record<string, string> = {};
  if (!resolveAssetUrl) return images;

  const refs = new Map<string, AssetRefJson>();
  const collect = (candidate: AssetRefJson | string | undefined) => {
    if (isAssetRef(candidate)) {
      refs.set(assetRefKey(candidate), candidate);
    }
  };
  for (const unit of Object.values(manifest.units ?? {})) {
    collect(unit.portrait);
    collect(unit.icon);
  }
  for (const unitTechs of Object.values(manifest.technologies ?? {})) {
    for (const tech of Object.values(unitTechs ?? {})) {
      collect(tech.icon);
    }
  }
  for (const eq of Object.values(manifest.equipments ?? {})) {
    collect(eq.icon);
  }
  for (const sk of Object.values(manifest.commander_skills ?? {})) {
    collect(sk.icon);
  }
  for (const off of Object.values(manifest.officers ?? {})) {
    collect(off.portrait);
    collect(off.icon);
  }
  for (const ets of Object.values(manifest.energy_tower_skills ?? {})) {
    collect(ets.portrait);
    collect(ets.icon);
  }
  for (const b of Object.values(manifest.buildings ?? {})) {
    collect(b.icon);
  }
  for (const buff of Object.values(manifest.buffs ?? {})) {
    collect(buff.icon);
  }

  await Promise.all(
    Array.from(refs.entries()).map(async ([key, ref]) => {
      const url = await resolveAssetUrl(ref);
      if (url) images[key] = url;
    }),
  );
  return images;
}

/**
 * Hydrates a loaded (or empty fallback) asset bundle with semantic-keyed
 * display names, interpolated effect copy, portraits, icons, and base supply
 * prices.
 *
 * Resolution precedence:
 *   1) `ModPack` `assets/manifest.json` + `assets/i18n/<locale>.json` (target locale -> "en")
 *   2) Optional private player artwork bundles (`./player/*.json`)
 *   3) `catalog` localization & metadata -> `prettifyKey(key)`
 */
export function hydratePlayerAssets(
  bundle: PlayerAssetsBundle,
  catalog: CatalogJson | null,
  options?: HydratePlayerAssetsOptions,
): PlayerAssetsBundle {
  const locale = options?.locale || 'en';
  const packAssets = options?.packAssets ?? null;
  const manifest = packAssets?.manifest ?? bundle.manifest ?? null;
  const i18n = packAssets?.i18n ?? bundle.i18n ?? {};
  const hasModPackI18n = Object.keys(i18n).length > 0;
  const source: PlayerAssetsSource = packAssets
    ? 'modpack'
    : bundle.source ?? (manifest ? 'private' : 'fallback');

  const roster: RosterAssetsBundle = {
    units: { ...(bundle.roster?.units ?? {}) },
    techs: { ...(bundle.roster?.techs ?? {}) },
    images: { ...(bundle.roster?.images ?? {}) },
  };
  const arsenal: ArsenalAssetsBundle = {
    skills: { ...(bundle.arsenal?.skills ?? {}) },
    equipment: { ...(bundle.arsenal?.equipment ?? {}) },
    images: { ...(bundle.arsenal?.images ?? {}) },
  };
  const towers: TowerAssetsBundle = {
    energy: { ...(bundle.towers?.energy ?? {}) },
    blueprints: { ...(bundle.towers?.blueprints ?? {}) },
    names: {
      energy: { ...(bundle.towers?.names?.energy ?? {}) },
      blueprints: { ...(bundle.towers?.names?.blueprints ?? {}) },
    },
    images: { ...(bundle.towers?.images ?? {}) },
  };
  const rawOfficers: Record<string, OfficerAsset> = bundle.officers ?? {};
  const officers: Record<string, OfficerAsset> = {};
  for (const [k, v] of Object.entries(rawOfficers)) {
    if (!/^\d+$/.test(k)) {
      officers[k] = { ...v };
    }
  }
  const codex: UnitCodexBundle = {
    units: { ...(bundle.codex?.units ?? {}) },
    techs: { ...(bundle.codex?.techs ?? {}) },
    tags: { ...(bundle.codex?.tags ?? {}) },
  };

  const pickCatalogLocale = (loc?: { en?: string; zh?: string }): string | undefined => {
    if (!loc) return undefined;
    if (locale === 'zh' && loc.zh) return loc.zh;
    return loc.en || loc.zh;
  };

  if (catalog) {
    for (const [kind, unit] of Object.entries(catalog.units ?? {})) {
      const i18nName = resolveI18nField(i18n, locale, 'units', kind, 'name');
      const catalogName = pickCatalogLocale(unit.localization);
      const manifestPortrait = assetRefKey(manifest?.units?.[kind]?.portrait ?? manifest?.units?.[kind]?.icon);
      const existing = roster.units[kind];
      const name = i18nName || existing?.name || catalogName || prettifyKey(kind);
      const portrait = (manifestPortrait && roster.images[manifestPortrait] ? manifestPortrait : '')
        || existing?.portrait
        || '';
      roster.units[kind] = { id: unit.id, name, portrait };

      if (hasModPackI18n && !codex.units[kind]) {
        const summaryEn = renderI18nField(i18n, 'en', 'units', kind, 'summary', unit as unknown as Record<string, unknown>) ?? '';
        const summaryZh = renderI18nField(i18n, 'zh', 'units', kind, 'summary', unit as unknown as Record<string, unknown>) ?? summaryEn;
        const descEn =
          renderI18nField(i18n, 'en', 'units', kind, 'codex', unit as unknown as Record<string, unknown>)
          ?? renderI18nField(i18n, 'en', 'units', kind, 'description', unit as unknown as Record<string, unknown>)
          ?? summaryEn;
        const descZh =
          renderI18nField(i18n, 'zh', 'units', kind, 'codex', unit as unknown as Record<string, unknown>)
          ?? renderI18nField(i18n, 'zh', 'units', kind, 'description', unit as unknown as Record<string, unknown>)
          ?? summaryZh;
        if (summaryEn || summaryZh || descEn || descZh) {
          codex.units[kind] = {
            sort: unit.id,
            subtitle: { en: summaryEn, zh: summaryZh },
            description: { en: descEn, zh: descZh },
            default_loadout: [],
            tech_order: [],
          };
        }
      }
    }

    const rawRosterTechs = bundle.roster?.techs ?? {};
    for (const [unitKind, unitTechs] of Object.entries(catalog.technologies ?? {})) {
      for (const [slug, tech] of Object.entries(unitTechs ?? {})) {
        const idKey = String(tech.id);
        const scopedKey = `${unitKind}:${slug}`;
        const i18nName = resolveI18nTechField(i18n, locale, unitKind, slug, 'name');
        const i18nEffect = renderI18nTechField(i18n, locale, unitKind, slug, 'effect', tech);
        const manifestIcon = assetRefKey(manifest?.technologies?.[unitKind]?.[slug]?.icon);
        const catalogName = pickCatalogLocale(tech.localization) || tech.name;
        const exactRaw = rawRosterTechs[scopedKey] ?? rawRosterTechs[idKey];
        const raw = exactRaw ?? rawRosterTechs[slug];
        const entry: TechPanelAsset = {
          name: i18nName || raw?.name || catalogName || prettifyKey(slug),
          effect: i18nEffect ?? raw?.effect ?? '',
          icon: (manifestIcon && roster.images[manifestIcon] ? manifestIcon : '') || raw?.icon || '',
          base_supply: exactRaw ? (exactRaw.base_supply ?? tech.supply) : tech.supply,
        };
        roster.techs[idKey] = entry;
        roster.techs[scopedKey] = entry;
        if (!roster.techs[slug]) {
          roster.techs[slug] = entry;
        }

        if (hasModPackI18n) {
          const effectEn = renderI18nTechField(i18n, 'en', unitKind, slug, 'effect', tech) ?? '';
          const effectZh = renderI18nTechField(i18n, 'zh', unitKind, slug, 'effect', tech) ?? effectEn;
          if (effectEn || effectZh) {
            codex.techs[idKey] = { effect: { en: effectEn, zh: effectZh } };
          }
        }
      }
    }

    for (const [slug, skill] of Object.entries(catalog.commander_skills ?? {})) {
      const idKey = String(skill.id);
      const i18nName = resolveI18nField(i18n, locale, 'commander_skills', slug, 'name');
      const i18nEffect = renderI18nField(i18n, locale, 'commander_skills', slug, 'effect', skill);
      const manifestIcon = assetRefKey(manifest?.commander_skills?.[slug]?.icon);
      const catalogName = pickCatalogLocale(skill.localization) || skill.name;
      const raw = arsenal.skills[slug] ?? arsenal.skills[idKey];
      arsenal.skills[slug] = {
        kind: raw?.kind || slug,
        name: i18nName || raw?.name || catalogName || prettifyKey(slug),
        effect: i18nEffect ?? raw?.effect ?? '',
        icon: (manifestIcon && arsenal.images[manifestIcon] ? manifestIcon : '') || raw?.icon || '',
      };
    }

    for (const [slug, eq] of Object.entries(catalog.equipments ?? {})) {
      const idKey = String(eq.id);
      const i18nName = resolveI18nField(i18n, locale, 'equipments', slug, 'name');
      const i18nEffect = renderI18nField(i18n, locale, 'equipments', slug, 'effect', eq);
      const manifestIcon = assetRefKey(manifest?.equipments?.[slug]?.icon);
      const catalogName = pickCatalogLocale(eq.localization) || eq.name;
      const raw = arsenal.equipment[slug] ?? arsenal.equipment[idKey];
      arsenal.equipment[slug] = {
        kind: raw?.kind || slug,
        name: i18nName || raw?.name || catalogName || prettifyKey(slug),
        effect: i18nEffect ?? raw?.effect ?? '',
        icon: (manifestIcon && arsenal.images[manifestIcon] ? manifestIcon : '') || raw?.icon || '',
      };
    }

    for (const [slug, skill] of Object.entries(catalog.energy_tower_skills ?? {})) {
      const idKey = String(skill.id);
      const manifestIcon = assetRefKey(manifest?.energy_tower_skills?.[slug]?.icon);
      const iconKey =
        (manifestIcon && towers.images[manifestIcon] ? manifestIcon : '')
        || towers.energy[slug]
        || towers.energy[idKey];
      if (iconKey) towers.energy[slug] = iconKey;
      towers.names!.energy[slug] =
        resolveI18nField(i18n, locale, 'energy_tower_skills', slug, 'name')
        || pickCatalogLocale(skill.localization)
        || skill.name
        || prettifyKey(slug);
    }

    for (const [slug, bp] of Object.entries(catalog.blueprints ?? {})) {
      const idKey = String(bp.id);
      const iconKey = towers.blueprints[slug] ?? towers.blueprints[idKey];
      if (iconKey) towers.blueprints[slug] = iconKey;
      towers.names!.blueprints[slug] =
        pickCatalogLocale(bp.localization) || bp.name || prettifyKey(slug);
    }

    for (const [slug, officer] of Object.entries(catalog.officers ?? {})) {
      const idKey = String(officer.id);
      const i18nName = resolveI18nField(i18n, locale, 'officers', slug, 'name');
      const i18nEffect = renderI18nField(i18n, locale, 'officers', slug, 'effect', officer);
      const catalogName = pickCatalogLocale(officer.localization) || officer.name;
      const raw = rawOfficers[slug] ?? rawOfficers[idKey];
      officers[slug] = {
        id: officer.id,
        name: i18nName || raw?.name || catalogName || prettifyKey(slug),
        effect: i18nEffect ?? raw?.effect ?? '',
      };
    }
  }

  return { source, manifest, i18n, roster, arsenal, towers, officers, codex };
}

/**
 * Loads the raw, unhydrated visual & localization asset bundle for the active
 * `ModPack` (or optional private `./player/*.json` fallback when no `packAssets`
 * are present), preserving raw bundle entries so callers can re-run
 * `hydratePlayerAssets` cleanly on locale switches.
 */
export async function loadRawPlayerAssets(
  options?: LoadPlayerAssetsOptions,
): Promise<PlayerAssetsBundle> {
  const packAssets = options?.packAssets ?? null;

  if (packAssets) {
    const resolvedImages = await resolveModPackImageMap(
      packAssets.manifest,
      options?.resolveAssetUrl,
    );
    return {
      source: 'modpack',
      manifest: packAssets.manifest,
      i18n: packAssets.i18n,
      roster: { units: {}, techs: {}, images: resolvedImages },
      arsenal: { skills: {}, equipment: {}, images: resolvedImages },
      towers: { energy: {}, blueprints: {}, names: { energy: {}, blueprints: {} }, images: resolvedImages },
      officers: {},
      codex: emptyCodexAssets(),
    };
  }

  const fetchImpl = options?.fetchImpl ?? fetch;
  const fetchAllPrivate = (): Promise<PlayerAssetsBundle> =>
    Promise.all([
      fetchOptionalJson<AssetsManifestJson | null>(
        './player/manifest.json',
        () => null,
        normalizeManifest,
        fetchImpl,
      ),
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
    ]).then(([manifest, roster, arsenal, towers, officers, codex]) => ({
      source: manifest ? ('private' as const) : ('fallback' as const),
      manifest,
      i18n: {},
      roster,
      arsenal,
      towers,
      officers,
      codex,
    }));

  const pending = options?.bypassCache
    ? fetchAllPrivate()
    : (cachedPrivatePromise ??= fetchAllPrivate());

  return pending;
}

/**
 * Loads and hydrates visual & localization assets for the active `ModPack`.
 *
 * - When `options.packAssets` is provided (from `ModPack`'s `assets/manifest.json`
 *   + `assets/i18n/`), it is used as the primary source of display names,
 *   interpolated descriptions, portraits, icons, animations, and VFX presets.
 * - Otherwise, falls back to optional private player bundles under `./player/`
 *   (including `./player/manifest.json`). Missing or HTTP 404 bundles degrade
 *   cleanly to empty defaults + procedural geometric rendering.
 */
export async function loadPlayerAssets(
  catalog: CatalogJson | null,
  options?: LoadPlayerAssetsOptions,
): Promise<PlayerAssetsBundle> {
  const locale = options?.locale || 'en';
  const packAssets = options?.packAssets ?? null;
  const raw = await loadRawPlayerAssets(options);
  return hydratePlayerAssets(raw, catalog, { packAssets, locale });
}
