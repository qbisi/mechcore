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

interface TauriErrorPayload {
  kind?: string;
  reason?: string;
  details?: unknown;
}

const utf8Decoder = new TextDecoder();

/**
 * Tauri v2 desktop IPC transport delegating directly to `mechbench-tauri`
 * commands backed by `mechbench-core`.
 */
export class TauriEngineClient implements EngineClient {
  private async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
    const internals = window.__TAURI_INTERNALS__;
    if (!internals) {
      throw new EngineClientError('failed', 'Tauri runtime is not available');
    }
    try {
      return await internals.invoke<T>(cmd, args);
    } catch (err) {
      if (err && typeof err === 'object' && 'reason' in err) {
        const payload = err as TauriErrorPayload;
        throw new EngineClientError(
          payload.kind ?? 'failed',
          payload.reason ?? 'Desktop command failed',
          undefined,
          payload.details,
        );
      }
      throw new EngineClientError('failed', err instanceof Error ? err.message : String(err));
    }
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

  openNativeFiles(): Promise<SessionSummary[]> {
    return this.invoke<SessionSummary[]>('open_native_files');
  }

  chooseLibraryDir(): Promise<HostCapabilities | null> {
    return this.invoke<HostCapabilities | null>('choose_library_dir');
  }

  getSession(sessionId: string): Promise<SessionSummary> {
    return this.invoke<SessionSummary>('get_session', { sessionId });
  }

  closeSession(sessionId: string): Promise<void> {
    return this.invoke<void>('close_session', { sessionId });
  }

  async getRoundTimeline(sessionId: string, roundIndex: number): Promise<RoundTimelinePayload> {
    const raw = await this.invoke<ArrayBuffer | Uint8Array | RoundTimelinePayload>(
      'get_round_timeline',
      { sessionId, roundIndex },
    );
    if (raw instanceof ArrayBuffer || ArrayBuffer.isView(raw)) {
      return JSON.parse(utf8Decoder.decode(raw)) as RoundTimelinePayload;
    }
    return raw;
  }
}
