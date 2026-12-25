import assert from 'node:assert/strict';
import test from 'node:test';
import { deflateRawSync, gzipSync } from 'node:zlib';

import {
  buildHashDocFragment,
  decodeBase64Url,
  decodeHashDoc,
  encodeBase64Url,
  parseHashDoc,
} from '../src/hashDoc.ts';

const SAMPLE_YAML = `schema: mechcore.layout
round: 1
units:
  - side: blue
    kind: fang
    x: 0
    z: -4000
`;

test('parseHashDoc returns null when hash has no doc parameter', () => {
  assert.equal(parseHashDoc(''), null);
  assert.equal(parseHashDoc('#'), null);
  assert.equal(parseHashDoc('#foo=bar'), null);
});

test('decodeHashDoc round-trips deflate-raw, gzip, raw, and plain UTF-8 fallback', async () => {
  const utf8Bytes = new TextEncoder().encode(SAMPLE_YAML);

  // 1. deflate-raw (Node zlib -> browser DecompressionStream)
  const deflateHash = `#doc=${encodeBase64Url(deflateRawSync(utf8Bytes))}&name=debug.yaml&seed=-42&round=2&autoplay=1`;
  const parsedDeflate = parseHashDoc(deflateHash);
  assert.ok(parsedDeflate);
  const decodedDeflate = await decodeHashDoc(parsedDeflate);
  assert.equal(decodedDeflate.name, 'debug.yaml');
  assert.equal(decodedDeflate.seed, -42);
  assert.equal(decodedDeflate.round, 2);
  assert.equal(decodedDeflate.autoplay, true);
  assert.equal(new TextDecoder().decode(decodedDeflate.bytes), SAMPLE_YAML);

  // 2. gzip auto-detection via 1f 8b magic header
  const gzipHash = `#doc=${encodeBase64Url(gzipSync(utf8Bytes))}&name=match.yaml&autoplay=0`;
  const parsedGzip = parseHashDoc(gzipHash);
  assert.ok(parsedGzip);
  const decodedGzip = await decodeHashDoc(parsedGzip);
  assert.equal(decodedGzip.name, 'match.yaml');
  assert.equal(decodedGzip.autoplay, false);
  assert.equal(new TextDecoder().decode(decodedGzip.bytes), SAMPLE_YAML);

  // 3. explicit raw=1 with arbitrary binary bytes (e.g. .grbr)
  const binary = new Uint8Array([0x00, 0x01, 0x02, 0xff, 0xfe, 0x7f]);
  const rawHash = `#doc=${encodeBase64Url(binary)}&name=clip.grbr&raw=1`;
  const parsedRaw = parseHashDoc(rawHash);
  assert.ok(parsedRaw);
  const decodedRaw = await decodeHashDoc(parsedRaw);
  assert.equal(decodedRaw.name, 'clip.grbr');
  assert.deepEqual(decodedRaw.bytes, binary);

  // 4. uncompressed UTF-8 YAML without raw=1 falls back cleanly
  const plainHash = `#doc=${encodeBase64Url(utf8Bytes)}`;
  const parsedPlain = parseHashDoc(plainHash);
  assert.ok(parsedPlain);
  const decodedPlain = await decodeHashDoc(parsedPlain);
  assert.equal(decodedPlain.name, 'shared.yaml');
  assert.equal(new TextDecoder().decode(decodedPlain.bytes), SAMPLE_YAML);
});

test('buildHashDocFragment produces hashes accepted by parseHashDoc + decodeHashDoc', async () => {
  const bytes = new TextEncoder().encode(SAMPLE_YAML);
  for (const codec of ['deflate-raw', 'gzip', 'raw']) {
    const hash = await buildHashDocFragment(bytes, {
      name: `fight-${codec}.yaml`,
      seed: 7,
      round: 1,
      autoplay: true,
      codec,
    });
    const parsed = parseHashDoc(hash);
    assert.ok(parsed);
    const decoded = await decodeHashDoc(parsed);
    assert.equal(decoded.name, `fight-${codec}.yaml`);
    assert.equal(decoded.seed, 7);
    assert.equal(decoded.round, 1);
    assert.equal(decoded.autoplay, true);
    assert.deepEqual(decoded.bytes, bytes);
  }
});

test('decodeBase64Url handles paddingless base64url and rejects invalid inputs', () => {
  assert.deepEqual(decodeBase64Url('Zg'), new Uint8Array([0x66]));
  assert.deepEqual(decodeBase64Url('Zm8'), new Uint8Array([0x66, 0x6f]));
  assert.deepEqual(decodeBase64Url('Zm9v'), new Uint8Array([0x66, 0x6f, 0x6f]));
  assert.deepEqual(decodeBase64Url('-__-'), new Uint8Array([0xfb, 0xff, 0xfe]));
  assert.throws(() => decodeBase64Url('a'), /malformed base64url length/);
  assert.throws(() => decodeBase64Url('ab$d'), /illegal base64url character/);
});

test('parseHashDoc and decodeHashDoc reject malformed parameters, corrupted binary, and oversized payloads', async () => {
  assert.throws(() => parseHashDoc('#doc='), /must not be empty/);
  assert.throws(() => parseHashDoc('#doc=Zm9v&seed=abc'), /Invalid #seed/);
  assert.throws(() => parseHashDoc('#doc=Zm9v&round=-1'), /out of range/);
  assert.throws(() => parseHashDoc('#doc=Zm9v&autoplay=maybe'), /Invalid #autoplay/);

  const corruptBinary = new Uint8Array([0x00, 0xfe, 0xff, 0x01, 0x02, 0x03]);
  const parsedCorrupt = parseHashDoc(`#doc=${encodeBase64Url(corruptBinary)}`);
  assert.ok(parsedCorrupt);
  await assert.rejects(() => decodeHashDoc(parsedCorrupt), /Failed to decompress/);

  const large = new TextEncoder().encode('x'.repeat(2048));
  const parsedLarge = parseHashDoc(`#doc=${encodeBase64Url(deflateRawSync(large))}`);
  assert.ok(parsedLarge);
  await assert.rejects(() => decodeHashDoc(parsedLarge, 512), /exceeds 512 bytes limit/);
});
