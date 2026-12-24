import { useCallback, useEffect, useMemo, useState } from 'react';
import { HeaderBar, type TopTab } from './components/HeaderBar';
import { ReplayDrawer } from './components/ReplayDrawer';
import { ReplayPlayerStage } from './components/ReplayPlayerStage';
import { UnitModelsView } from './components/UnitModelsView';
import { I18nProvider, useI18n } from './i18n';
import { hydratePlayerAssets, loadRawPlayerAssets, type PlayerAssetsBundle } from './player/assets';
import {
  createEngineClient,
  EngineClientContext,
  EngineClientError,
  useEngineClient,
} from './transport';
import type {
  CatalogJson,
  HostCapabilities,
  LibraryEntry,
  ModPackAssetsJson,
  SessionSummary,
} from './types/engine';

function WorkbenchApp() {
  const { locale, t } = useI18n();
  const client = useEngineClient();
  const [activeTab, setActiveTab] = useState<TopTab>('player');
  const [drawerOpen, setDrawerOpen] = useState(true);

  const [capabilities, setCapabilities] = useState<HostCapabilities | null>(null);
  const [catalog, setCatalog] = useState<CatalogJson | null>(null);
  const [packAssets, setPackAssets] = useState<ModPackAssetsJson | null>(null);
  const [baseAssets, setBaseAssets] = useState<PlayerAssetsBundle | null>(null);
  const assets = useMemo(
    () => (baseAssets ? hydratePlayerAssets(baseAssets, catalog, { packAssets, locale }) : null),
    [baseAssets, catalog, packAssets, locale],
  );

  const [library, setLibrary] = useState<LibraryEntry[]>([]);
  const [search, setSearch] = useState('');
  const [loadingLibrary, setLoadingLibrary] = useState(false);

  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const activeSession = useMemo(
    () => sessions.find((s) => s.id === activeSessionId) ?? null,
    [sessions, activeSessionId],
  );

  // Boot capabilities, catalog, visual asset bundles, and open sessions.
  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        let assetsLoadError: string | null = null;
        const [caps, openSessions, cat, modPackAssets] = await Promise.all([
          client.getCapabilities(),
          client.listSessions(),
          client.getCatalog(),
          client.getAssets().catch((err) => {
            assetsLoadError =
              err instanceof EngineClientError
                ? `${err.kind}: ${err.message}`
                : err instanceof Error
                  ? err.message
                  : String(err);
            return null;
          }),
        ]);
        if (cancelled) return;
        setCapabilities(caps);
        setCatalog(cat);
        setPackAssets(modPackAssets);
        if (assetsLoadError) {
          setError(assetsLoadError);
        }
        setSessions(openSessions);
        if (openSessions.length > 0) {
          setActiveSessionId(openSessions[0].id);
        }
        const loadedAssets = await loadRawPlayerAssets({
          packAssets: modPackAssets,
          resolveAssetUrl: client.resolveAssetUrl
            ? (ref) => client.resolveAssetUrl!(ref)
            : undefined,
        });
        if (cancelled) return;
        setBaseAssets(loadedAssets);

        // Optional `?replay=<entry>` deep-link (e.g. sharing a qbisi/mechcore-replay match).
        const requestedReplay = new URLSearchParams(window.location.search).get('replay')?.trim();
        if (requestedReplay && caps.local_library) {
          try {
            const opened = await client.openLibraryPath(requestedReplay);
            if (!cancelled) {
              setSessions((prev) => [opened, ...prev.filter((s) => s.id !== opened.id)]);
              setActiveSessionId(opened.id);
              setActiveTab('player');
            }
          } catch (replayErr) {
            if (!cancelled) {
              setError(
                replayErr instanceof EngineClientError
                  ? `${replayErr.kind}: ${replayErr.message}`
                  : String(replayErr),
              );
            }
          }
        }
      } catch (err) {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : String(err));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [client]);

  // Query local library entries only when the user types a search term.
  useEffect(() => {
    if (!capabilities?.local_library) return;
    const trimmed = search.trim();
    if (!trimmed) {
      setLibrary([]);
      setLoadingLibrary(false);
      return;
    }
    let cancelled = false;
    setLoadingLibrary(true);
    const timer = window.setTimeout(async () => {
      try {
        const entries = await client.listLibrary(trimmed, 200);
        if (!cancelled) setLibrary(entries);
      } catch (err) {
        if (!cancelled) setError(err instanceof Error ? err.message : String(err));
      } finally {
        if (!cancelled) setLoadingLibrary(false);
      }
    }, 120);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [client, capabilities?.local_library, search]);

  // Background poll while active session still has pending/computing rounds.
  useEffect(() => {
    if (!activeSession) return;
    const busy = activeSession.rounds.some(
      (r) => r.status === 'pending' || r.status === 'computing',
    );
    if (!busy) return;
    const interval = window.setInterval(async () => {
      try {
        const refreshed = await client.getSession(activeSession.id);
        setSessions((prev) => prev.map((s) => (s.id === refreshed.id ? refreshed : s)));
      } catch {
        // Ignore transient poll errors
      }
    }, 750);
    return () => window.clearInterval(interval);
  }, [client, activeSession]);

  const registerOpenedSession = useCallback((summary: SessionSummary) => {
    setSessions((prev) => [summary, ...prev.filter((s) => s.id !== summary.id)]);
    setActiveSessionId(summary.id);
    setActiveTab('player');
    setError(null);
  }, []);

  const handleOpenLibraryEntry = useCallback(
    async (entryId: string) => {
      setError(null);
      try {
        const summary = await client.openLibraryPath(entryId);
        registerOpenedSession(summary);
      } catch (err) {
        setError(err instanceof EngineClientError ? `${err.kind}: ${err.message}` : String(err));
      }
    },
    [client, registerOpenedSession],
  );

  const handleUploadFiles = useCallback(
    async (files: FileList) => {
      setError(null);
      for (const file of Array.from(files)) {
        try {
          const bytes = new Uint8Array(await file.arrayBuffer());
          const summary = await client.openDocumentBytes(file.name, bytes);
          registerOpenedSession(summary);
        } catch (err) {
          setError(err instanceof EngineClientError ? `${err.kind}: ${err.message}` : String(err));
        }
      }
    },
    [client, registerOpenedSession],
  );

  const handleOpenNativeFiles = useCallback(async () => {
    if (!client.openNativeFiles) return;
    setError(null);
    try {
      const opened = await client.openNativeFiles();
      for (const summary of opened) {
        registerOpenedSession(summary);
      }
    } catch (err) {
      setError(err instanceof EngineClientError ? `${err.kind}: ${err.message}` : String(err));
    }
  }, [client, registerOpenedSession]);

  const handleChooseLibraryDir = useCallback(async () => {
    if (!client.chooseLibraryDir) return;
    setError(null);
    try {
      const updated = await client.chooseLibraryDir();
      if (updated) {
        setCapabilities(updated);
        setLibrary([]);
        setSearch('');
      }
    } catch (err) {
      setError(err instanceof EngineClientError ? `${err.kind}: ${err.message}` : String(err));
    }
  }, [client]);

  // If the active session was closed or evicted, fall back to the next open session.
  useEffect(() => {
    if (activeSessionId && !sessions.some((s) => s.id === activeSessionId)) {
      setActiveSessionId(sessions[0]?.id ?? null);
    }
  }, [sessions, activeSessionId]);

  const handleCloseSession = useCallback(
    async (sessionId: string) => {
      try {
        await client.closeSession(sessionId);
      } catch {
        // Already gone
      }
      setSessions((prev) => prev.filter((s) => s.id !== sessionId));
    },
    [client],
  );

  const handleSessionRefresh = useCallback((updated: SessionSummary) => {
    setSessions((prev) => prev.map((s) => (s.id === updated.id ? updated : s)));
  }, []);

  return (
    <div className="app-shell">
      <HeaderBar
        activeTab={activeTab}
        capabilities={capabilities}
        onTabChange={setActiveTab}
      />

      {error && (
        <div className="floating-alert" role="alert">
          <span>{error}</span>
          <button
            type="button"
            className="btn-icon"
            aria-label={t.player.closeError}
            onClick={() => setError(null)}
          >
            ✕
          </button>
        </div>
      )}

      <main className="app-main">
        <div
          className={`player-workspace${drawerOpen ? ' player-workspace-drawer-open' : ''}`}
          hidden={activeTab !== 'player'}
        >
          <section className="player-stage-pane" aria-label={t.player.stageAria}>
            {activeSession && assets ? (
              <ReplayPlayerStage
                key={`${activeSession.id}:${locale}`}
                session={activeSession}
                assets={assets}
                active={activeTab === 'player'}
                drawerOpen={drawerOpen}
                onToggleDrawer={() => setDrawerOpen((v) => !v)}
                onSessionRefresh={handleSessionRefresh}
                onError={setError}
              />
            ) : (
              <div className="player-empty-stage">
                <div className="empty-card">
                  <h2>{t.player.emptyTitle}</h2>
                  <p>
                    {t.player.emptyDescPrefix}
                    <code>mechcore-engine</code>
                    {t.player.emptyDescMiddle}
                    <code>S(0)</code>
                    {t.player.emptyDescSuffix}
                  </p>
                </div>
                <button
                  type="button"
                  className={`player-corner-list-btn${drawerOpen ? ' player-corner-list-btn-active' : ''}`}
                  aria-expanded={drawerOpen}
                  aria-controls="replay-drawer"
                  aria-label={t.nav.replayList}
                  title={t.nav.replayList}
                  onClick={() => setDrawerOpen((v) => !v)}
                >
                  <svg viewBox="0 0 24 24" aria-hidden="true">
                    <path d="M4 6h16M4 12h11M4 18h9" strokeLinecap="round" />
                    <path d="m16 14 5 3-5 3Z" fill="currentColor" stroke="none" />
                  </svg>
                </button>
              </div>
            )}
          </section>

          <ReplayDrawer
            open={drawerOpen}
            capabilities={capabilities}
            sessions={sessions}
            activeSessionId={activeSessionId}
            library={library}
            search={search}
            loadingLibrary={loadingLibrary}
            onClose={() => setDrawerOpen(false)}
            onSearchChange={setSearch}
            onSelectSession={(id) => {
              setActiveSessionId(id);
              setError(null);
            }}
            onCloseSession={handleCloseSession}
            onOpenLibraryEntry={handleOpenLibraryEntry}
            onUploadFiles={handleUploadFiles}
            onOpenNativeFiles={
              capabilities?.native_file_dialog && client.openNativeFiles
                ? handleOpenNativeFiles
                : undefined
            }
            onChooseLibraryDir={
              capabilities?.native_file_dialog && client.chooseLibraryDir
                ? handleChooseLibraryDir
                : undefined
            }
          />
        </div>

        <div className="models-workspace" hidden={activeTab !== 'models'}>
          <UnitModelsView
            catalog={catalog}
            assets={assets}
            active={activeTab === 'models'}
          />
        </div>
      </main>
    </div>
  );
}

export function App() {
  const client = useMemo(() => createEngineClient(), []);
  return (
    <I18nProvider>
      <EngineClientContext.Provider value={client}>
        <WorkbenchApp />
      </EngineClientContext.Provider>
    </I18nProvider>
  );
}
