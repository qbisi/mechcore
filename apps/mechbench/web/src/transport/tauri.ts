import type {
  CatalogJson,
  HostCapabilities,
  LibraryEntry,
  RoundTimelinePayload,
  SessionSummary,
} from '../types/engine';
import { EngineClientError, type EngineClient } from './client';

interface TauriInternals {
  invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: TauriInternals;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && Boolean(window.__TAURI_INTERNALS__);
}

/**
 * Tauri v2 desktop IPC transport delegating directly to `mechbench-tauri`
 * commands backed by `mechbench-core`.
 */
export class TauriEngineClient implements EngineClient {
  private invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
    const internals = window.__TAURI_INTERNALS__;
    if (!internals) {
      return Promise.reject(new EngineClientError('failed', 'Tauri runtime is not available'));
    }
    return internals.invoke<T>(cmd, args);
  }

  getCapabilities(): Promise<HostCapabilities> {
    return this.invoke<HostCapabilities>('get_capabilities');
  }

  getCatalog(): Promise<CatalogJson> {
    return this.invoke<CatalogJson>('get_catalog');
  }

  listLibrary(query?: string, limit = 1500): Promise<LibraryEntry[]> {
    return this.invoke<LibraryEntry[]>('list_library', { query, limit });
  }

  listSessions(): Promise<SessionSummary[]> {
    return this.invoke<SessionSummary[]>('list_sessions');
  }

  openDocumentBytes(name: string, bytes: Uint8Array, seed?: number): Promise<SessionSummary> {
    return this.invoke<SessionSummary>('open_document_bytes', {
      name,
      bytes: Array.from(bytes),
      seed,
    });
  }

  openLibraryPath(entryId: string, seed?: number): Promise<SessionSummary> {
    return this.invoke<SessionSummary>('open_library_path', { path: entryId, seed });
  }

  getSession(sessionId: string): Promise<SessionSummary> {
    return this.invoke<SessionSummary>('get_session', { sessionId });
  }

  closeSession(sessionId: string): Promise<void> {
    return this.invoke<void>('close_session', { sessionId });
  }

  getRoundTimeline(sessionId: string, roundIndex: number): Promise<RoundTimelinePayload> {
    return this.invoke<RoundTimelinePayload>('get_round_timeline', { sessionId, roundIndex });
  }
}
