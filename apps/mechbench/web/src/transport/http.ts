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

interface ApiErrorBody {
  error?: {
    kind?: string;
    reason?: string;
    details?: unknown;
  };
}

export class HttpEngineClient implements EngineClient {
  private readonly baseUrl: string;

  constructor(baseUrl = '') {
    this.baseUrl = baseUrl.replace(/\/+$/, '');
  }

  private async requestJson<T>(path: string, init?: RequestInit): Promise<T> {
    const response = await fetch(`${this.baseUrl}${path}`, init);
    if (!response.ok) {
      let body: ApiErrorBody | null = null;
      try {
        body = (await response.json()) as ApiErrorBody;
      } catch {
        // Non-JSON error body
      }
      throw new EngineClientError(
        body?.error?.kind ?? 'failed',
        body?.error?.reason ?? `HTTP ${response.status} ${response.statusText}`,
        response.status,
        body?.error?.details,
      );
    }
    if (response.status === 204) {
      return undefined as T;
    }
    return (await response.json()) as T;
  }

  getCapabilities(): Promise<HostCapabilities> {
    return this.requestJson<HostCapabilities>('/api/capabilities');
  }

  getCatalog(): Promise<CatalogJson> {
    return this.requestJson<CatalogJson>('/api/catalog');
  }

  getAssets(): Promise<ModPackAssetsJson | null> {
    return this.requestJson<ModPackAssetsJson | null>('/api/assets');
  }

  resolveAssetUrl(ref: AssetRefJson): Promise<string | null> {
    const encodedPath = ref.path
      .split('/')
      .filter(Boolean)
      .map(encodeURIComponent)
      .join('/');
    if (!encodedPath) return Promise.resolve(null);
    return Promise.resolve(
      `${this.baseUrl}/api/assets/files/${encodeURIComponent(ref.pack_id)}/${encodedPath}`,
    );
  }

  async listLibrary(query?: string, limit = 1500): Promise<LibraryEntry[]> {
    const params = new URLSearchParams({ limit: String(limit) });
    if (query && query.trim()) params.set('q', query.trim());
    const data = await this.requestJson<{ entries: LibraryEntry[] }>(`/api/library?${params}`);
    return data.entries;
  }

  async listSessions(): Promise<SessionSummary[]> {
    const data = await this.requestJson<{ sessions: SessionSummary[] }>('/api/sessions');
    return data.sessions;
  }

  openDocumentBytes(name: string, bytes: Uint8Array, seed?: number): Promise<SessionSummary> {
    const params = new URLSearchParams({ name });
    if (seed != null) params.set('seed', String(seed));
    const body = new Uint8Array(bytes.byteLength);
    body.set(bytes);
    return this.requestJson<SessionSummary>(`/api/sessions?${params}`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/octet-stream',
        'X-Mechbench-Name': name,
      },
      body: body.buffer,
    });
  }

  openLibraryPath(entryId: string, seed?: number): Promise<SessionSummary> {
    return this.requestJson<SessionSummary>('/api/sessions/path', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ path: entryId, seed }),
    });
  }

  getSession(sessionId: string): Promise<SessionSummary> {
    return this.requestJson<SessionSummary>(`/api/sessions/${encodeURIComponent(sessionId)}`);
  }

  async closeSession(sessionId: string): Promise<void> {
    await this.requestJson<void>(`/api/sessions/${encodeURIComponent(sessionId)}`, {
      method: 'DELETE',
    });
  }

  getRoundTimeline(sessionId: string, roundIndex: number): Promise<RoundTimelinePayload> {
    return this.requestJson<RoundTimelinePayload>(
      `/api/sessions/${encodeURIComponent(sessionId)}/rounds/${roundIndex}`,
    );
  }
}
