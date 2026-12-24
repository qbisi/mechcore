import type {
  AssetRefJson,
  CatalogJson,
  HostCapabilities,
  LibraryEntry,
  ModPackAssetsJson,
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

function mimeTypeForPath(path: string): string {
  const ext = path.split('.').pop()?.toLowerCase();
  switch (ext) {
    case 'png':
      return 'image/png';
    case 'webp':
      return 'image/webp';
    case 'jpg':
    case 'jpeg':
      return 'image/jpeg';
    case 'svg':
      return 'image/svg+xml';
    case 'glb':
      return 'model/gltf-binary';
    case 'gltf':
      return 'model/gltf+json';
    case 'json':
      return 'application/json';
    default:
      return 'application/octet-stream';
  }
}

/**
 * Tauri v2 desktop IPC transport delegating directly to `mechbench-tauri`
 * commands backed by `mechbench-core`.
 */
export class TauriEngineClient implements EngineClient {
  private readonly assetUrlCache = new Map<string, Promise<string | null>>();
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

  getAssets(): Promise<ModPackAssetsJson | null> {
    return this.invoke<ModPackAssetsJson | null>('get_assets');
  }

  resolveAssetUrl(ref: AssetRefJson): Promise<string | null> {
    const cacheKey = `${ref.pack_id}:${ref.path}`;
    const existing = this.assetUrlCache.get(cacheKey);
    if (existing) return existing;
    const pending = this.invoke<ArrayBuffer | Uint8Array>('read_pack_asset', {
      packId: ref.pack_id,
      path: ref.path,
    })
      .then((raw) => {
        const bytes = raw instanceof Uint8Array
          ? new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength)
          : new Uint8Array(raw);
        const copy = new Uint8Array(bytes.byteLength);
        copy.set(bytes);
        const blob = new Blob([copy.buffer], { type: mimeTypeForPath(ref.path) });
        return URL.createObjectURL(blob);
      })
      .catch(() => null);
    this.assetUrlCache.set(cacheKey, pending);
    return pending;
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
