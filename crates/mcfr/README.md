# mechcore-mcfr

MCFR (MechCore Combat Fight Recording) archive codec, Parquet I/O and
settlement evidence collection.

This crate builds on the canonical combat frame types and `FrameSink` contract
defined in [`mechcore-frame`](../frame/README.md) (re-exported for MCFR
consumers) and owns

- recording metadata, tick slices, streaming archive writes and replay
  (`model`, `metadata`, `reader`, `stream`, `writer`),
- cross-member validation and verification of stored frame hashes using
  `mechcore-frame`. The schema tests check the frame fields and archive
  columns against [`hashed-content.txt`](hashed-content.txt),
- `settlement_evidence` for `McfrReader` (`evidence`). Compact reads need
  the opening and terminal snapshots. Expanded reads also collect per-entity
  statistics and first-seen shields from intervening ticks, and
- STORE-only ZIP64 + ZSTD Parquet archive reading and atomic writing
  (`parquet_storage`, `event_table`, `reader`, `writer`).

Archive support is unconditional. Hosts that only need canonical frames and
hashing can depend directly on `mechcore-frame`.

[mcfr.md](../../docs/spec/mcfr/mcfr.md) holds the container, schema, hashing,
and admission contract, and [stream.md](../../docs/spec/mcfr/stream.md) holds
the streaming `FrameStream` / `FrameSink` producer-consumer contract.

## Boundaries

- **Hash admission discipline**: every change to
  [`hashed-content.txt`](hashed-content.txt) must satisfy the admission rules in
  [mcfr.md](../../docs/spec/mcfr/mcfr.md#入哈希准入条件), and the pull request
  names which admission condition each changed line meets.
- **Testing**: construct golden-hash snapshots with
  every field self-contained, and look up archive members by name rather than
  positional index.
- **No game-specific probes or embedded packs**: keep diagnostic probe
  schemas and sidecar storage, embedded commercial catalogs, and
  repository-level version pins outside this crate; unit tests rely only on
  inline synthetic fixtures.
- **No combat execution or query engine**: this crate stores and validates
  recordings. The engine projects `SettlementEvidence` into `Fight` documents.
  Simulation lives in `mechcore-simulation` and SQL querying lives in `mechcore`.
