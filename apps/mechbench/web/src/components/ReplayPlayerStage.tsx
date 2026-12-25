import { useCallback, useEffect, useRef, useState } from 'react';
import { useI18n } from '../i18n';
import type { PlayerAssetsBundle } from '../player/assets';
import { useEngineClient } from '../transport';
import type { SessionSummary, Timeline } from '../types/engine';

interface StageWindow extends Window {
  bootMechbenchPlayer?: (config: {
    title: string;
    autoPlay: boolean;
    drawerOpen: boolean;
    drawerLabel: string;
    onToggleDrawer: () => void;
    embedded: {
      live: true;
      rounds: Array<{ index: number; round: number }>;
      initial: Timeline;
      initialIndex?: number;
    };
    assetsManifest?: PlayerAssetsBundle['manifest'];
    rosterAssets: PlayerAssetsBundle['roster'];
    arsenalAssets: PlayerAssetsBundle['arsenal'];
    towerAssets: PlayerAssetsBundle['towers'];
    officerAssets: PlayerAssetsBundle['officers'];
    overlayStyles?: string[];
    overlayScripts?: string[];
    fetchRound: (index: number) => Promise<Timeline>;
  }) => void;
  setMechbenchDrawerState?: (open: boolean, label: string) => void;
  player?: {
    pause(): void;
    play(): void;
  };
}

interface ReplayPlayerStageProps {
  session: SessionSummary;
  assets: PlayerAssetsBundle;
  active: boolean;
  drawerOpen: boolean;
  initialRound?: number;
  autoPlayOverride?: boolean;
  onToggleDrawer: () => void;
  onSessionRefresh: (summary: SessionSummary) => void;
  onError: (message: string) => void;
}

const NO_AUTOPLAY_KINDS = new Set(['match', 'layout', 'fight']);

/**
 * Hosts the 2D/3D battlefield playback stage in a full-bleed same-origin
 * viewport while routing all round fetches through `EngineClient`.
 */
export function ReplayPlayerStage({
  session,
  assets,
  active,
  drawerOpen,
  initialRound,
  autoPlayOverride,
  onToggleDrawer,
  onSessionRefresh,
  onError,
}: ReplayPlayerStageProps) {
  const { t } = useI18n();
  const client = useEngineClient();
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const toggleDrawerRef = useRef(onToggleDrawer);
  toggleDrawerRef.current = onToggleDrawer;
  const maxRoundIndex = Math.max(0, session.rounds.length - 1);
  const targetRound = Math.max(0, Math.min(initialRound ?? 0, maxRoundIndex));

  const [initialTimeline, setInitialTimeline] = useState<Timeline | null>(null);
  const [iframeLoaded, setIframeLoaded] = useState(false);
  const [loading, setLoading] = useState(true);
  const bootedRef = useRef(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Load initial round for this session via EngineClient.
  useEffect(() => {
    let cancelled = false;
    bootedRef.current = false;
    setInitialTimeline(null);
    setLoading(true);
    client
      .getRoundTimeline(session.id, targetRound)
      .then(async (payload) => {
        if (cancelled) return;
        setInitialTimeline(payload.timeline);
        setLoading(false);
        try {
          const refreshed = await client.getSession(session.id);
          if (!cancelled) onSessionRefresh(refreshed);
        } catch {
          // Ignore secondary refresh errors
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setLoading(false);
          onError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [client, session.id, targetRound, onSessionRefresh, onError]);

  const fetchRoundForStage = useCallback(
    async (index: number): Promise<Timeline> => {
      const payload = await client.getRoundTimeline(session.id, index);
      if (mountedRef.current) {
        client
          .getSession(session.id)
          .then((refreshed) => {
            if (mountedRef.current) onSessionRefresh(refreshed);
          })
          .catch(() => {});
      }
      return payload.timeline;
    },
    [client, session.id, onSessionRefresh],
  );

  // Boot the 1:1 player stage once both iframe DOM and initial timeline are ready.
  useEffect(() => {
    if (!iframeLoaded || !initialTimeline || bootedRef.current) return;
    const win = iframeRef.current?.contentWindow as StageWindow | null;
    if (!win?.bootMechbenchPlayer) return;
    bootedRef.current = true;
    win.bootMechbenchPlayer({
      title: session.title,
      autoPlay: autoPlayOverride ?? !NO_AUTOPLAY_KINDS.has(session.kind),
      drawerOpen,
      drawerLabel: t.nav.replayList,
      onToggleDrawer: () => toggleDrawerRef.current(),
      embedded: {
        live: true,
        rounds: session.rounds.map((r) => ({ index: r.index, round: r.round })),
        initial: initialTimeline,
        initialIndex: targetRound,
      },
      assetsManifest: assets.manifest,
      rosterAssets: assets.roster,
      arsenalAssets: assets.arsenal,
      towerAssets: assets.towers,
      officerAssets: assets.officers,
      overlayStyles: assets.overlayStyles,
      overlayScripts: assets.overlayScripts,
      fetchRound: fetchRoundForStage,
    });
  }, [
    iframeLoaded,
    initialTimeline,
    session.title,
    session.kind,
    session.rounds,
    targetRound,
    autoPlayOverride,
    drawerOpen,
    t.nav.replayList,
    assets,
    fetchRoundForStage,
  ]);

  // Keep the bottom-right replay list button synced with React drawer/language state.
  useEffect(() => {
    if (!iframeLoaded) return;
    const win = iframeRef.current?.contentWindow as StageWindow | null;
    win?.setMechbenchDrawerState?.(drawerOpen, t.nav.replayList);
  }, [iframeLoaded, drawerOpen, t.nav.replayList]);

  // Pause playback automatically when user switches to the Unit Hangar tab.
  useEffect(() => {
    if (!active) {
      const win = iframeRef.current?.contentWindow as StageWindow | null;
      win?.player?.pause();
    }
  }, [active]);

  return (
    <div className="player-stage-host">
      {loading && (
        <div className="stage-loading-overlay" aria-live="polite">
          <div className="stage-loading-card">
            <strong>{t.player.computingTitle}</strong>
            <span>
              {session.title} · {session.kind}
            </span>
          </div>
        </div>
      )}
      <iframe
        ref={iframeRef}
        className="player-stage-frame"
        src="./player-stage.html"
        title={`${session.title} battle replay player`}
        onLoad={() => setIframeLoaded(true)}
      />
    </div>
  );
}
