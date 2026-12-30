# `mechcore-frame`

Zero-internal-dependency leaf crate defining the canonical per-tick combat
frame contract shared by `mechcore-simulation` (producer), `mechcore-mcfr`
(world-recording archive/hash codec), and `mechcore-engine::timeline`
(frontend playback projector).

## Layers

1. **Canonical World Frame (root modules)**:
   - `TickFrame` (`tick`, `state: WorldSnapshot`, `events: TransitionEvents`),
     `Identities`, `IdentityDelta`, `Settlement`, `DurableContext`,
     `FrameHeader`, `UnitNumbering`, `ExpandedEvidence`, `SettlementEvidence`.
   - `FrameSink` and `TeeSink`: single-consumption push streaming contract
     (`on_start` -> optional `on_identity_delta` -> `on_tick*` -> `on_finish` /
     `on_abort`) with strict canonical validation (`validate_tick_frame`,
     `validate_settlement_formations`, `IdentityDeltaTracker`).
   - Struct fields of all hashed world-frame types stay in byte order so
     canonical JSON serialization needs no runtime key sorting.
2. **Authoritative Execution Annotations (`annotations`)**:
   - `TickAnnotations`, `AnnotatedTick`, `AnnotatedFrameSink`, `IgnoreAnnotations`,
     and `AnnotatedTeeSink`: single-tick runtime facts decided by
     `mechcore-simulation` (`unit_skills`, `locomotion`, `behavior_states`,
     `sweeps`, `death_detonations`, `preemptions`) that sit outside the
     canonical world-recording hash (consumed by `timeline`, ignored by `mcfr`).

## Testing

Unit tests in this crate are Zero-Pack in-process tests verifying canonical
field byte ordering, tick validation, numbering, and `FrameSink` lifecycle
invariants without reading `packs/` or root `tests/`.
