---
name: upgrade-version
description: End-to-end workflow for upgrading mechcore to a new Mechabellum game version while keeping backward compatibility across embedded catalogs. Use when updating GAME_VERSION to a newly released game build.
---

# Upgrading to a New Game Version

Follow `AGENTS.md`, `catalogs/README.md`, `docs/README.md`, and `tests/README.md`. Never write five-part game version strings anywhere outside `GAME_VERSION` and `catalogs/<build>.json`.

## Stage 0 — Decompile and Audit Changes

1. On the machine with the updated game installed, run `decompile` (`uv run --with pyyaml python3 scripts/decomp/decompile.py`).
2. Compare declarations and config tables against `<old-build>`:
   ```bash
   uv run --with pyyaml python3 scripts/decomp/decomp-diff.py <old-build> <new-build>
   uv run --with pyyaml python3 scripts/decomp/decomp-diff.py <old-build> <new-build> --config
   ```
   Ignore `limitedScene` rows `8` and `9` (Interstellar Expedition).
3. Find rules documentation whose build anchors moved:
   ```bash
   python3 scripts/decomp/rules-anchors.py --since <old-build>
   ```

## Stage 1 — Catalog PR (Before Changing `GAME_VERSION`)

Split catalog extraction and schema adaptation into its own PR so multi-build embedding lands first without breaking existing tests or historical builds:

1. Update `scripts/extract/` extractors and `crates/document` / `crates/simulation` catalog structs if new standard-1v1 tables, entity kinds, or semantic fields appeared (preserve parsing of already-embedded catalogs under `catalogs/*.json`).
2. Generate and verify the new catalog without changing `GAME_VERSION`:
   ```bash
   uv run --with pyyaml python3 scripts/extract/build-catalog.py --build <new-build>
   uv run --with pyyaml python3 scripts/extract/build-catalog.py --build <new-build> --check
   ```
3. Run workspace format, Clippy, tests, and `scripts/check/check-docs.py`, then merge the catalog PR before starting Stage 2.

## Stage 2 — Game Version Switch, Mechanics, Assets, and Fixtures

1. Set `GAME_VERSION` to `<new-build>` (single version pin).
2. Implement non-numeric combat, equipment, layout, or economy mechanics changes by mirroring the build (`ISkillOwner`, `IAttacker`). Distinguish build behaviors through catalog fields whenever possible rather than branching on build version strings.
3. Update `docs/rules/` for every moved anchor surfaced in Stage 0, verify `python3 scripts/decomp/rules-anchors.py`, and regenerate name tables (`docs/rules/` and `docs/terminology/`):
   ```bash
   python3 scripts/extract/name-tables.py
   ```
4. Refresh Player HUD assets and check vectors/snapshots:
   ```bash
   uv run --with UnityPy==1.25.3 --with pillow --with pyyaml python3 scripts/player/unit-panels.py
   uv run --with UnityPy==1.25.3 --with pillow --with pyyaml python3 scripts/player/arsenal.py
   uv run --with pyyaml python3 scripts/player/officers.py
   uv run --with UnityPy==1.25.3 --with pillow --with pyyaml python3 scripts/player/tower-cards.py
   node scripts/player/export-models.mjs --check
   node --test crates/player/tests/snapshot.test.mjs
   ```
   (Run `model-views.py`, `pose-timing.py`, `shot-effects.py`, `skill-icons.py`, or `hud-font.py` if new deployable units, VFX, or HUD font artwork were added.)
5. Migrate and re-record `tests/` against the live game (`--level 0`):
   - Update any renamed entity slugs in `tests/` first.
   - Build release CLI + Adapter (`CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_PROFILE_RELEASE_LTO=false cargo build --release -p mechcore && cargo build --release -p mechcore-adapter`) and collect failing fixtures via `scripts/check/check-scripts.sh`.
   - Record each affected fixture with the live game (`mechcore convert --to mcfr --backend game --level 0`), compare game vs simulator via `mechcore diff`, resolve every `SIM_DIFF` in simulator code, then update outcomes/ticks (`source: game` hashes come only from the running game).
   - Check any failing `asserts:` blocks: fix underlying causes or explicitly confirm with the user if cross-version-fragile asserts should be trimmed.
   - Record new `tests/<topic>/*.yaml` fixtures for newly introduced mechanics.
6. Final verification:
   - `cargo fmt --all -- --check` and `git diff --check`
   - `cargo clippy --workspace --exclude mechcore-adapter --all-targets -- -D warnings`
   - `cargo clippy -p mechcore-adapter -p mechcore --all-targets -- -D warnings`
   - `cargo test --workspace --exclude mechcore-adapter`
   - `cargo test -p mechcore-adapter && cargo test -p mechcore --bin mechcore acquire::`
   - `python3 scripts/check/check-docs.py && python3 scripts/check/check-fixture-readers.py`
   - `scripts/check/check-scripts.sh` (all fixtures pass)
   - Backward compatibility spot-check: sync `work/replay/` with `python3 scripts/corpus/replay.py sync` and verify prior-version match documents (`mechcore format` and `mechcore verify`) still succeed.
