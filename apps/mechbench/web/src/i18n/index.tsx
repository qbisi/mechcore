import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from 'react';

export type Locale = 'zh' | 'en';

export interface LocalizedText {
  en: string;
  zh: string;
}

const STORAGE_KEY = 'mechbench.locale';

function readInitialLocale(): Locale {
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    if (saved === 'zh' || saved === 'en') return saved;
  } catch {
    // Ignore storage unavailability
  }
  const nav = typeof navigator !== 'undefined' ? navigator.language.toLowerCase() : 'zh';
  return nav.startsWith('zh') ? 'zh' : 'en';
}

export interface Messages {
  nav: {
    ariaLabel: string;
    player: string;
    models: string;
    languageAria: string;
    openFile: string;
    replayList: string;
    runtimeMode: (mode: string) => string;
  };
  player: {
    stageAria: string;
    emptyTitle: string;
    emptyDescPrefix: string;
    emptyDescMiddle: string;
    emptyDescSuffix: string;
    computingTitle: string;
    closeError: string;
  };
  drawer: {
    ariaLabel: string;
    title: string;
    collapse: string;
    openSessions: string;
    noSessions: string;
    roundsLabel: (ready: number, total: number) => string;
    closeSession: (title: string) => string;
    searchLabel: string;
    searchPlaceholder: string;
    remoteSearchLabel: string;
    remoteSearchPlaceholder: string;
    searchResults: (count: number) => string;
    searching: string;
    noMatches: string;
    clearSearch: string;
    resultsCapped: (limit: number) => string;
    mountLibraryDir: string;
    changeLibraryDir: string;
    noLibraryHint: string;
  };
  models: {
    selectorAria: string;
    selectUnitBtn: string;
    selectUnitTitle: string;
    closePicker: string;
    prevUnit: string;
    nextUnit: string;
    searchLabel: string;
    searchPlaceholder: string;
    filterAll: string;
    filterGround: string;
    filterAir: string;
    filterHeavy: string;
    unitStatsAria: string;
    stageAria: string;
    loadoutPaneAria: string;
    loadingCatalog: string;
    noMatchingUnits: string;
    viewModeAria: string;
    view3d: string;
    view2d: string;
    actionsAria: string;
    actionWalk: string;
    actionAttack: string;
    rankAria: string;
    moreStatsToggle: string;
    statCost: string;
    statUnlock: string;
    statUpgrade: string;
    statHp: string;
    statSpeed: string;
    statAtk: string;
    statDps: string;
    statSplash: string;
    statInterval: string;
    statRange: string;
    statTarget: string;
    statRotate: string;
    statUpgradeExp: string;
    statKillExp: string;
    statReactor: string;
    statAttackType: string;
    unitCountLabel: string;
    unitMeters: string;
    unitSpeedUnit: string;
    unitSeconds: string;
    meleeLabel: string;
    targetGroundOnly: string;
    targetAirOnly: string;
    targetBoth: string;
    targetNone: string;
    pathLabels: Record<string, string>;
    techTabLabel: string;
    activeSlotsLabel: string;
    equippedTechsLabel: string;
    switchPresetLabel: string;
    presetDefault: string;
    presetSlot: (n: number) => string;
    loadoutReset: string;
    loadoutResetTitle: string;
    loadoutRemoveAria: (name: string) => string;
    techFullHint: (limit: number) => string;
    techDefaultBadge: string;
    noTechs: string;
  };
}

const MESSAGES: Record<Locale, Messages> = {
  zh: {
    nav: {
      ariaLabel: '主导航',
      player: '回放播放器',
      models: '单位图鉴',
      languageAria: '界面语言',
      openFile: '打开文件',
      replayList: '录像列表',
      runtimeMode: (mode) => `运行模式 ${mode}`,
    },
    player: {
      stageAria: '战斗回放画布',
      emptyTitle: '选择一场战斗开始回放',
      emptyDescPrefix: '基于 ',
      emptyDescMiddle: ' 的 2D/3D 战场实时演算回放，支持完整 HUD、科技/技能栏与 ',
      emptyDescSuffix: ' 开局标注；右侧抽屉可随时收起进入沉浸全屏视野。',
      computingTitle: '正在计算回合时间轴…',
      closeError: '关闭错误提示',
    },
    drawer: {
      ariaLabel: '录像选择与列表',
      title: '录像列表',
      collapse: '收起录像列表',
      openSessions: '已打开会话',
      noSessions: '尚未加载录像',
      roundsLabel: (ready, total) => `${ready}/${total} 回合`,
      closeSession: (title) => `关闭会话 ${title}`,
      searchLabel: '搜索本地录像库',
      searchPlaceholder: '搜索本地录像库…',
      remoteSearchLabel: '搜索 qbisi/mechcore-replay 录像库',
      remoteSearchPlaceholder: '搜索 mechcore-replay（如 2026-11-12）…',
      searchResults: (count) => `匹配录像 (${count})`,
      searching: '正在搜索…',
      noMatches: '没有匹配的录像',
      clearSearch: '清空搜索',
      resultsCapped: (limit) => `仅显示前 ${limit} 条，可输入更具体的关键词。`,
      mountLibraryDir: '挂载本地录像目录',
      changeLibraryDir: '切换本地录像目录',
      noLibraryHint: '启动 mechbench serve --library <dir> 可搜索本地目录，或直接拖拽文件。',
    },
    models: {
      selectorAria: '单位选择列表',
      selectUnitBtn: '选择单位',
      selectUnitTitle: '打开单位选择面板',
      closePicker: '关闭单位选择',
      prevUnit: '上一个单位',
      nextUnit: '下一个单位',
      searchLabel: '筛选单位',
      searchPlaceholder: '搜索兵种（中/英/ID）…',
      filterAll: '全部',
      filterGround: '地面',
      filterAir: '空中',
      filterHeavy: '巨兽 / 泰坦',
      unitStatsAria: '单位数值与编队网格',
      stageAria: '单位 3D/2D 模型画布',
      loadoutPaneAria: '单位科技配置面板',
      loadingCatalog: '正在加载单位目录…',
      noMatchingUnits: '没有匹配的单位',
      viewModeAria: '视图模式',
      view3d: '3D',
      view2d: '2D',
      actionsAria: '动作预设',
      actionWalk: '移动',
      actionAttack: '攻击',
      rankAria: '单位等级',
      moreStatsToggle: '详细参数',
      statCost: '造价',
      statUnlock: '解锁',
      statUpgrade: '升级',
      statHp: '生命',
      statSpeed: '速度',
      statAtk: '攻击力',
      statDps: '秒伤',
      statSplash: '溅射范围',
      statInterval: '攻击间隔',
      statRange: '射程',
      statTarget: '目标',
      statRotate: '转向速度',
      statUpgradeExp: '升级经验',
      statKillExp: '击杀经验',
      statReactor: '核心伤害',
      statAttackType: '弹道',
      unitCountLabel: '数量',
      unitMeters: '米',
      unitSpeedUnit: '米/秒',
      unitSeconds: '秒',
      meleeLabel: '近战',
      targetGroundOnly: '不可对空',
      targetAirOnly: '仅对空',
      targetBoth: '对地 / 对空',
      targetNone: '无攻击',
      pathLabels: {
        projectile: '投射物',
        direct: '直击',
        laser: '激光',
        control_beam: '控制光束',
        sweep: '扫射',
      },
      techTabLabel: '科技',
      activeSlotsLabel: '科技槽',
      equippedTechsLabel: '已装备的科技',
      switchPresetLabel: '切换科技组',
      presetDefault: '默认',
      presetSlot: (n) => `科技组 ${n}`,
      loadoutReset: '恢复默认',
      loadoutResetTitle: '恢复为游戏默认科技携带配置',
      loadoutRemoveAria: (name) => `取消装配 ${name}`,
      techFullHint: (limit) => `已满 ${limit} 个科技槽，请先取消一项`,
      techDefaultBadge: '默认携带',
      noTechs: '无独立科技树',
    },
  },
  en: {
    nav: {
      ariaLabel: 'Primary navigation',
      player: 'Replay Player',
      models: 'Unit Hangar',
      languageAria: 'Interface language',
      openFile: 'Open File',
      replayList: 'Replays',
      runtimeMode: (mode) => `Runtime mode ${mode}`,
    },
    player: {
      stageAria: 'Battle replay viewport',
      emptyTitle: 'Select a Battle to Start Playback',
      emptyDescPrefix: 'Powered by ',
      emptyDescMiddle: ' with 2D/3D battlefield rendering, full HUD, tech/skill panels, and ',
      emptyDescSuffix: ' opening markers; collapse the right drawer anytime for full-bleed viewing.',
      computingTitle: 'Computing round timeline…',
      closeError: 'Dismiss error',
    },
    drawer: {
      ariaLabel: 'Replay selector and sessions',
      title: 'Replays',
      collapse: 'Collapse replay drawer',
      openSessions: 'Open Sessions',
      noSessions: 'No replay loaded yet',
      roundsLabel: (ready, total) => `${ready}/${total} ${total === 1 ? 'round' : 'rounds'}`,
      closeSession: (title) => `Close session ${title}`,
      searchLabel: 'Search local replay library',
      searchPlaceholder: 'Search local library…',
      remoteSearchLabel: 'Search qbisi/mechcore-replay archive',
      remoteSearchPlaceholder: 'Search mechcore-replay (e.g. 2026-11-12)…',
      searchResults: (count) => `Matches (${count})`,
      searching: 'Searching…',
      noMatches: 'No matching replays',
      clearSearch: 'Clear search',
      resultsCapped: (limit) => `Showing first ${limit} matches; refine query to narrow.`,
      mountLibraryDir: 'Mount Replay Folder',
      changeLibraryDir: 'Change replay folder',
      noLibraryHint: 'Start mechbench serve --library <dir> to search local directories, or drop files.',
    },
    models: {
      selectorAria: 'Unit selector roster',
      selectUnitBtn: 'Units',
      selectUnitTitle: 'Open unit selector grid',
      closePicker: 'Close unit selector',
      prevUnit: 'Previous unit',
      nextUnit: 'Next unit',
      searchLabel: 'Filter units',
      searchPlaceholder: 'Search units (EN / ZH / ID)…',
      filterAll: 'All',
      filterGround: 'Ground',
      filterAir: 'Air',
      filterHeavy: 'Giant / Titan',
      unitStatsAria: 'Unit combat stats and formation',
      stageAria: 'Unit 3D and 2D model stage',
      loadoutPaneAria: 'Unit technology loadout panel',
      loadingCatalog: 'Loading unit catalog…',
      noMatchingUnits: 'No matching units',
      viewModeAria: 'Viewport mode',
      view3d: '3D',
      view2d: '2D',
      actionsAria: 'Animation presets',
      actionWalk: 'Walk',
      actionAttack: 'Attack',
      rankAria: 'Unit rank',
      moreStatsToggle: 'Details',
      statCost: 'Cost',
      statUnlock: 'Unlock',
      statUpgrade: 'Upgrade',
      statHp: 'HP',
      statSpeed: 'Speed',
      statAtk: 'ATK',
      statDps: 'DPS',
      statSplash: 'Splash Range',
      statInterval: 'Interval',
      statRange: 'Range',
      statTarget: 'Target',
      statRotate: 'Turn Speed',
      statUpgradeExp: 'Upgrade EXP',
      statKillExp: 'Kill EXP',
      statReactor: 'Reactor DMG',
      statAttackType: 'Weapon',
      unitCountLabel: 'Units',
      unitMeters: 'm',
      unitSpeedUnit: 'm/s',
      unitSeconds: 's',
      meleeLabel: 'Melee',
      targetGroundOnly: 'Ground Only',
      targetAirOnly: 'Air Only',
      targetBoth: 'Ground & Air',
      targetNone: 'None',
      pathLabels: {
        projectile: 'Projectile',
        direct: 'Direct',
        laser: 'Beam',
        control_beam: 'Control',
        sweep: 'Sweep',
      },
      techTabLabel: 'Tech',
      activeSlotsLabel: 'Tech Slots',
      equippedTechsLabel: 'Equipped Technologies',
      switchPresetLabel: 'Tech Loadout Group',
      presetDefault: 'Default',
      presetSlot: (n) => `Preset ${n}`,
      loadoutReset: 'Reset',
      loadoutResetTitle: 'Restore the game default technology loadout',
      loadoutRemoveAria: (name) => `Unequip ${name}`,
      techFullHint: (limit) => `All ${limit} tech slots active; deactivate one first`,
      techDefaultBadge: 'Default',
      noTechs: 'No technologies',
    },
  },
};

interface I18nContextValue {
  locale: Locale;
  setLocale: (locale: Locale) => void;
  t: Messages;
  pick: (pair: Partial<LocalizedText> | undefined, fallback?: string) => string;
}

const I18nContext = createContext<I18nContextValue | null>(null);

export function I18nProvider({ children }: { children: ReactNode }) {
  const [locale, setLocaleState] = useState<Locale>(readInitialLocale);

  useEffect(() => {
    document.documentElement.lang = locale === 'zh' ? 'zh-CN' : 'en';
    try {
      window.localStorage.setItem(STORAGE_KEY, locale);
    } catch {
      // Ignore storage errors
    }
  }, [locale]);

  const setLocale = useCallback((next: Locale) => {
    setLocaleState(next);
  }, []);

  const pick = useCallback(
    (pair: Partial<LocalizedText> | undefined, fallback = '') => {
      if (!pair) return fallback;
      const primary = locale === 'zh' ? pair.zh : pair.en;
      const secondary = locale === 'zh' ? pair.en : pair.zh;
      return primary || secondary || fallback;
    },
    [locale],
  );

  const value = useMemo<I18nContextValue>(
    () => ({ locale, setLocale, t: MESSAGES[locale], pick }),
    [locale, setLocale, pick],
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nContextValue {
  const ctx = useContext(I18nContext);
  if (!ctx) {
    throw new Error('useI18n must be used inside I18nProvider');
  }
  return ctx;
}
