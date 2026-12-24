# mechcore-mcfr

Shared MCFR (MechCore Combat Fight Recording) data model, canonicalization,
BLAKE3 content hashing, Parquet archive I/O, and recording-to-outcome
extraction.

This crate owns

- the tick-indexed world snapshot, transition event, identity manifest,
  metadata, and settlement data model (`model`, `identities`, `metadata`,
  `numbering`, `recording`),
- the `FrameStream` / `FrameSink` streaming interface, header and identity-delta
  validation, zero-history hashing, fan-out teeing, and recording replay
  (`stream`),
- deterministic canonicalization, fail-closed semantic validation, and BLAKE3
  per-tick / result hashing locked by [`hashed-content.txt`](hashed-content.txt)
  (`canonical`, `validation`),
- streaming settlement evidence and deterministic `FightOutcome` extraction
  from recordings (`evidence`, `outcome`),
- generic, hash-excluded diagnostic instrument channel primitives
  (`instrument`), and
- optional STORE-only ZIP64 + ZSTD Parquet archive reading and atomic writing
  behind the default `archive` Cargo feature (`parquet_storage`, `event_table`,
  `reader`, `writer`; disabled on lightweight / `wasm32` targets).

[mcfr.md](../../docs/spec/mcfr/mcfr.md) holds the container, schema, hashing,
and admission contract, and [stream.md](../../docs/spec/mcfr/stream.md) holds
the streaming `FrameStream` / `FrameSink` producer-consumer contract.

## Boundaries

- **Hash admission discipline**: every change to
  [`hashed-content.txt`](hashed-content.txt) must satisfy the admission rules in
  [mcfr.md](../../docs/spec/mcfr/mcfr.md#入哈希准入条件).
- **No game-specific probes or embedded packs**: keep reverse-engineering
  instrument schemas, embedded commercial catalogs, and repository-level version
  pins outside this crate; unit tests rely only on synthetic fixtures or the
  reference pack.
- **No combat execution or query engine**: this crate stores, validates, hashes,
  and projects recordings; simulation lives in `mechcore-simulation` and SQL
  querying lives in `mechcore`.
