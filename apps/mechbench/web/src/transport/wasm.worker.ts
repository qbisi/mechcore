/// <reference lib="webworker" />

interface WasmEngineInstance {
  gameBuild(): string;
  getCatalogJson(): string;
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
    ): WasmEngineInstance;
  };
}

type WorkerRequest =
  | { id: number; type: 'init'; wasmJsUrl: string; wasmBinaryUrl: string; packBaseUrl: string }
  | { id: number; type: 'getCatalog' }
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

let engine: WasmEngineInstance | null = null;
let initPromise: Promise<WasmEngineInstance> | null = null;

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
      const base = packBaseUrl.endsWith('/') ? packBaseUrl : `${packBaseUrl}/`;
      const [manifestJson, catalogRes, aliasesJson] = await Promise.all([
        fetchOptionalText(`${base}pack.json`),
        fetch(`${base}catalog.json`),
        fetchOptionalText(`${base}aliases.json`),
      ]);
      if (!catalogRes.ok) {
        throw new Error(`HTTP ${catalogRes.status} fetching ${base}catalog.json`);
      }
      const catalogJson = await catalogRes.text();
      const instance = mod.MechbenchWasmEngine.fromPackJson(manifestJson, catalogJson, aliasesJson);
      engine = instance;
      return instance;
    })();
  }
  return initPromise;
}

function requireEngine(): WasmEngineInstance {
  if (!engine) {
    throw new Error('WASM engine has not been initialized');
  }
  return engine;
}

self.addEventListener('message', async (event: MessageEvent<WorkerRequest>) => {
  const msg = event.data;
  try {
    if (msg.type === 'init') {
      const inst = await initEngine(msg.wasmJsUrl, msg.wasmBinaryUrl, msg.packBaseUrl);
      const response: WorkerResponse = {
        id: msg.id,
        ok: true,
        value: { game_build: inst.gameBuild() },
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
