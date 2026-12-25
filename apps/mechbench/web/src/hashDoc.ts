export const MAX_HASH_DOC_BYTES = 64 * 1024 * 1024;
export const DEFAULT_HASH_DOC_NAME = 'shared.yaml';

export interface ParsedHashDoc {
  encodedDoc: string;
  name: string;
  seed?: number;
  round?: number;
  autoplay?: boolean;
  raw: boolean;
}

export interface DecodedHashDoc {
  name: string;
  bytes: Uint8Array;
  seed?: number;
  round?: number;
  autoplay?: boolean;
}

export type HashDocCodec = 'deflate-raw' | 'gzip' | 'raw';

const BASE64_STANDARD_RE = /^[A-Za-z0-9+/]*={0,2}$/;

function parseOptionalBool(raw: string | null, paramName: string): boolean | undefined {
  if (raw == null) return undefined;
  const normalized = raw.trim().toLowerCase();
  if (!normalized) return undefined;
  if (normalized === '1' || normalized === 'true' || normalized === 'yes') return true;
  if (normalized === '0' || normalized === 'false' || normalized === 'no') return false;
  throw new Error(`Invalid #${paramName} value ${JSON.stringify(raw)} (expected 0, 1, true, or false)`);
}

function parseOptionalInt(
  raw: string | null,
  paramName: string,
  min: number,
  max: number,
): number | undefined {
  if (raw == null) return undefined;
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  if (!/^-?\d+$/.test(trimmed)) {
    throw new Error(`Invalid #${paramName} value ${JSON.stringify(raw)} (expected integer)`);
  }
  const value = Number(trimmed);
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    throw new Error(`#${paramName} value ${trimmed} is out of range [${min}, ${max}]`);
  }
  return value;
}

/**
 * Parses `#doc=<base64url>&name=...&seed=...&round=...&autoplay=...&raw=...`
 * from a URL hash string. Returns `null` when no `doc` parameter is present.
 */
export function parseHashDoc(hash: string): ParsedHashDoc | null {
  const trimmed = hash.startsWith('#') ? hash.slice(1) : hash;
  if (!trimmed) return null;
  const params = new URLSearchParams(trimmed);
  const rawDoc = params.get('doc');
  if (rawDoc == null) return null;
  const encodedDoc = rawDoc.trim();
  if (!encodedDoc) {
    throw new Error('#doc parameter must not be empty');
  }
  const name = params.get('name')?.trim() || DEFAULT_HASH_DOC_NAME;
  const seed = parseOptionalInt(params.get('seed'), 'seed', -2147483648, 2147483647);
  const round = parseOptionalInt(params.get('round'), 'round', 0, 10000);
  const autoplay = parseOptionalBool(params.get('autoplay'), 'autoplay');
  const raw = parseOptionalBool(params.get('raw'), 'raw') ?? false;
  return { encodedDoc, name, seed, round, autoplay, raw };
}

export function decodeBase64Url(input: string): Uint8Array {
  const cleaned = input.replace(/\s+/g, '').replace(/-/g, '+').replace(/_/g, '/');
  if (!cleaned) {
    throw new Error('Invalid #doc payload: empty base64url string');
  }
  const remainder = cleaned.length % 4;
  if (remainder === 1) {
    throw new Error('Invalid #doc payload: malformed base64url length');
  }
  const padded = remainder === 0 ? cleaned : `${cleaned}${'='.repeat(4 - remainder)}`;
  if (!BASE64_STANDARD_RE.test(padded)) {
    throw new Error('Invalid #doc payload: illegal base64url character');
  }
  const binary = atob(padded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export function encodeBase64Url(bytes: Uint8Array): string {
  const chunkSize = 0x8000;
  let binary = '';
  for (let offset = 0; offset < bytes.length; offset += chunkSize) {
    const slice = bytes.subarray(offset, offset + chunkSize);
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

async function readStreamWithLimit(
  stream: ReadableStream<Uint8Array>,
  maxBytes: number,
): Promise<Uint8Array> {
  const reader = stream.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value || value.byteLength === 0) continue;
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel();
        throw new Error(`Decoded #doc payload exceeds ${maxBytes} bytes limit`);
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

async function decompressBytes(
  bytes: Uint8Array,
  format: 'gzip' | 'deflate-raw',
  maxBytes: number,
): Promise<Uint8Array> {
  if (typeof DecompressionStream === 'undefined') {
    throw new Error(`Browser does not support DecompressionStream(${format})`);
  }
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const decompressed = new Blob([copy]).stream().pipeThrough(new DecompressionStream(format));
  return readStreamWithLimit(decompressed, maxBytes);
}

async function compressBytes(
  bytes: Uint8Array,
  format: 'gzip' | 'deflate-raw',
): Promise<Uint8Array> {
  if (typeof CompressionStream === 'undefined') {
    throw new Error(`Browser does not support CompressionStream(${format})`);
  }
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const compressed = new Blob([copy]).stream().pipeThrough(new CompressionStream(format));
  return readStreamWithLimit(compressed, MAX_HASH_DOC_BYTES);
}

function isGzipMagic(bytes: Uint8Array): boolean {
  return bytes.length >= 2 && bytes[0] === 0x1f && bytes[1] === 0x8b;
}

function looksLikeUtf8Text(bytes: Uint8Array): boolean {
  try {
    const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
    for (let i = 0; i < text.length; i++) {
      const code = text.charCodeAt(i);
      if (code < 0x20 && code !== 0x09 && code !== 0x0a && code !== 0x0d) {
        return false;
      }
    }
    return text.trim().length > 0;
  } catch {
    return false;
  }
}

/**
 * Decodes and decompresses a parsed `#doc=` payload.
 *
 * Format detection order:
 * 1. `raw=1` -> return base64url-decoded bytes directly.
 * 2. gzip magic (`1f 8b`) -> `DecompressionStream('gzip')`.
 * 3. otherwise -> `DecompressionStream('deflate-raw')`, falling back to plain
 *    UTF-8 text bytes if raw deflate fails and the decoded payload is valid text.
 */
export async function decodeHashDoc(
  parsed: ParsedHashDoc,
  maxBytes = MAX_HASH_DOC_BYTES,
): Promise<DecodedHashDoc> {
  const payload = decodeBase64Url(parsed.encodedDoc);
  if (payload.byteLength > maxBytes) {
    throw new Error(`#doc payload exceeds ${maxBytes} bytes limit`);
  }

  let bytes: Uint8Array;
  if (parsed.raw) {
    bytes = payload;
  } else if (isGzipMagic(payload)) {
    bytes = await decompressBytes(payload, 'gzip', maxBytes);
  } else {
    try {
      bytes = await decompressBytes(payload, 'deflate-raw', maxBytes);
    } catch (deflateErr) {
      if (looksLikeUtf8Text(payload)) {
        bytes = payload;
      } else {
        const msg = deflateErr instanceof Error ? deflateErr.message : String(deflateErr);
        throw new Error(`Failed to decompress #doc payload: ${msg}`);
      }
    }
  }

  return {
    name: parsed.name,
    bytes,
    seed: parsed.seed,
    round: parsed.round,
    autoplay: parsed.autoplay,
  };
}

export async function buildHashDocFragment(
  bytes: Uint8Array,
  options: {
    name?: string;
    seed?: number;
    round?: number;
    autoplay?: boolean;
    codec?: HashDocCodec;
  } = {},
): Promise<string> {
  const codec = options.codec ?? 'deflate-raw';
  const encodedBytes =
    codec === 'raw' ? bytes : await compressBytes(bytes, codec);
  const params = new URLSearchParams();
  params.set('doc', encodeBase64Url(encodedBytes));
  if (options.name) params.set('name', options.name);
  if (options.seed != null) params.set('seed', String(options.seed));
  if (options.round != null) params.set('round', String(options.round));
  if (options.autoplay != null) params.set('autoplay', options.autoplay ? '1' : '0');
  if (codec === 'raw') params.set('raw', '1');
  return `#${params.toString()}`;
}
