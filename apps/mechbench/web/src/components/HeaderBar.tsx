import { useRef } from 'react';
import { useI18n } from '../i18n';
import type { HostCapabilities } from '../types/engine';

export type TopTab = 'player' | 'models';

interface HeaderBarProps {
  activeTab: TopTab;
  capabilities: HostCapabilities | null;
  onTabChange: (tab: TopTab) => void;
  onLoadMpackFiles?: (files: FileList) => void;
}

export function HeaderBar({
  activeTab,
  capabilities,
  onTabChange,
  onLoadMpackFiles,
}: HeaderBarProps) {
  const { locale, setLocale, t } = useI18n();
  const mpackInputRef = useRef<HTMLInputElement | null>(null);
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
            className="pill"
            title={`Active ModPack FSMs: ${fsms.join(', ')}`}
          >
            FSM: {fsms.length}
          </span>
        )}

        {onLoadMpackFiles && (
          <>
            <input
              ref={mpackInputRef}
              type="file"
              accept=".mpack"
              multiple
              style={{ display: 'none' }}
              onChange={(e) => {
                if (e.target.files && e.target.files.length > 0) {
                  onLoadMpackFiles(e.target.files);
                }
                e.target.value = '';
              }}
            />
            <button
              type="button"
              className="nav-tab"
              title={
                locale === 'zh'
                  ? '加载本地 .mpack 基础包（可多选叠加 overlay .mpack）'
                  : 'Load local .mpack base pack (multi-select to stack overlay .mpack files)'
              }
              onClick={() => mpackInputRef.current?.click()}
            >
              {locale === 'zh' ? '加载 .mpack' : 'Load .mpack'}
            </button>
          </>
        )}

        <span className={`pill pill-${mode}`} aria-label={t.nav.runtimeMode(mode)}>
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
