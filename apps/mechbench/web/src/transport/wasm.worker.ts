/// <reference lib="webworker" />

interface WasmEngineInstance {
  gameBuild(): string;
  packInfoJson(): string;
  getCatalogJson(): string;
  loadAssetsJson(manifestDirRel: string, manifestJson: string, i18nFilesJson: string): string;
  getAssetsJson(): string;
  readPackAsset(packId: string, relPath: string): Uint8Array;
  listSessionsJson(): string;
  openBytesJson(name: string, bytes: Uint8Array, seed: number | undefined): string;
  getSessionJson(sessionId: string): string;
  closeSession(sessionId: string): boolean;
  getRoundTimelineBytes(sessionId: string, index: number, full: boolean): Uint8Array;
}

interface WasmBindingsModule {
  default: (init?: { module_or_path?: string | URL | RequestInfo | BufferSource | WebAssembly.Module }) => Promise<unknown>;
  MechbenchWasmEngine: {
    fromPackJson(
      manifestJson: string | undefined,
      catalogJson: string,
      aliasesJson: string | undefined,
      behaviorsJson?: string | undefined,
    ): WasmEngineInstance;
    fromPackBytes(
      baseBytes: Uint8Array,
      overlayBundle: Uint8Array | undefined,
    ): WasmEngineInstance;
  };
}

interface PackInfoPayload {
  id: string;
  version: string;
  compat_build: string;
  fingerprint: string;
  behavior_machines?: string[];
}

type WorkerRequest =
  | { id: number; type: 'init'; wasmJsUrl: string; wasmBinaryUrl: string; packBaseUrl: string }
  | { id: number; type: 'loadMpack'; baseBytes: Uint8Array; overlayBundle?: Uint8Array }
  | { id: number; type: 'getCatalog' }
  | { id: number; type: 'getAssets' }
  | { id: number; type: 'readPackAsset'; packId: string; relPath: string }
  | { id: number; type: 'listSessions' }
  | { id: number; type: 'openBytes'; name: string; bytes: Uint8Array; seed?: number }
  | { id: number; type: 'getSession'; sessionId: string }
  | { id: number; type: 'closeSession'; sessionId: string }
  | { id: number; type: 'getRoundTimeline'; sessionId: string; roundIndex: number; full?: boolean };

interface StructuredError {
  kind: string;
  reason: string;
  details?: unknown;
}

type WorkerResponse =
  | { id: number; ok: true; value: unknown }
  | { id: number; ok: false; error: StructuredError };

let wasmModule: WasmBindingsModule | null = null;
let engine: WasmEngineInstance | null = null;
let initPromise: Promise<WasmEngineInstance> | null = null;
let packAssetsBase = '';
let packAssetsManifestRel: string | null = null;
let assetsPromise: Promise<unknown> | null = null;
let embeddedMpackAssets = false;

function parseWasmError(err: unknown): StructuredError {
  const raw = typeof err === 'string' ? err : err instanceof Error ? err.message : String(err);
  try {
    const parsed = JSON.parse(raw) as Partial<StructuredError>;
    if (typeof parsed.kind === 'string' && typeof parsed.reason === 'string') {
      return { kind: parsed.kind, reason: parsed.reason, details: parsed.details };
    }
  } catch {
    // Fall back to plain message
  }
  return { kind: 'failed', reason: raw };
}

async function fetchOptionalText(url: string): Promise<string | undefined> {
  const res = await fetch(url);
  if (res.status === 404) return undefined;
  if (!res.ok) {
    throw new Error(`HTTP ${res.status} fetching ${url}`);
  }
  return res.text();
}

async function initEngine(
  wasmJsUrl: string,
  wasmBinaryUrl: string,
  packBaseUrl: string,
): Promise<WasmEngineInstance> {
  if (engine) return engine;
  if (!initPromise) {
    initPromise = (async () => {
      const mod = (await import(/* @vite-ignore */ wasmJsUrl)) as WasmBindingsModule;
      await mod.default({ module_or_path: wasmBinaryUrl });
      wasmModule = mod;
      const base = packBaseUrl.endsWith('/') ? packBaseUrl : `${packBaseUrl}/`;
      const [manifestJson, catalogRes, aliasesJson, behaviorsJson] = await Promise.all([
        fetchOptionalText(`${base}pack.json`),
        fetch(`${base}catalog.json`),
        fetchOptionalText(`${base}aliases.json`),
        fetchOptionalText(`${base}behaviors.json`),
      ]);
      if (!catalogRes.ok) {
        throw new Error(`HTTP ${catalogRes.status} fetching ${base}catalog.json`);
      }
      const catalogJson = await catalogRes.text();
      const instance = mod.MechbenchWasmEngine.fromPackJson(
        manifestJson,
        catalogJson,
        aliasesJson,
        behaviorsJson,
      );

      let assetsManifestRel: string | null = null;
      if (manifestJson) {
        try {
          const parsedManifest = JSON.parse(manifestJson) as { assets_manifest?: unknown };
          if (typeof parsedManifest.assets_manifest === 'string' && parsedManifest.assets_manifest.trim()) {
            assetsManifestRel = parsedManifest.assets_manifest.trim();
          }
        } catch {
          // Handled by Rust pack validation above
        }
      }
      packAssetsBase = base;
      packAssetsManifestRel = assetsManifestRel;
      assetsPromise = null;
      engine = instance;
      return instance;
    })();
  }
  return initPromise;
}

async function loadOptionalAssets(inst: WasmEngineInstance): Promise<unknown> {
  if (embeddedMpackAssets) {
    const raw = inst.getAssetsJson();
    return raw && raw !== 'null' ? JSON.parse(raw) : null;
  }
  if (!packAssetsManifestRel) return null;
  if (!assetsPromise) {
    const rel = packAssetsManifestRel;
    const base = packAssetsBase;
    assetsPromise = (async () => {
      const assetsManifestText = await fetchOptionalText(`${base}${rel}`);
      if (!assetsManifestText) {
        throw new Error(`declared assets_manifest ${JSON.stringify(rel)} not found`);
      }
      const slashIdx = rel.lastIndexOf('/');
      const manifestDirRel = slashIdx >= 0 ? rel.slice(0, slashIdx) : '';
      const parsedAssets = JSON.parse(assetsManifestText) as { i18n?: Record<string, string> };
      const i18nFiles: Record<string, string> = {};
      const dirPrefix = manifestDirRel ? `${manifestDirRel}/` : '';
      for (const [locale, relPath] of Object.entries(parsedAssets.i18n ?? {})) {
        const text = await fetchOptionalText(`${base}${dirPrefix}${relPath}`);
        if (text !== undefined) {
          i18nFiles[locale] = text;
        }
      }
      return JSON.parse(inst.loadAssetsJson(manifestDirRel, assetsManifestText, JSON.stringify(i18nFiles)));
    })().catch((err) => {
      assetsPromise = null;
      throw err;
    });
  }
  return assetsPromise;
}

function requireEngine(): WasmEngineInstance {
  if (!engine) {
    throw new Error('WASM engine has not been initialized');
  }
  return engine;
}

function packMetaFromEngine(inst: WasmEngineInstance, hasPackAssets: boolean) {
  const info = JSON.parse(inst.packInfoJson()) as PackInfoPayload;
  return {
    game_build: info.compat_build,
    pack_id: info.id,
    pack_version: info.version,
    fingerprint: info.fingerprint,
    behavior_machines: info.behavior_machines ?? [],
    has_pack_assets: hasPackAssets,
  };
}

self.addEventListener('message', async (event: MessageEvent<WorkerRequest>) => {
  const msg = event.data;
  try {
    if (msg.type === 'init') {
      const inst = await initEngine(msg.wasmJsUrl, msg.wasmBinaryUrl, msg.packBaseUrl);
      const response: WorkerResponse = {
        id: msg.id,
        ok: true,
        value: packMetaFromEngine(inst, Boolean(packAssetsManifestRel)),
      };
      self.postMessage(response);
      return;
    }

    if (msg.type === 'loadMpack') {
      if (!wasmModule) {
        throw new Error('WASM module has not been initialized');
      }
      const next = wasmModule.MechbenchWasmEngine.fromPackBytes(msg.baseBytes, msg.overlayBundle);
      engine = next;
      embeddedMpackAssets = true;
      packAssetsManifestRel = null;
      assetsPromise = null;
      const rawAssets = next.getAssetsJson();
      const hasAssets = Boolean(rawAssets && rawAssets !== 'null');
      const response: WorkerResponse = {
        id: msg.id,
        ok: true,
        value: packMetaFromEngine(next, hasAssets),
      };
      self.postMessage(response);
      return;
    }

    const inst = requireEngine();
    switch (msg.type) {
      case 'getCatalog': {
        const value = JSON.parse(inst.getCatalogJson());
        self.postMessage({ id: msg.id, ok: true, value } satisfies WorkerResponse);
        return;
      }
      case 'getAssets': {
        const value = await loadOptionalAssets(inst);
        self.postMessage({ id: msg.id, ok: true, value } satisfies WorkerResponse);
        return;
      }
      case 'readPackAsset': {
        const bytes = inst.readPackAsset(msg.packId, msg.relPath);
        const copy = new Uint8Array(bytes.byteLength);
        copy.set(bytes);
        const response: WorkerResponse = { id: msg.id, ok: true, value: copy.buffer };
        self.postMessage(response, [copy.buffer]);
        return;
      }
      case 'listSessions': {
        const value = JSON.parse(inst.listSessionsJson());
        self.postMessage({ id: msg.id, ok: true, value } satisfies WorkerResponse);
        return;
      }
      case 'openBytes': {
        const value = JSON.parse(inst.openBytesJson(msg.name, msg.bytes, msg.seed));
        self.postMessage({ id: msg.id, ok: true, value } satisfies WorkerResponse);
        return;
      }
      case 'getSession': {
        const value = JSON.parse(inst.getSessionJson(msg.sessionId));
        self.postMessage({ id: msg.id, ok: true, value } satisfies WorkerResponse);
        return;
      }
      case 'closeSession': {
        inst.closeSession(msg.sessionId);
        self.postMessage({ id: msg.id, ok: true, value: undefined } satisfies WorkerResponse);
        return;
      }
      case 'getRoundTimeline': {
        const bytes = inst.getRoundTimelineBytes(
          msg.sessionId,
          msg.roundIndex,
          Boolean(msg.full),
        );
        // Copy out of WASM linear memory into a standalone transferable buffer.
        const copy = new Uint8Array(bytes.byteLength);
        copy.set(bytes);
        const response: WorkerResponse = { id: msg.id, ok: true, value: copy.buffer };
        self.postMessage(response, [copy.buffer]);
        return;
      }
    }
  } catch (err) {
    const response: WorkerResponse = {
      id: msg.id,
      ok: false,
      error: parseWasmError(err),
    };
    self.postMessage(response);
  }
});
