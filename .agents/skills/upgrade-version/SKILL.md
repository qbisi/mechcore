---
name: upgrade-version
description: End-to-end workflow for upgrading mechcore's single embedded GAME_VERSION catalog, updating historical aliases/retired cards, mechanics, assets, and pinned tests. Use when updating GAME_VERSION to a newly released game build.
---

# Upgrading to a New Game Version

Follow `AGENTS.md`, `catalogs/README.md`, `docs/README.md`, and `tests/README.md`. Never write five-part game version strings anywhere outside `GAME_VERSION` and `catalogs/meta.json`.

## Stage 0 — Decompile and Audit Changes

1. On the machine with the updated game installed, run `decompile` (`python3 mechcore-tools/scripts/decomp/decompile.py`).
2. Compare declarations and config tables against `<old-build>`:
   ```bash
   python3 mechcore-tools/scripts/decomp/decomp-diff.py <old-build> <new-build>
   python3 mechcore-tools/scripts/decomp/decomp-diff.py <old-build> <new-build> --config
   ```
   Ignore `limitedScene` rows `8` and `9` (Interstellar Expedition).
3. Find rules documentation whose build anchors moved:
   ```bash
   python3 mechcore-tools/scripts/decomp/rules-anchors.py --since <old-build>
   ```

## Stage 1 — Switch `GAME_VERSION`, Catalog Shards, and Compatibility Manifests

1. Record any renamed entity slugs (same native ID, new snake_case name) into `catalogs/aliases.json` and any reinforcement cards removed from the active 1v1 pool whose mechanics remain valid into `catalogs/retired.json`.
2. Set `GAME_VERSION` to `<new-build>` (single version pin).
3. Update `mechcore-tools/scripts/extract/` extractors and `crates/document` / `crates/simulation` catalog structs if new standard-1v1 tables, entity kinds, or semantic fields appeared.
4. Regenerate and verify the 8 catalog shards under `catalogs/`:
   ```bash
   python3 mechcore-tools/scripts/extract/build-catalog.py
   python3 mechcore-tools/scripts/extract/build-catalog.py --check
   ```

## Stage 2 — Mechanics, Docs, Assets, and Fixtures

1. Implement non-numeric combat, equipment, layout, or economy mechanics changes by mirroring the build (`ISkillOwner`, `IAttacker`).
2. Update `docs/rules/` for every moved anchor surfaced in Stage 0, verify `python3 mechcore-tools/scripts/decomp/rules-anchors.py`, and regenerate name tables (`docs/rules/` and `docs/terminology/`):
   ```bash
   python3 mechcore-tools/scripts/extract/name-tables.py
   ```
3. Refresh Player HUD assets and check vectors/tests:
   ```bash
   uv run --with UnityPy==1.25.3 --with pillow python3 mechcore-tools/scripts/player/hud-assets.py
   node --test apps/mechbench/web/tests/*.test.mjs
   ```
   (Run `model-views.py`, `pose-timing.py`, `shot-effects.py`, `skill-icons.py`, or `hud-font.py` if new deployable units, VFX, or HUD font artwork were added.)
4. Migrate and re-record `tests/` against the live game (`--level 0`):
   - Update any renamed entity slugs in `tests/` first (or run `mechcore upgrade` as a preview before re-recording with the live game).
   - Build release `mechcore` and `mechcore-tools` + Adapter (`CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_PROFILE_RELEASE_LTO=false cargo build --release -p mechcore && cargo build --manifest-path mechcore-tools/Cargo.toml --release`) and collect failing fixtures via `scripts/check/check-scripts.sh`.
   - Re-record failing fixtures and review `review.json` (`--accept <digest>` when reviewed):
     ```bash
     python3 mechcore-tools/scripts/record-fights.py --update \
       --from-failures work/check/fixtures/<run-id>/failures.jsonl
     ```
     Any `SIM_DIFF` preserves `.game.mcfr` / `.sim.mcfr` under `--out` for `mechcore diff`; resolve real simulator divergences before re-running.
   - Record new `tests/<topic>/*.yaml` fixtures for newly introduced mechanics.
5. Final verification:
   - `cargo fmt --all -- --check` and `cargo fmt --manifest-path mechcore-tools/Cargo.toml --all -- --check` and `git diff --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo clippy --manifest-path mechcore-tools/Cargo.toml --workspace --all-targets -- -D warnings`
   - `cargo test --workspace`
   - `cargo test --manifest-path mechcore-tools/Cargo.toml --workspace`
   - `node --test apps/mechbench/web/tests/*.test.mjs`
   - `python3 scripts/check/check-docs.py && python3 scripts/check/check-fixture-readers.py`
   - `scripts/check/check-scripts.sh` (all fixtures pass)
   - Smoke-test historical match upgrade: sync `work/replay/` (`python3 mechcore-tools/scripts/corpus/replay.py sync`) and verify `mechcore upgrade` on prior-version match documents.
