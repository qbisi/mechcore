import { useI18n } from '../i18n';
import type { HostCapabilities } from '../types/engine';

export type TopTab = 'player' | 'models';

interface HeaderBarProps {
  activeTab: TopTab;
  capabilities: HostCapabilities | null;
  onTabChange: (tab: TopTab) => void;
}

export function HeaderBar({
  activeTab,
  capabilities,
  onTabChange,
}: HeaderBarProps) {
  const { locale, setLocale, t } = useI18n();
  const mode = capabilities?.mode ?? 'http';
  const fsms = capabilities?.behavior_machines ?? [];

  return (
    <header className="workbench-header">
      <div className="brand-group">
        <h1 className="brand-title">MECHBENCH</h1>
        <nav className="primary-nav" aria-label={t.nav.ariaLabel}>
          <button
            type="button"
            className={`nav-tab${activeTab === 'player' ? ' nav-tab-active' : ''}`}
            aria-current={activeTab === 'player' ? 'page' : undefined}
            onClick={() => onTabChange('player')}
          >
            {t.nav.player}
          </button>
          <button
            type="button"
            className={`nav-tab${activeTab === 'models' ? ' nav-tab-active' : ''}`}
            aria-current={activeTab === 'models' ? 'page' : undefined}
            onClick={() => onTabChange('models')}
          >
            {t.nav.models}
          </button>
        </nav>
      </div>

      <div className="header-actions">
        {fsms.length > 0 && (
          <span
            className="pill pill-fsm"
            title={`Active ModPack FSMs: ${fsms.join(', ')}`}
          >
            FSM: {fsms.length}
          </span>
        )}

        <span
          className={`pill pill-pack pill-${mode}`}
          aria-label={t.nav.runtimeMode(mode)}
          title={`${mode.toUpperCase()}${capabilities?.pack_id ? ` · ${capabilities.pack_id}` : ''}${capabilities ? ` · ${capabilities.game_build}` : ''}`}
        >
          {mode.toUpperCase()}
          {capabilities?.pack_id ? ` · ${capabilities.pack_id}` : ''}
          {capabilities ? ` · ${capabilities.game_build}` : ''}
        </span>

        <div className="segmented lang-switch" role="group" aria-label={t.nav.languageAria}>
          <button
            type="button"
            className={`seg-btn${locale === 'zh' ? ' seg-btn-active' : ''}`}
            aria-pressed={locale === 'zh'}
            onClick={() => setLocale('zh')}
          >
            中文
          </button>
          <button
            type="button"
            className={`seg-btn${locale === 'en' ? ' seg-btn-active' : ''}`}
            aria-pressed={locale === 'en'}
            onClick={() => setLocale('en')}
          >
            EN
          </button>
        </div>
      </div>
    </header>
  );
}
