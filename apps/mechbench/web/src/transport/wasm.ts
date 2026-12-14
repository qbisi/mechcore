import type {
  CatalogJson,
  HostCapabilities,
  LibraryEntry,
  RoundTimelinePayload,
  SessionSummary,
} from '../types/engine';
import { EngineClientError, type EngineClient } from './client';

/**
 * Placeholder Web Worker WASM transport for future static GitHub Pages builds.
 * Implementing this class against `mechbench-wasm` requires zero changes in
 * React components or stores.
 */
export class WasmEngineClient implements EngineClient {
  private unsupported(): never {
    throw new EngineClientError(
      'refused',
      'Static WASM engine worker is not bundled in this build; run mechbench serve or the desktop client.',
    );
  }

  getCapabilities(): Promise<HostCapabilities> {
    return Promise.resolve({
      mode: 'wasm',
      game_build: 'unloaded',
      local_library: false,
      native_file_dialog: false,
      mcfr_archive: false,
      external_bots: false,
      multi_thread: false,
    });
  }

  getCatalog(): Promise<CatalogJson> {
    this.unsupported();
  }

  listLibrary(): Promise<LibraryEntry[]> {
    return Promise.resolve([]);
  }

  listSessions(): Promise<SessionSummary[]> {
    return Promise.resolve([]);
  }

  openDocumentBytes(): Promise<SessionSummary> {
    this.unsupported();
  }

  openLibraryPath(): Promise<SessionSummary> {
    this.unsupported();
  }

  getSession(): Promise<SessionSummary> {
    this.unsupported();
  }

  closeSession(): Promise<void> {
    this.unsupported();
  }

  getRoundTimeline(): Promise<RoundTimelinePayload> {
    this.unsupported();
  }
}
