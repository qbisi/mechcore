import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { HeaderBar, type TopTab } from './components/HeaderBar';
import { ReplayDrawer } from './components/ReplayDrawer';
import { ReplayPlayerStage } from './components/ReplayPlayerStage';
import { UnitModelsView } from './components/UnitModelsView';
import { decodeHashDoc, parseHashDoc } from './hashDoc';
import { I18nProvider, useI18n } from './i18n';
import {
  hydratePlayerAssets,
  loadDocumentScripts,
  loadRawPlayerAssets,
  type PlayerAssetsBundle,
} from './player/assets';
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

interface SessionLaunchOptions {
  initialRound?: number;
  autoPlay?: boolean;
  nonce: number;
}

function formatClientError(err: unknown): string {
  if (err instanceof EngineClientError) {
    return `${err.kind}: ${err.message}`;
  }
  return err instanceof Error ? err.message : String(err);
}

function initialDrawerOpen(): boolean {
  if (typeof window === 'undefined') return true;
  if (window.innerWidth < 960) return false;
  const params = new URLSearchParams(window.location.search);
  if (params.get('session')) return false;
  if (parseHashDoc(window.location.hash)) return false;
  return true;
}

function WorkbenchApp() {
  const { locale, t } = useI18n();
  const client = useEngineClient();
  const [activeTab, setActiveTab] = useState<TopTab>('player');
  const [drawerOpen, setDrawerOpen] = useState<boolean>(initialDrawerOpen);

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
  const [sessionLaunchOptions, setSessionLaunchOptions] = useState<
    Record<string, SessionLaunchOptions>
  >({});
  const [error, setError] = useState<string | null>(null);
  const hashLoadSeqRef = useRef(0);
  const launchNonceRef = useRef(0);

  const activeSession = useMemo(
    () => sessions.find((s) => s.id === activeSessionId) ?? null,
    [sessions, activeSessionId],
  );
  const activeLaunchOptions = activeSessionId
    ? sessionLaunchOptions[activeSessionId]
    : undefined;

  const openFromHash = useCallback(
    async (hash: string): Promise<boolean> => {
      let parsed;
      try {
        parsed = parseHashDoc(hash);
      } catch (err) {
        setError(formatClientError(err));
        return true;
      }
      if (!parsed) return false;
      const seq = ++hashLoadSeqRef.current;
      try {
        const decoded = await decodeHashDoc(parsed);
        if (seq !== hashLoadSeqRef.current) return true;
        const opened = await client.openDocumentBytes(
          decoded.name,
          decoded.bytes,
          decoded.seed,
        );
        if (seq !== hashLoadSeqRef.current) return true;
        const nonce = ++launchNonceRef.current;
        setSessionLaunchOptions((prev) => ({
          ...prev,
          [opened.id]: {
            initialRound: decoded.round,
            autoPlay: decoded.autoplay,
            nonce,
          },
        }));
        setSessions((prev) => [opened, ...prev.filter((s) => s.id !== opened.id)]);
        setActiveSessionId(opened.id);
        setActiveTab('player');
        if (window.innerWidth < 960) setDrawerOpen(false);
        setError(null);
        return true;
      } catch (err) {
        if (seq === hashLoadSeqRef.current) {
          setError(formatClientError(err));
        }
        return true;
      }
    },
    [client],
  );

  const focusSession = useCallback(
    async (
      sessionId: string,
      options?: { round?: number; autoplay?: boolean },
    ): Promise<void> => {
      try {
        const refreshed = await client.getSession(sessionId);
        const nonce = ++launchNonceRef.current;
        setSessionLaunchOptions((prev) => ({
          ...prev,
          [refreshed.id]: {
            initialRound: options?.round,
            autoPlay: options?.autoplay,
            nonce,
          },
        }));
        setSessions((prev) => [refreshed, ...prev.filter((s) => s.id !== refreshed.id)]);
        setActiveSessionId(refreshed.id);
        setActiveTab('player');
        if (window.innerWidth < 960) setDrawerOpen(false);
        setError(null);
      } catch (err) {
        setError(formatClientError(err));
      }
    },
    [client],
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
        if (loadedAssets.overlayScripts.length > 0) {
          const spriteScripts = loadedAssets.overlayScripts.filter(
            (u) => u.includes('sandworm') || u.includes('sprites'),
          );
          await loadDocumentScripts(spriteScripts);
        }
        if (cancelled) return;
        setBaseAssets(loadedAssets);

        // Optional `#doc=<base64url>` inline payload.
        const hasHashDoc = await openFromHash(window.location.hash);
        if (cancelled) return;

        // Optional `?session=<id>&round=<n>&autoplay=<0|1>` deep-link (used by `mechbench mcp`).
        const searchParams = new URLSearchParams(window.location.search);
        const requestedSession = searchParams.get('session')?.trim();
        if (!hasHashDoc && requestedSession) {
          const rawRound = searchParams.get('round')?.trim();
          const parsedRound =
            rawRound && /^\d+$/.test(rawRound) ? Number(rawRound) : undefined;
          const rawAutoplay = searchParams.get('autoplay')?.trim().toLowerCase();
          const parsedAutoplay =
            rawAutoplay === '1' || rawAutoplay === 'true'
              ? true
              : rawAutoplay === '0' || rawAutoplay === 'false'
                ? false
                : undefined;
          await focusSession(requestedSession, {
            round: parsedRound,
            autoplay: parsedAutoplay,
          });
          return;
        }

        // Optional `?replay=<entry>` local library deep-link.
        const requestedReplay = searchParams.get('replay')?.trim();
        if (!hasHashDoc && requestedReplay && caps.local_library) {
          try {
            const opened = await client.openLibraryPath(requestedReplay);
            if (!cancelled) {
              setSessions((prev) => [opened, ...prev.filter((s) => s.id !== opened.id)]);
              setActiveSessionId(opened.id);
              setActiveTab('player');
            }
          } catch (replayErr) {
            if (!cancelled) {
              setError(formatClientError(replayErr));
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
  }, [client, openFromHash, focusSession]);

  // Allow live switching by updating `#doc=...` without reloading the page or 3D assets.
  useEffect(() => {
    const onHashChange = () => {
      void openFromHash(window.location.hash);
    };
    window.addEventListener('hashchange', onHashChange);
    return () => window.removeEventListener('hashchange', onHashChange);
  }, [openFromHash]);

  // Allow in-place session focus from the Antigravity MCP App host frame (`mechbench mcp`).
  useEffect(() => {
    const onMessage = (event: MessageEvent<unknown>) => {
      const data = event.data;
      if (!data || typeof data !== 'object') return;
      const msg = data as {
        type?: unknown;
        sessionId?: unknown;
        round?: unknown;
        autoplay?: unknown;
      };
      if (msg.type !== 'mechbench:focus' || typeof msg.sessionId !== 'string' || !msg.sessionId) {
        return;
      }
      const round = typeof msg.round === 'number' && Number.isInteger(msg.round) && msg.round >= 0
        ? msg.round
        : undefined;
      const autoplay = typeof msg.autoplay === 'boolean' ? msg.autoplay : undefined;
      void focusSession(msg.sessionId, { round, autoplay });
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [focusSession]);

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
      setSessionLaunchOptions((prev) => {
        if (!(sessionId in prev)) return prev;
        const next = { ...prev };
        delete next[sessionId];
        return next;
      });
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
                key={`${activeSession.id}:${locale}:${activeLaunchOptions?.nonce ?? 0}`}
                session={activeSession}
                assets={assets}
                active={activeTab === 'player'}
                drawerOpen={drawerOpen}
                initialRound={activeLaunchOptions?.initialRound}
                autoPlayOverride={activeLaunchOptions?.autoPlay}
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
