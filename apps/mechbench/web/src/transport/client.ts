import type {
  AssetRefJson,
  CatalogJson,
  HostCapabilities,
  LibraryEntry,
  ModPackAssetsJson,
  RoundTimelinePayload,
  SessionSummary,
} from '../types/engine';

export class EngineClientError extends Error {
  readonly kind: string;
  readonly status?: number;
  readonly details?: unknown;

  constructor(kind: string, message: string, status?: number, details?: unknown) {
    super(message);
    this.name = 'EngineClientError';
    this.kind = kind;
    this.status = status;
    this.details = details;
  }
}

/**
 * Mode-agnostic transport contract implemented identically by:
 *   - HttpEngineClient (local Axum web backend / AGY sidebar debugging)
 *   - TauriEngineClient (desktop Tauri v2 host)
 *   - WasmEngineClient (static GitHub Pages Web Worker)
 */
export interface EngineClient {
  getCapabilities(): Promise<HostCapabilities>;
  getCatalog(): Promise<CatalogJson>;
  getAssets(): Promise<ModPackAssetsJson | null>;
  resolveAssetUrl?(ref: AssetRefJson): Promise<string | null>;
  listLibrary(query?: string, limit?: number): Promise<LibraryEntry[]>;
  listSessions(): Promise<SessionSummary[]>;
  openDocumentBytes(name: string, bytes: Uint8Array, seed?: number): Promise<SessionSummary>;
  openLibraryPath(entryId: string, seed?: number): Promise<SessionSummary>;
  openNativeFiles?(): Promise<SessionSummary[]>;
  chooseLibraryDir?(): Promise<HostCapabilities | null>;
  getSession(sessionId: string): Promise<SessionSummary>;
  closeSession(sessionId: string): Promise<void>;
  getRoundTimeline(sessionId: string, roundIndex: number): Promise<RoundTimelinePayload>;
}
