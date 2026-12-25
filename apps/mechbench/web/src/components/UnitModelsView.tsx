import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { useI18n } from '../i18n';
import {
  resolveI18nField,
  resolveI18nTechField,
  type PlayerAssetsBundle,
  type UnitCodexEntry,
} from '../player/assets';
import type { CatalogJson, CatalogUnit } from '../types/engine';
import { FormationGrid } from './FormationGrid';

interface ModelStageState {
  viewMode: '3d' | '2d';
  mode: 'idle' | 'walk' | 'attack';
  webglAvailable: boolean;
  has3d: boolean;
}

interface ModelStageWindow extends Window {
  modelStage?: {
    loadOverlayScripts?(urls: string[]): Promise<void>;
    setListener(fn: ((state: ModelStageState) => void) | null): void;
    setUnit(unit: {
      id: number;
      kind: string;
      air: boolean;
      travel: number;
      direct: boolean;
      level: number;
      width?: number;
      depth?: number;
      radius?: number;
    }): void;
    setLevel(level: number): void;
    setViewMode(mode: '3d' | '2d'): void;
    setMode(mode: 'idle' | 'walk' | 'attack'): void;
    setActive(active: boolean): void;
  };
}

interface UnitModelsViewProps {
  catalog: CatalogJson | null;
  assets: PlayerAssetsBundle | null;
  active: boolean;
}

type DomainFilter = 'all' | 'ground' | 'air' | 'heavy';
type PresetKey = 'default' | 'preset1' | 'preset2' | 'preset3';

interface UnitEntry {
  kind: string;
  spec: CatalogUnit;
  en: string;
  zh: string;
  sort: number;
  codex: UnitCodexEntry | null;
  portraitSrc: string | null;
  isTitan: boolean;
}

interface TechDisplayEntry {
  slug: string;
  id: number;
  en: string;
  zh: string;
  supply: number;
  effectEn: string;
  effectZh: string;
  iconSrc: string | null;
  isDefault: boolean;
}

interface StoredLoadoutState {
  activePreset: Record<string, PresetKey>;
  presets: Record<string, Partial<Record<PresetKey, number[]>>>;
}

const LOADOUT_STORAGE_KEY = 'mechbench.unitLoadouts.v2';

function readStoredState(): StoredLoadoutState {
  try {
    const raw = window.localStorage.getItem(LOADOUT_STORAGE_KEY);
    if (!raw) return { activePreset: {}, presets: {} };
    const parsed = JSON.parse(raw) as Partial<StoredLoadoutState>;
    return {
      activePreset: parsed.activePreset && typeof parsed.activePreset === 'object' ? parsed.activePreset : {},
      presets: parsed.presets && typeof parsed.presets === 'object' ? parsed.presets : {},
    };
  } catch {
    return { activePreset: {}, presets: {} };
  }
}

function formatNumber(n: number): string {
  return Math.round(n).toLocaleString();
}

function formatDecimal(n: number): string {
  return Number.isInteger(n) ? String(n) : n.toFixed(1);
}

function makeMonogram(label: string, fallback = '?'): string {
  const clean = label.trim();
  if (!clean) return fallback;
  const words = clean.split(/[\s_-]+/).filter(Boolean);
  if (words.length >= 2) {
    return (words[0][0] + words[1][0]).toUpperCase();
  }
  return Array.from(clean).slice(0, 2).join('').toUpperCase();
}

function SupplyCoinIcon() {
  const maskId = useId();
  return (
    <svg className="hangar-coin-icon" viewBox="0 0 24 24" aria-hidden="true">
      <defs>
        <mask id={maskId} maskUnits="userSpaceOnUse" x="0" y="0" width="24" height="24">
          <rect width="24" height="24" fill="white" />
          <path
            d="M0 13 12 6.3 18 9.7 6 16.3 12 19.7 24 13"
            fill="none"
            stroke="black"
            strokeWidth="2"
            strokeLinejoin="bevel"
          />
        </mask>
      </defs>
      <path d="M12 1 22 6.5V17.5L12 23 2 17.5V6.5Z" fill="currentColor" mask={`url(#${maskId})`} />
    </svg>
  );
}

function StatIcon({ kind }: { kind: 'cost' | 'hp' | 'speed' | 'atk' | 'splash' | 'interval' | 'range' | 'target' }) {
  if (kind === 'cost') return <SupplyCoinIcon />;
  return (
    <svg className="hangar-stat-icon" viewBox="0 0 20 20" aria-hidden="true">
      {kind === 'hp' && (
        <path d="M10 2.5 16.5 5.2v4.6c0 3.7-2.6 6.7-6.5 7.9-3.9-1.2-6.5-4.2-6.5-7.9V5.2Z" fill="none" stroke="currentColor" strokeWidth="1.7" />
      )}
      {kind === 'speed' && (
        <path d="M3 10h12m0 0-4-4m4 4-4 4" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
      )}
      {kind === 'atk' && (
        <path d="M4.5 15.5 15 5m-3.5-.5h4v4M6.5 11.5l2 2" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" />
      )}
      {kind === 'splash' && (
        <path d="M10 3v3m0 8v3M3 10h3m8 0h3M5.3 5.3l2.1 2.1m5.2 5.2 2.1 2.1m0-9.4-2.1 2.1m-5.2 5.2-2.1 2.1" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
      )}
      {kind === 'interval' && (
        <>
          <circle cx="10" cy="10" r="6.8" fill="none" stroke="currentColor" strokeWidth="1.6" />
          <path d="M10 6.2V10l2.8 1.8" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
        </>
      )}
      {kind === 'range' && (
        <>
          <circle cx="10" cy="10" r="6.5" fill="none" stroke="currentColor" strokeWidth="1.5" strokeDasharray="2.8 2" />
          <circle cx="10" cy="10" r="2.2" fill="currentColor" />
        </>
      )}
      {kind === 'target' && (
        <>
          <circle cx="10" cy="10" r="6" fill="none" stroke="currentColor" strokeWidth="1.5" />
          <path d="M10 2.5v3m0 9v3M2.5 10h3m9 0h3" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
        </>
      )}
    </svg>
  );
}

export function UnitModelsView({ catalog, assets, active }: UnitModelsViewProps) {
  const { locale, t, pick } = useI18n();
  const filterId = useId();
  const presetSelectId = useId();
  const [filter, setFilter] = useState('');
  const [domainFilter, setDomainFilter] = useState<DomainFilter>('all');
  const [selectedKind, setSelectedKind] = useState<string>('');
  const [unitLevel, setUnitLevel] = useState<number>(1);
  const [showMoreStats, setShowMoreStats] = useState<boolean>(false);
  const [pickerOpen, setPickerOpen] = useState<boolean>(false);
  const [hoveredTechId, setHoveredTechId] = useState<number | null>(null);

  const [loadoutStore, setLoadoutStore] = useState<StoredLoadoutState>(readStoredState);
  const [loadoutNotice, setLoadoutNotice] = useState<string | null>(null);

  const [stageLoaded, setStageLoaded] = useState(false);
  const [stageState, setStageState] = useState<ModelStageState>({
    viewMode: '3d',
    mode: 'idle',
    webglAvailable: true,
    has3d: true,
  });
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const pickerDialogRef = useRef<HTMLDialogElement | null>(null);
  const unitLevelRef = useRef(unitLevel);
  unitLevelRef.current = unitLevel;

  // Exclude non-deployable summoned / contraption units (larva, spider_mine).
  const allUnits = useMemo<UnitEntry[]>(() => {
    if (!catalog) return [];
    const rosterUnits = assets?.roster?.units ?? {};
    const rosterImages = assets?.roster?.images ?? {};
    const codexUnits = assets?.codex?.units ?? {};
    const i18n = assets?.i18n;
    return Object.entries(catalog.units ?? {})
      .filter(([, spec]) => spec.deployable !== false)
      .map(([kind, spec]) => {
        const panelUnit = rosterUnits[kind];
        const portraitSrc = panelUnit?.portrait ? rosterImages[panelUnit.portrait] ?? null : null;
        const codex = codexUnits[kind] ?? null;
        const en = resolveI18nField(i18n, 'en', 'units', kind, 'name') ?? spec.localization?.en ?? panelUnit?.name ?? kind;
        const zh = resolveI18nField(i18n, 'zh', 'units', kind, 'name') ?? spec.localization?.zh ?? en;
        return {
          kind,
          spec,
          en,
          zh,
          sort: codex?.sort ?? spec.id,
          codex,
          portraitSrc,
          isTitan: (spec.research_limit ?? 4) >= 6,
        };
      })
      .sort((a, b) => a.sort - b.sort || a.spec.id - b.spec.id);
  }, [catalog, assets]);

  const filteredUnits = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return allUnits.filter((u) => {
      if (domainFilter === 'ground' && u.spec.domain !== 'ground') return false;
      if (domainFilter === 'air' && u.spec.domain !== 'air') return false;
      if (domainFilter === 'heavy' && u.spec.size !== 'huge' && !u.isTitan) return false;
      if (!q) return true;
      return (
        u.kind.includes(q) ||
        u.en.toLowerCase().includes(q) ||
        u.zh.toLowerCase().includes(q) ||
        String(u.spec.id).includes(q)
      );
    });
  }, [allUnits, filter, domainFilter]);

  const selectedIndex = useMemo(() => {
    const idx = allUnits.findIndex((u) => u.kind === selectedKind);
    return idx >= 0 ? idx : 0;
  }, [allUnits, selectedKind]);

  const selected = allUnits[selectedIndex] ?? null;

  const stepUnit = useCallback(
    (delta: number) => {
      if (allUnits.length === 0) return;
      const nextIdx = (selectedIndex + delta + allUnits.length) % allUnits.length;
      setSelectedKind(allUnits[nextIdx].kind);
    },
    [allUnits, selectedIndex],
  );

  // Open/close native <dialog> modal cleanly with automatic Escape & inert backdrop.
  useEffect(() => {
    const dialog = pickerDialogRef.current;
    if (!dialog) return;
    if (pickerOpen && !dialog.open) {
      dialog.showModal();
    } else if (!pickerOpen && dialog.open) {
      dialog.close();
    }
  }, [pickerOpen]);

  // Clear transient notices and hover state when switching unit.
  useEffect(() => {
    setLoadoutNotice(null);
    setHoveredTechId(null);
  }, [selected?.kind]);

  // Persist loadout presets in localStorage.
  useEffect(() => {
    try {
      window.localStorage.setItem(LOADOUT_STORAGE_KEY, JSON.stringify(loadoutStore));
    } catch {
      // Ignore storage errors
    }
  }, [loadoutStore]);

  // Inject dynamic ModPack overlay 2D/3D scripts into the model stage iframe.
  useEffect(() => {
    if (!stageLoaded || !assets?.overlayScripts?.length) return;
    const win = iframeRef.current?.contentWindow as ModelStageWindow | null;
    void win?.modelStage?.loadOverlayScripts?.(assets.overlayScripts);
  }, [stageLoaded, assets?.overlayScripts]);

  // Sync stage listener & active unit whenever selection or iframe readiness changes.
  useEffect(() => {
    if (!stageLoaded || !selected) return;
    const win = iframeRef.current?.contentWindow as ModelStageWindow | null;
    if (!win?.modelStage) return;
    win.modelStage.setListener((next) => setStageState(next));
    win.modelStage.setUnit({
      id: selected.spec.id,
      kind: selected.kind,
      air: selected.spec.domain === 'air',
      travel: selected.spec.move_speed,
      direct: selected.spec.attack.path?.type !== 'projectile',
      level: unitLevelRef.current,
      width: selected.spec.footprint?.width ?? selected.spec.formation?.footprint?.width,
      depth: selected.spec.footprint?.depth ?? selected.spec.formation?.footprint?.depth,
      radius: selected.spec.collision_radius,
    });
    return () => {
      win.modelStage?.setListener(null);
    };
  }, [stageLoaded, selected]);

  // Sync rank armour level to 3D/2D stage without resetting camera.
  useEffect(() => {
    if (!stageLoaded) return;
    const win = iframeRef.current?.contentWindow as ModelStageWindow | null;
    win?.modelStage?.setLevel(unitLevel);
  }, [stageLoaded, unitLevel]);

  // Pause/resume animation loop and resync canvas size across tab switches.
  useEffect(() => {
    if (!stageLoaded) return;
    const win = iframeRef.current?.contentWindow as ModelStageWindow | null;
    win?.modelStage?.setActive(active);
  }, [active, stageLoaded]);

  const stageApi = () => (iframeRef.current?.contentWindow as ModelStageWindow | null)?.modelStage;

  const selectedTechs = useMemo<TechDisplayEntry[]>(() => {
    if (!catalog || !selected) return [];
    const group = catalog.technologies?.[selected.kind] ?? {};
    const rosterTechs = assets?.roster?.techs ?? {};
    const rosterImages = assets?.roster?.images ?? {};
    const codexTechs = assets?.codex?.techs ?? {};
    const defaultSet = new Set(selected.codex?.default_loadout ?? []);
    const orderMap = new Map<number, number>();
    (selected.codex?.tech_order ?? []).forEach((id, idx) => orderMap.set(id, idx));

    return Object.entries(group)
      .map(([slug, tech]) => {
        const panelTech = rosterTechs[String(tech.id)];
        const codexTech = codexTechs[String(tech.id)];
        const iconSrc = panelTech?.icon ? rosterImages[panelTech.icon] ?? null : null;
        const en = resolveI18nTechField(assets?.i18n, 'en', selected.kind, slug, 'name') ?? tech.localization?.en ?? tech.name;
        const zh = resolveI18nTechField(assets?.i18n, 'zh', selected.kind, slug, 'name') ?? tech.localization?.zh ?? en;
        return {
          slug,
          id: tech.id,
          en,
          zh,
          supply: tech.supply,
          effectEn: codexTech?.effect?.en ?? panelTech?.effect ?? '',
          effectZh: codexTech?.effect?.zh ?? panelTech?.effect ?? '',
          iconSrc,
          isDefault: defaultSet.has(tech.id),
        };
      })
      .sort((a, b) => {
        const oa = orderMap.get(a.id) ?? 9999;
        const ob = orderMap.get(b.id) ?? 9999;
        return oa - ob || a.id - b.id;
      });
  }, [catalog, assets, selected]);

  const researchLimit = selected?.spec.research_limit ?? 4;
  const activePreset: PresetKey = (selected && loadoutStore.activePreset[selected.kind]) || 'default';

  const defaultLoadoutIds = useMemo(() => {
    if (!selected) return [];
    const valid = new Set(selectedTechs.map((item) => item.id));
    const fromCodex = (selected.codex?.default_loadout ?? []).filter((id) => valid.has(id));
    if (fromCodex.length > 0) return fromCodex.slice(0, researchLimit);
    return selectedTechs.slice(0, researchLimit).map((item) => item.id);
  }, [selected, selectedTechs, researchLimit]);

  const activeLoadoutIds = useMemo(() => {
    if (!selected) return [];
    const valid = new Set(selectedTechs.map((item) => item.id));
    const saved = loadoutStore.presets[selected.kind]?.[activePreset];
    if (saved) {
      return saved.filter((id) => valid.has(id)).slice(0, researchLimit);
    }
    return defaultLoadoutIds;
  }, [selected, selectedTechs, loadoutStore, activePreset, defaultLoadoutIds, researchLimit]);

  const isDefaultLoadout = useMemo(() => {
    if (activeLoadoutIds.length !== defaultLoadoutIds.length) return false;
    return activeLoadoutIds.every((id, idx) => id === defaultLoadoutIds[idx]);
  }, [activeLoadoutIds, defaultLoadoutIds]);

  const handleSelectPreset = useCallback(
    (preset: PresetKey) => {
      if (!selected) return;
      setLoadoutNotice(null);
      setLoadoutStore((prev) => ({
        ...prev,
        activePreset: { ...prev.activePreset, [selected.kind]: preset },
      }));
    },
    [selected],
  );

  const handleToggleTech = useCallback(
    (techId: number) => {
      if (!selected) return;
      setLoadoutNotice(null);
      const exists = activeLoadoutIds.includes(techId);
      let next: number[];
      if (exists) {
        next = activeLoadoutIds.filter((id) => id !== techId);
      } else {
        if (activeLoadoutIds.length >= researchLimit) {
          setLoadoutNotice(t.models.techFullHint(researchLimit));
          return;
        }
        next = [...activeLoadoutIds, techId];
      }
      setLoadoutStore((prev) => ({
        ...prev,
        presets: {
          ...prev.presets,
          [selected.kind]: {
            ...(prev.presets[selected.kind] ?? {}),
            [activePreset]: next,
          },
        },
      }));
    },
    [selected, activeLoadoutIds, researchLimit, activePreset, t.models],
  );

  const handleResetLoadout = useCallback(() => {
    if (!selected) return;
    setLoadoutNotice(null);
    setLoadoutStore((prev) => {
      const unitPresets = { ...(prev.presets[selected.kind] ?? {}) };
      delete unitPresets[activePreset];
      return {
        ...prev,
        presets: { ...prev.presets, [selected.kind]: unitPresets },
      };
    });
  }, [selected, activePreset]);

  const techById = useMemo(() => {
    const map = new Map<number, TechDisplayEntry>();
    for (const item of selectedTechs) map.set(item.id, item);
    return map;
  }, [selectedTechs]);

  const hoveredTech = hoveredTechId != null ? techById.get(hoveredTechId) ?? null : null;

  // Live role tags derived directly from native `cardData.tag` + currently equipped loadout techs.
  const activeRoleTags = useMemo(() => {
    const unitTags = selected?.codex?.tags;
    const tagCatalog = assets?.codex?.tags;
    if (!unitTags || !tagCatalog) return [];
    const activeSet = new Set(activeLoadoutIds);
    const seen = new Set<number>();
    const out: Array<{ id: number; name: string; desc: string; fromTech: boolean }> = [];
    for (const ref of unitTags) {
      if (ref.tech_id !== 0 && !activeSet.has(ref.tech_id)) continue;
      if (seen.has(ref.id)) continue;
      const meta = tagCatalog?.[String(ref.id)];
      if (!meta) continue;
      seen.add(ref.id);
      out.push({
        id: ref.id,
        name: pick(meta.name),
        desc: pick(meta.description),
        fromTech: ref.tech_id !== 0,
      });
    }
    return out;
  }, [selected, assets, activeLoadoutIds, pick]);

  const toggleActionMode = useCallback((next: 'walk' | 'attack') => {
    const api = stageApi();
    if (!api) return;
    api.setMode(stageState.mode === next ? 'idle' : next);
  }, [stageState.mode]);

  const statSummary = useMemo(() => {
    if (!selected) return null;
    const spec = selected.spec;
    const members = spec.formation?.members ?? 1;
    // Mirrors `crates/document/src/ledger.rs::buy_at_level`: supply + (level - 1) * upgrade_supply
    const baseSupply = spec.price?.supply ?? 0;
    const upgradeSupply = spec.price?.upgrade_supply ?? 0;
    const costAtLevel = baseSupply + (unitLevel - 1) * upgradeSupply;
    const hp = spec.max_life * unitLevel;
    const atk = spec.attack.base_damage * unitLevel;
    const shots = spec.attack.path?.count && spec.attack.path.count > 1 ? spec.attack.path.count : 1;
    const interval = spec.attack.timing?.interval ?? 0;
    const dps = interval > 0 ? (atk * shots) / interval : 0;
    const minRange = spec.attack.min_range ?? 0;
    const rangeText = spec.attack.melee
      ? t.models.meleeLabel
      : minRange > 0
        ? `${minRange}–${spec.attack.range}${t.models.unitMeters}`
        : `${spec.attack.range}${t.models.unitMeters}`;
    const splash = spec.attack.splash_radius ?? 0;
    const upgradeExp = spec.experience?.upgrade_exp?.[unitLevel - 1] ?? null;
    const killExp = spec.experience?.loot_exp?.[unitLevel - 1] ?? null;
    const reactorScore = spec.reactor_score?.[unitLevel - 1] ?? null;
    const targets = spec.attack.targets;
    const targetLabel =
      targets?.ground && targets?.air
        ? t.models.targetBoth
        : targets?.ground
          ? t.models.targetGroundOnly
          : targets?.air
            ? t.models.targetAirOnly
            : t.models.targetNone;
    const rawPath = spec.attack.path?.type ?? 'direct';
    const pathLabel = t.models.pathLabels[rawPath] ?? rawPath;

    return {
      members,
      costAtLevel,
      hp,
      atk,
      shots,
      interval,
      dps,
      rangeText,
      splash,
      upgradeExp,
      killExp,
      reactorScore,
      targetLabel,
      pathLabel,
      width: spec.footprint?.width ?? spec.formation?.footprint?.width ?? 20,
      depth: spec.footprint?.depth ?? spec.formation?.footprint?.depth ?? 20,
      slotSize: spec.formation?.slot_size ?? spec.footprint?.width ?? 20,
    };
  }, [selected, unitLevel, t.models]);

  const primaryName = (u: UnitEntry) => (locale === 'zh' ? u.zh : u.en);
  const secondaryName = (u: UnitEntry) => (locale === 'zh' ? u.en : u.zh);

  return (
    <div className="hangar-root">
      {/* Layer 0: Full-bleed interactive 3D / 2D Hangar Canvas */}
      <section className="hangar-stage-bg" aria-label={t.models.stageAria}>
        <iframe
          ref={iframeRef}
          className="hangar-stage-frame"
          src="./model-stage.html"
          title="Unit 3D and 2D model preview"
          onLoad={() => setStageLoaded(true)}
        />
      </section>

      {/* Layer 1: Floating Game-style Hangar HUD */}
      <div className="hangar-hud-layer">
        {/* LEFT FLOATING HUD: Identity, Diamond Ranks, Stats, 2D Formation Grid, Tags & Description */}
        <aside className="hangar-left-hud scroller" aria-label={t.models.unitStatsAria}>
          {selected && statSummary ? (
            <>
              <div className="hangar-unit-nav">
                <button
                  type="button"
                  className="hangar-chevron-btn"
                  aria-label={t.models.prevUnit}
                  title={t.models.prevUnit}
                  onClick={() => stepUnit(-1)}
                >
                  «
                </button>
                <button
                  type="button"
                  className="hangar-unit-title-btn"
                  title={t.models.selectUnitTitle}
                  onClick={() => setPickerOpen(true)}
                >
                  <span className="hangar-unit-title">{primaryName(selected)}</span>
                  <span className="hangar-unit-subtitle">
                    {selected.codex?.subtitle ? pick(selected.codex.subtitle) : secondaryName(selected)}
                  </span>
                </button>
                <button
                  type="button"
                  className="hangar-chevron-btn"
                  aria-label={t.models.nextUnit}
                  title={t.models.nextUnit}
                  onClick={() => stepUnit(1)}
                >
                  »
                </button>
              </div>

              {/* Diamond Rank Emblems (1 / 2 / 3 + optional 4-9 stepper) */}
              <div className="hangar-rank-row" role="group" aria-label={t.models.rankAria}>
                {([1, 2, 3] as const).map((lv) => (
                  <button
                    key={lv}
                    type="button"
                    className={`rank-diamond rank-diamond-${lv}${unitLevel === lv ? ' rank-diamond-active' : ''}`}
                    aria-pressed={unitLevel === lv}
                    onClick={() => setUnitLevel(lv)}
                  >
                    <span>{lv}</span>
                  </button>
                ))}
                <button
                  type="button"
                  className={`rank-diamond rank-diamond-hi${unitLevel > 3 ? ' rank-diamond-active' : ''}`}
                  aria-pressed={unitLevel > 3}
                  title="Lv.4–9"
                  onClick={() => setUnitLevel((lv) => (lv < 4 || lv >= 9 ? 4 : lv + 1))}
                >
                  <span>{unitLevel > 3 ? unitLevel : '+'}</span>
                </button>
              </div>

              {/* Clean Transparent Game Stat Rows */}
              <dl className="hangar-stat-rows">
                <div className="hangar-stat-row">
                  <dt>
                    <StatIcon kind="cost" />
                    <span>{t.models.statCost}</span>
                  </dt>
                  <dd className="hangar-val-gold">
                    {formatNumber(statSummary.costAtLevel)}
                  </dd>
                </div>
                <div className="hangar-stat-row">
                  <dt>
                    <StatIcon kind="hp" />
                    <span>{t.models.statHp}</span>
                  </dt>
                  <dd>{formatNumber(statSummary.hp)}</dd>
                </div>
                <div className="hangar-stat-row">
                  <dt>
                    <StatIcon kind="speed" />
                    <span>{t.models.statSpeed}</span>
                  </dt>
                  <dd>
                    {formatDecimal(selected.spec.move_speed)}
                    {t.models.unitSpeedUnit}
                  </dd>
                </div>
                <div className="hangar-stat-row">
                  <dt>
                    <StatIcon kind="atk" />
                    <span>{t.models.statAtk}</span>
                  </dt>
                  <dd>
                    {formatNumber(statSummary.atk)}
                    {statSummary.shots > 1 ? `×${statSummary.shots}` : ''}
                  </dd>
                </div>
                <div className="hangar-stat-row">
                  <dt>
                    <StatIcon kind="splash" />
                    <span>{t.models.statSplash}</span>
                  </dt>
                  <dd>
                    {formatDecimal(statSummary.splash)}
                    {t.models.unitMeters}
                  </dd>
                </div>
                <div className="hangar-stat-row">
                  <dt>
                    <StatIcon kind="interval" />
                    <span>{t.models.statInterval}</span>
                  </dt>
                  <dd>
                    {statSummary.interval > 0
                      ? `${formatDecimal(statSummary.interval)}${t.models.unitSeconds}`
                      : '—'}
                  </dd>
                </div>
                <div className="hangar-stat-row">
                  <dt>
                    <StatIcon kind="range" />
                    <span>{t.models.statRange}</span>
                  </dt>
                  <dd>{statSummary.rangeText}</dd>
                </div>
                <div className="hangar-stat-row">
                  <dt>
                    <StatIcon kind="target" />
                    <span>{t.models.statTarget}</span>
                  </dt>
                  <dd>{statSummary.targetLabel}</dd>
                </div>
              </dl>

              {/* Optional expandable Wiki detail row (unlock, DPS, turn speed, EXP, reactor) */}
              <button
                type="button"
                className="hangar-more-toggle"
                aria-expanded={showMoreStats}
                onClick={() => setShowMoreStats((v) => !v)}
              >
                <span>{t.models.moreStatsToggle}</span>
                <span aria-hidden="true">{showMoreStats ? '▴' : '▾'}</span>
              </button>
              {showMoreStats && (
                <dl className="hangar-extra-stats">
                  <div>
                    <dt>{t.models.statUnlock}</dt>
                    <dd>{selected.spec.price?.unlock_supply ?? 0}</dd>
                  </div>
                  <div>
                    <dt>{t.models.statUpgrade}</dt>
                    <dd>{selected.spec.price?.upgrade_supply ?? 0}</dd>
                  </div>
                  <div>
                    <dt>{t.models.statDps}</dt>
                    <dd>{statSummary.dps > 0 ? `${formatNumber(statSummary.dps)}/s` : '—'}</dd>
                  </div>
                  <div>
                    <dt>{t.models.statRotate}</dt>
                    <dd>
                      {selected.spec.rotate_speed != null
                        ? `${formatDecimal(selected.spec.rotate_speed)}°/s`
                        : '—'}
                    </dd>
                  </div>
                  <div>
                    <dt>{t.models.statUpgradeExp}</dt>
                    <dd>{statSummary.upgradeExp != null ? formatNumber(statSummary.upgradeExp) : 'MAX'}</dd>
                  </div>
                  <div>
                    <dt>{t.models.statKillExp}</dt>
                    <dd>{statSummary.killExp != null ? formatNumber(statSummary.killExp) : '—'}</dd>
                  </div>
                  <div>
                    <dt>{t.models.statReactor}</dt>
                    <dd>{statSummary.reactorScore != null ? formatNumber(statSummary.reactorScore) : '—'}</dd>
                  </div>
                  <div>
                    <dt>{t.models.statAttackType}</dt>
                    <dd>{statSummary.pathLabel}</dd>
                  </div>
                </dl>
              )}

              {/* Formation Count Box with real 2D top-down unit sprites on the grid */}
              <div className="hangar-formation-box">
                <div className="hangar-formation-head">
                  <span>{t.models.unitCountLabel}</span>
                  <div className="hangar-formation-head-right">
                    <span className="hangar-formation-dim">
                      {statSummary.width}×{statSummary.depth}m
                    </span>
                    <strong className="hangar-formation-count">{statSummary.members}</strong>
                  </div>
                </div>
                <FormationGrid
                  kind={selected.kind}
                  width={statSummary.width}
                  depth={statSummary.depth}
                  members={statSummary.members}
                  slotSize={statSummary.slotSize}
                  level={unitLevel}
                />
              </div>

              {/* Bottom-Left Live Role Tags + Official Unit Description */}
              <div className="hangar-bottom-meta">
                {activeRoleTags.length > 0 && (
                  <div className="hangar-tag-grid">
                    {activeRoleTags.map((tag) => (
                      <span
                        key={tag.id}
                        className={`hangar-role-tag${tag.fromTech ? ' hangar-role-tag-tech' : ''}`}
                        title={tag.desc}
                      >
                        {tag.name}
                      </span>
                    ))}
                  </div>
                )}
                {selected.codex?.description && (
                  <p className="hangar-unit-desc">{pick(selected.codex.description)}</p>
                )}
              </div>
            </>
          ) : (
            <div className="muted-note">{t.models.loadingCatalog}</div>
          )}
        </aside>

        {/* BOTTOM-CENTER FLOATING VIEW & ACTION BAR (3D/2D + Walk + Attack) */}
        <div className="hangar-bottom-bar" role="group" aria-label={t.models.actionsAria}>
          <div className="segmented" role="group" aria-label={t.models.viewModeAria}>
            <button
              type="button"
              className={`seg-btn${stageState.viewMode === '3d' ? ' seg-btn-active' : ''}`}
              aria-pressed={stageState.viewMode === '3d'}
              disabled={!stageState.webglAvailable || !stageState.has3d}
              onClick={() => stageApi()?.setViewMode('3d')}
            >
              {t.models.view3d}
            </button>
            <button
              type="button"
              className={`seg-btn${stageState.viewMode === '2d' ? ' seg-btn-active' : ''}`}
              aria-pressed={stageState.viewMode === '2d'}
              onClick={() => stageApi()?.setViewMode('2d')}
            >
              {t.models.view2d}
            </button>
          </div>
          <div className="hangar-action-pills">
            <button
              type="button"
              className={`hangar-mini-btn${stageState.mode === 'walk' ? ' hangar-mini-btn-active' : ''}`}
              aria-pressed={stageState.mode === 'walk'}
              onClick={() => toggleActionMode('walk')}
            >
              {t.models.actionWalk}
            </button>
            <button
              type="button"
              className={`hangar-mini-btn${stageState.mode === 'attack' ? ' hangar-mini-btn-active' : ''}`}
              aria-pressed={stageState.mode === 'attack'}
              onClick={() => toggleActionMode('attack')}
            >
              {t.models.actionAttack}
            </button>
          </div>
        </div>

        {/* RIGHT FLOATING HUD: Clean Beveled Tech Panel */}
        <aside className="hangar-right-hud" aria-label={t.models.loadoutPaneAria}>
          {/* Hovering Tech Effect Tooltip (floats cleanly to the left of the tech panel) */}
          {hoveredTech && (
            <div className="hangar-tech-tooltip" role="tooltip">
              <div className="hangar-tech-tooltip-head">
                {hoveredTech.iconSrc && (
                  <img src={hoveredTech.iconSrc} alt="" className="hangar-tech-tooltip-icon" />
                )}
                <div className="hangar-tech-tooltip-titles">
                  <strong>{locale === 'zh' ? hoveredTech.zh : hoveredTech.en}</strong>
                  <span>
                    {locale === 'zh' ? hoveredTech.en : hoveredTech.zh} · #{hoveredTech.id}
                  </span>
                </div>
                <span className="hangar-tech-cost-inline">
                  <SupplyCoinIcon />
                  {hoveredTech.supply}
                </span>
              </div>
              <p className="hangar-tech-tooltip-body">
                {locale === 'zh' ? hoveredTech.effectZh : hoveredTech.effectEn}
              </p>
              {hoveredTech.isDefault && (
                <div className="hangar-tech-tooltip-foot">
                  <span className="mini-tag mini-tag-default">{t.models.techDefaultBadge}</span>
                </div>
              )}
            </div>
          )}

          {/* Beveled Tech Panel */}
          {selected && (
            <div className="hangar-tech-panel">
              <div className="hangar-tech-tabs">
                <span className="hangar-tech-tab hangar-tech-tab-active">
                  {t.models.techTabLabel}
                </span>
                <span className="hangar-tech-tab-meta">
                  TYPE {String(selected.spec.id).padStart(4, '0')}
                </span>
              </div>

              <div className="hangar-tech-body">
                {/* Tech Activation Rows: active highlight itself represents loadout membership */}
                <div className="hangar-tech-list scroller">
                  {selectedTechs.length === 0 ? (
                    <div className="muted-note">{t.models.noTechs}</div>
                  ) : (
                    <ul className="hangar-tech-ul">
                      {selectedTechs.map((tech) => {
                        const isEquipped = activeLoadoutIds.includes(tech.id);
                        const label = locale === 'zh' ? tech.zh : tech.en;
                        return (
                          <li key={tech.id}>
                            <button
                              type="button"
                              className={`hangar-tech-row${isEquipped ? ' hangar-tech-row-active' : ''}`}
                              aria-pressed={isEquipped}
                              onClick={() => handleToggleTech(tech.id)}
                              onMouseEnter={() => setHoveredTechId(tech.id)}
                              onMouseLeave={() => setHoveredTechId((cur) => (cur === tech.id ? null : cur))}
                              onFocus={() => setHoveredTechId(tech.id)}
                              onBlur={() => setHoveredTechId((cur) => (cur === tech.id ? null : cur))}
                            >
                              <span className="hangar-tech-icon-box">
                                {tech.iconSrc ? (
                                  <img src={tech.iconSrc} alt="" className="hangar-tech-icon" />
                                ) : (
                                  <span className="hangar-tech-icon-fallback" aria-hidden="true">
                                    {makeMonogram(label, 'T')}
                                  </span>
                                )}
                              </span>
                              <span className="hangar-tech-name">{label}</span>
                              <span className="hangar-tech-cost">
                                <SupplyCoinIcon />
                                <span>{tech.supply}</span>
                              </span>
                            </button>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </div>

                {/* Active Slot Counter + Reset */}
                <div className="hangar-tech-points-bar">
                  {loadoutNotice ? (
                    <span className="hangar-loadout-warn">{loadoutNotice}</span>
                  ) : (
                    <span className="hangar-tech-points-label">
                      {t.models.activeSlotsLabel}: <strong>{activeLoadoutIds.length}/{researchLimit}</strong>
                    </span>
                  )}
                  {!isDefaultLoadout && (
                    <button
                      type="button"
                      className="hangar-reset-link"
                      title={t.models.loadoutResetTitle}
                      onClick={handleResetLoadout}
                    >
                      {t.models.loadoutReset}
                    </button>
                  )}
                </div>

                {/* Equipped Technologies Strip (4 or 6 framed icon squares) */}
                <div className="hangar-equipped-section">
                  <div className="hangar-equipped-title">{t.models.equippedTechsLabel}</div>
                  <div
                    className={`hangar-equipped-strip${researchLimit >= 6 ? ' hangar-equipped-strip-6' : ''}`}
                    role="list"
                    aria-label={t.models.equippedTechsLabel}
                  >
                    {Array.from({ length: researchLimit }, (_, idx) => {
                      const techId = activeLoadoutIds[idx];
                      const tech = techId != null ? techById.get(techId) : undefined;
                      const techLabel = tech ? (locale === 'zh' ? tech.zh : tech.en) : '';
                      return (
                        <div key={idx} role="listitem" className="hangar-equipped-cell">
                          {tech ? (
                            <button
                              type="button"
                              className="hangar-equipped-slot hangar-equipped-slot-on"
                              aria-label={t.models.loadoutRemoveAria(techLabel)}
                              title={techLabel}
                              onClick={() => {
                                handleToggleTech(tech.id);
                                setHoveredTechId((cur) => (cur === tech.id ? null : cur));
                              }}
                              onMouseEnter={() => setHoveredTechId(tech.id)}
                              onMouseLeave={() => setHoveredTechId((cur) => (cur === tech.id ? null : cur))}
                              onFocus={() => setHoveredTechId(tech.id)}
                              onBlur={() => setHoveredTechId((cur) => (cur === tech.id ? null : cur))}
                            >
                              {tech.iconSrc ? (
                                <img src={tech.iconSrc} alt="" className="hangar-equipped-icon" />
                              ) : (
                                <span className="hangar-tech-icon-fallback" aria-hidden="true">
                                  {makeMonogram(techLabel, 'T')}
                                </span>
                              )}
                            </button>
                          ) : (
                            <div className="hangar-equipped-slot hangar-equipped-slot-empty" />
                          )}
                        </div>
                      );
                    })}
                  </div>
                </div>

                {/* Tech Group Preset Dropdown */}
                <div className="hangar-preset-section">
                  <label htmlFor={presetSelectId} className="hangar-preset-label">
                    {t.models.switchPresetLabel}
                  </label>
                  <select
                    id={presetSelectId}
                    className="hangar-preset-select"
                    value={activePreset}
                    onChange={(e) => handleSelectPreset(e.target.value as PresetKey)}
                  >
                    <option value="default">{t.models.presetDefault}</option>
                    <option value="preset1">{t.models.presetSlot(1)}</option>
                    <option value="preset2">{t.models.presetSlot(2)}</option>
                    <option value="preset3">{t.models.presetSlot(3)}</option>
                  </select>
                </div>
              </div>
            </div>
          )}
        </aside>
      </div>

      {/* Native <dialog> Unit Selector Modal (33 deployable units — excludes larva & spider_mine) */}
      <dialog
        ref={pickerDialogRef}
        className="hangar-picker-dialog"
        aria-label={t.models.selectorAria}
        onClose={() => setPickerOpen(false)}
        onClick={(e) => {
          if (e.target === pickerDialogRef.current) setPickerOpen(false);
        }}
      >
        <div className="hangar-picker-inner">
          <div className="hangar-picker-head">
            <h2>
              {t.models.selectUnitBtn} ({filteredUnits.length}/{allUnits.length})
            </h2>
            <div className="hangar-picker-filters">
              <label htmlFor={filterId} className="visually-hidden">
                {t.models.searchLabel}
              </label>
              <input
                id={filterId}
                type="search"
                className="search-input hangar-picker-search"
                placeholder={t.models.searchPlaceholder}
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
              />
              <div className="segmented" role="group" aria-label={t.models.searchLabel}>
                {(
                  [
                    ['all', t.models.filterAll],
                    ['ground', t.models.filterGround],
                    ['air', t.models.filterAir],
                    ['heavy', t.models.filterHeavy],
                  ] as const
                ).map(([key, label]) => (
                  <button
                    key={key}
                    type="button"
                    className={`seg-btn${domainFilter === key ? ' seg-btn-active' : ''}`}
                    aria-pressed={domainFilter === key}
                    onClick={() => setDomainFilter(key)}
                  >
                    {label}
                  </button>
                ))}
              </div>
              <button
                type="button"
                className="btn-icon"
                aria-label={t.models.closePicker}
                onClick={() => setPickerOpen(false)}
              >
                ✕
              </button>
            </div>
          </div>

          <div className="hangar-picker-grid-wrap scroller">
            {filteredUnits.length === 0 ? (
              <div className="muted-note">{t.models.noMatchingUnits}</div>
            ) : (
              <ul className="hangar-picker-grid">
                {filteredUnits.map((u) => {
                  const isSelected = selected?.kind === u.kind;
                  return (
                    <li key={u.kind}>
                      <button
                        type="button"
                        className={`hangar-picker-card${isSelected ? ' hangar-picker-card-active' : ''}`}
                        aria-current={isSelected ? 'true' : undefined}
                        onClick={() => {
                          setSelectedKind(u.kind);
                          setPickerOpen(false);
                        }}
                      >
                        {u.portraitSrc ? (
                          <img src={u.portraitSrc} alt="" className="hangar-picker-thumb" />
                        ) : (
                          <span className="hangar-picker-thumb unit-thumb-fallback">
                            {makeMonogram(primaryName(u), String(u.spec.id))}
                          </span>
                        )}
                        <span className="hangar-picker-name">{primaryName(u)}</span>
                        <span className="hangar-picker-sub">
                          <span>{secondaryName(u)}</span>
                          <span className="hangar-val-gold">{u.spec.price?.supply ?? 0}</span>
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        </div>
      </dialog>
    </div>
  );
}
