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
import { fetchReplayRepoBytes, searchReplayRepo } from './replayRepo';

interface WorkerErrorPayload {
  kind: string;
  reason: string;
  details?: unknown;
}

type WorkerResponse =
  | { id: number; ok: true; value: unknown }
  | { id: number; ok: false; error: WorkerErrorPayload };

interface PendingCall {
  resolve: (value: unknown) => void;
  reject: (reason: unknown) => void;
}

const utf8Decoder = new TextDecoder();

/**
 * Pure-browser WebAssembly transport running `mechcore-engine` inside a
 * Dedicated Web Worker and searching/loading public matches from
 * `qbisi/mechcore-replay`.
 */
interface WasmPackMeta {
  game_build: string;
  pack_id: string;
  pack_version: string;
  fingerprint: string;
  behavior_machines: string[];
  has_pack_assets: boolean;
}

function packOverlayBundle(overlays?: Uint8Array[]): Uint8Array | undefined {
  if (!overlays || overlays.length === 0) return undefined;
  let total = 0;
  for (const chunk of overlays) total += 4 + chunk.byteLength;
  const buf = new Uint8Array(total);
  const view = new DataView(buf.buffer);
  let offset = 0;
  for (const chunk of overlays) {
    view.setUint32(offset, chunk.byteLength, true);
    offset += 4;
    buf.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return buf;
}

function mimeForAssetPath(path: string): string {
  const lower = path.toLowerCase();
  if (lower.endsWith('.png')) return 'image/png';
  if (lower.endsWith('.svg')) return 'image/svg+xml';
  if (lower.endsWith('.webp')) return 'image/webp';
  if (lower.endsWith('.jpg') || lower.endsWith('.jpeg')) return 'image/jpeg';
  if (lower.endsWith('.glb')) return 'model/gltf-binary';
  if (lower.endsWith('.gltf')) return 'model/gltf+json';
  if (lower.endsWith('.json')) return 'application/json; charset=utf-8';
  if (lower.endsWith('.woff2')) return 'font/woff2';
  return 'application/octet-stream';
}

export class WasmEngineClient implements EngineClient {
  private worker: Worker | null = null;
  private readyPromise: Promise<WasmPackMeta> | null = null;
  private activeMeta: WasmPackMeta | null = null;
  private usingEmbeddedMpack = false;
  private readonly blobUrlCache = new Map<string, string>();
  private nextRequestId = 1;
  private readonly pending = new Map<number, PendingCall>();

  private ensureWorker(): Promise<WasmPackMeta> {
    if (this.readyPromise) return this.readyPromise;
    const worker = new Worker(new URL('./wasm.worker.ts', import.meta.url), {
      type: 'module',
    });
    worker.addEventListener('message', (event: MessageEvent<WorkerResponse>) => {
      const msg = event.data;
      const call = this.pending.get(msg.id);
      if (!call) return;
      this.pending.delete(msg.id);
      if (msg.ok) {
        call.resolve(msg.value);
      } else {
        call.reject(
          new EngineClientError(msg.error.kind, msg.error.reason, undefined, msg.error.details),
        );
      }
    });
    worker.addEventListener('error', (event) => {
      const err = new EngineClientError(
        'failed',
        event.message || 'WASM battle engine worker crashed',
      );
      for (const call of this.pending.values()) {
        call.reject(err);
      }
      this.pending.clear();
      this.worker = null;
      this.readyPromise = null;
    });
    this.worker = worker;

    const wasmJsUrl = new URL('./wasm/mechbench_wasm.js', window.location.href).href;
    const wasmBinaryUrl = new URL('./wasm/mechbench_wasm_bg.wasm', window.location.href).href;
    const packBaseUrl = new URL('./pack/', window.location.href).href;
    this.readyPromise = this.callWorker<WasmPackMeta>({
      type: 'init',
      wasmJsUrl,
      wasmBinaryUrl,
      packBaseUrl,
    }).then((meta) => {
      this.activeMeta = meta;
      return meta;
    });
    return this.readyPromise;
  }

  private callWorker<T>(payload: Record<string, unknown>, transfer?: Transferable[]): Promise<T> {
    const worker = this.worker;
    if (!worker) {
      return Promise.reject(new EngineClientError('failed', 'WASM worker is unavailable'));
    }
    const id = this.nextRequestId++;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, {
        resolve: (value) => resolve(value as T),
        reject,
      });
      if (transfer && transfer.length > 0) {
        worker.postMessage({ id, ...payload }, transfer);
      } else {
        worker.postMessage({ id, ...payload });
      }
    });
  }

  private async request<T>(
    payload: Record<string, unknown>,
    transfer?: Transferable[],
  ): Promise<T> {
    await this.ensureWorker();
    return this.callWorker<T>(payload, transfer);
  }

  async getCapabilities(): Promise<HostCapabilities> {
    const meta = this.activeMeta ?? (await this.ensureWorker());
    return {
      mode: 'wasm',
      game_build: meta.game_build,
      pack_id: meta.pack_id,
      pack_version: meta.pack_version,
      fingerprint: meta.fingerprint,
      behavior_machines: meta.behavior_machines,
      has_pack_assets: meta.has_pack_assets,
      local_library: true,
    };
  }

  async loadMpackBytes(
    baseBytes: Uint8Array,
    overlayBytes?: Uint8Array[],
  ): Promise<HostCapabilities> {
    await this.ensureWorker();
    const baseCopy = new Uint8Array(baseBytes);
    const overlayBundle = packOverlayBundle(overlayBytes);
    const transfer: Transferable[] = [baseCopy.buffer];
    if (overlayBundle) transfer.push(overlayBundle.buffer);
    const meta = await this.callWorker<WasmPackMeta>(
      {
        type: 'loadMpack',
        baseBytes: baseCopy,
        overlayBundle,
      },
      transfer,
    );
    this.activeMeta = meta;
    this.usingEmbeddedMpack = true;
    for (const url of this.blobUrlCache.values()) {
      URL.revokeObjectURL(url);
    }
    this.blobUrlCache.clear();
    return this.getCapabilities();
  }

  getCatalog(): Promise<CatalogJson> {
    return this.request<CatalogJson>({ type: 'getCatalog' });
  }

  getAssets(): Promise<ModPackAssetsJson | null> {
    return this.request<ModPackAssetsJson | null>({ type: 'getAssets' });
  }

  async resolveAssetUrl(ref: AssetRefJson): Promise<string | null> {
    const clean = ref.path.replace(/^\/+/, '');
    if (!clean) return null;
    if (this.usingEmbeddedMpack) {
      const cacheKey = `${ref.pack_id}:${clean}`;
      const cached = this.blobUrlCache.get(cacheKey);
      if (cached) return cached;
      try {
        const buffer = await this.request<ArrayBuffer>({
          type: 'readPackAsset',
          packId: ref.pack_id,
          relPath: clean,
        });
        const blob = new Blob([buffer], { type: mimeForAssetPath(clean) });
        const url = URL.createObjectURL(blob);
        this.blobUrlCache.set(cacheKey, url);
        return url;
      } catch {
        return null;
      }
    }
    return new URL(`./pack/${clean}`, window.location.href).href;
  }

  listLibrary(query?: string, limit = 200): Promise<LibraryEntry[]> {
    return searchReplayRepo(query ?? '', limit);
  }

  listSessions(): Promise<SessionSummary[]> {
    return this.request<SessionSummary[]>({ type: 'listSessions' });
  }

  openDocumentBytes(name: string, bytes: Uint8Array, seed?: number): Promise<SessionSummary> {
    // Copy so callers retain ownership of `bytes` while transferring zero-copy to the Worker.
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    return this.request<SessionSummary>(
      { type: 'openBytes', name, bytes: copy, seed },
      [copy.buffer],
    );
  }

  async openLibraryPath(entryId: string, seed?: number): Promise<SessionSummary> {
    const { name, bytes } = await fetchReplayRepoBytes(entryId);
    return this.request<SessionSummary>(
      { type: 'openBytes', name, bytes, seed },
      [bytes.buffer],
    );
  }

  getSession(sessionId: string): Promise<SessionSummary> {
    return this.request<SessionSummary>({ type: 'getSession', sessionId });
  }

  closeSession(sessionId: string): Promise<void> {
    return this.request<void>({ type: 'closeSession', sessionId });
  }

  async getRoundTimeline(sessionId: string, roundIndex: number): Promise<RoundTimelinePayload> {
    const buffer = await this.request<ArrayBuffer>({
      type: 'getRoundTimeline',
      sessionId,
      roundIndex,
      full: false,
    });
    return JSON.parse(utf8Decoder.decode(buffer)) as RoundTimelinePayload;
  }
}
