# mechcore-mcfr

MCFR (MechCore Combat Fight Recording) archive codec, canonicalization,
BLAKE3 content hashing, Parquet archive I/O, and recording-to-outcome
extraction.

This crate builds on the canonical combat frame types and `FrameSink` contract
defined in [`mechcore-frame`](../frame/README.md) (re-exported for MCFR
consumers) and owns

- recording metadata, tick slices, in-memory/on-disk `Recording` views
  (`model`, `metadata`, `recording`),
- MCFR streaming consumers (`HashSink`, `MemorySink`, `McfrWriter`) and
  recording replay (`stream`, `writer`),
- deterministic canonicalization, fail-closed cross-member validation, and
  BLAKE3 per-tick / result hashing locked by
  [`hashed-content.txt`](hashed-content.txt) (`canonical`, `validation`),
- deterministic `FightOutcome` extraction from recordings (`outcome`), and
- optional STORE-only ZIP64 + ZSTD Parquet archive reading and atomic writing
  behind the opt-in `archive` Cargo feature (`parquet_storage`, `event_table`,
  `reader`, `writer`; disabled by default for lightweight / `wasm32` targets).

[mcfr.md](../../docs/spec/mcfr/mcfr.md) holds the container, schema, hashing,
and admission contract, and [stream.md](../../docs/spec/mcfr/stream.md) holds
the streaming `FrameStream` / `FrameSink` producer-consumer contract.

## Boundaries

- **Hash admission discipline**: every change to
  [`hashed-content.txt`](hashed-content.txt) must satisfy the admission rules in
  [mcfr.md](../../docs/spec/mcfr/mcfr.md#入哈希准入条件), and the pull request
  names which admission condition each changed line meets.
- **Testing**: keep canonical, hashing, validation, and `FrameSink` unit tests
  runnable without the `archive` feature, construct golden-hash snapshots with
  every field self-contained, and look up archive members by name rather than
  positional index.
- **No game-specific probes or embedded packs**: keep diagnostic probe
  schemas and sidecar storage, embedded commercial catalogs, and
  repository-level version pins outside this crate; unit tests rely only on
  inline synthetic fixtures.
- **No combat execution or query engine**: this crate stores, validates, hashes,
  and projects recordings; simulation lives in `mechcore-simulation` and SQL
  querying lives in `mechcore`.
