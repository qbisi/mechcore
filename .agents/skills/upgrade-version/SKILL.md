---
name: upgrade-version
description: Prepare or perform a Mechabellum version upgrade in mechcore. Compare official Steam patch notes and installed builds, audit standard 1v1 changes, and align GAME_VERSION, catalogs, mechanics, assets and game-recorded fixtures.
---

# Upgrading to a New Game Version

Follow `AGENTS.md`, `packs/README.md`, `docs/README.md`, and `tests/README.md`. Never write five-part game version strings anywhere outside `GAME_VERSION`, `packs/mechabellum/pack.json`, and `packs/mechabellum/data/meta.json`.

See also the tool skills under `mechcore-tools/skills/`:
- [decomp](../../../mechcore-tools/skills/decomp/SKILL.md)
- [pack-build](../../../mechcore-tools/skills/pack-build/SKILL.md)
- [capture-and-align](../../../mechcore-tools/skills/capture-and-align/SKILL.md)
- [corpus](../../../mechcore-tools/skills/corpus/SKILL.md)

## Stage 0 — Establish the release and scope

For a notes-only request, report the findings here and stop. For an upgrade,
work on a branch. Save the old version from `GAME_VERSION` before editing.
Read the installed app's Info.plist and check the Steam manifest
`steamapps/appmanifest_669330.acf` for Mechabellum, channel and build ID.
A patch title cannot supply the full version suffix. A new Steam build ID
alone does not advance `GAME_VERSION`. Flag uncertain mappings and review
changed files before replacing a same-version dump.

1. Browse the [official Steam announcements](https://steamcommunity.com/app/669330/announcements/?l=english)
   and [Steam News](https://store.steampowered.com/news/app/669330).
   Read full posts from just after the old release through the target,
   including intervening hotfixes. Check publication dates and separate
   live from test-server changes. If needed, search those two domains by
   AppID and version. Report inaccessible posts or gaps in coverage.
2. Check balance, recruitment, starting lineups, economy, mechanics and fixes
   throughout each post. Separate standard 1v1 from other modes. Compare
   `?l=schinese` with English when details are missing or conflict. Report
   discrepancies without treating snippets or translations as confirmation.
3. Return titles, dates, channels and official permalinks (listing if necessary).
   Separate announced changes from inferred project impact. For each relevant
   change identify the catalog row, method, rule or fixture to inspect. Use
   announcements as leads. Verify against the build and recordings under
   `docs/README.md`, including changes absent from the notes.

## Stage 1 — Decompile and audit the installed build

1. On the machine with the updated game installed, run `mct decomp run`.
   Immediately verify Adapter IL2CPP reflection lookups against the new build's `dump.cs` before launching the game:
   ```bash
   uv run --project mechcore-tools mct decomp run
   uv run --project mechcore-tools mct decomp adapter-check --build <new-build>
   ```
2. Check both builds for `il2cppdumper/dump.cs`, config exports and zword metadata.
   If the older build lacks arm64 metadata, prepare it only from matching
   historical inputs. Never pair an old slice with the current game's
   metadata. Compare declarations and config tables against `<old-build>`:
   ```bash
   uv run --project mechcore-tools mct decomp diff <old-build> <new-build>
   uv run --project mechcore-tools mct decomp diff <old-build> <new-build> --config
   ```
   Ignore rows restricted exclusively to `limitedScene` values `8` and `9` (Interstellar Expedition).
3. Reconcile the diffs with the announcement checklist. Keep unexplained
   changes visible through final verification.

## Stage 2 — Switch the pin, catalogs and compatibility manifests

1. Record any renamed entity slugs (same native ID, new snake_case name) into `packs/mechabellum/compat/aliases.json` and any reinforcement cards removed from the active 1v1 pool whose mechanics remain valid into `packs/mechabellum/compat/retired.json`.
2. Set `GAME_VERSION` to `<new-build>` (single version pin).
3. Now run `uv run --project mechcore-tools mct decomp rules-anchors --since <old-build>`.
   Its target comes from `GAME_VERSION`. Reread moved anchors on the new build.
4. Update `mechcore-tools/python/mct/pack/` extractors and `crates/document` / `crates/simulation` catalog structs if new standard-1v1 tables, entity kinds, or semantic fields appeared.
5. Regenerate and verify the 8 catalog shards under `packs/mechabellum/data/`:
   ```bash
   uv run --project mechcore-tools mct pack catalog
   uv run --project mechcore-tools mct pack catalog --check
   ```

## Stage 3 — Mechanics, Docs, Assets, and Fixtures

1. Implement non-numeric combat, equipment, layout, or economy mechanics changes by mirroring the build (`ISkillOwner`, `IAttacker`).
2. Update `docs/rules/` for every moved anchor surfaced in Stage 2, verify `uv run --project mechcore-tools mct decomp rules-anchors`, and regenerate name tables in `docs/terminology/`:
   ```bash
   uv run --project mechcore-tools mct pack rules
   ```
3. Refresh Player HUD assets and check vectors/tests:
   ```bash
   uv run --project mechcore-tools --extra assets mct pack assets
   node --test apps/mechbench/web/tests/*.test.mjs
   ```
   (Run `mct pack model-views --dimensions write`, `mct pack sandworm-motion --write`, `mct pack skill-icons`, or `mct pack hud-font` if new deployable units, VFX, or HUD font artwork were added.)
4. Migrate and re-record `tests/` against the live game (`--level 0`):
   - Update any renamed entity slugs in `tests/` first (use `mechcore migrate` for layout probes, or `mechcore convert <fight.yaml> --to fight` to preview fights before re-recording with the live game).
   - Build `mechcore-tools` with `cargo build --manifest-path mechcore-tools/Cargo.toml --release`.
     During simulator iteration, build `mechcore` with the fast optimized profile
     (`cargo build --profile release-fast -p mechcore`) and pass
     `--mechcore target/release-fast/mechcore` (or `MECHCORE_BIN=target/release-fast/mechcore`)
     to avoid LTO link waits on every edit; rebuild full `cargo build --release`
     before final verification.
     Run `scripts/check/check-scripts.sh` for parallel simulator triage.
     Inspect `summary.txt`, `status.tsv` and `stderr.log` for missing reports.
     A simulator pass against an old pin cannot establish live-game agreement.
   - For full alignment cover every tracked fight and layout probe. From the
     root, use the [fixture workflow](../../../mechcore-tools/docs/cli.md#fixtures).
     The simulator failure list alone cannot establish live-game coverage.
     ```bash
     tools=mechcore-tools/target/release/mechcore-tools
     "$tools" fixtures plan --all
     "$tools" fixtures run --all --level 0
     "$tools" fixtures status --diffs
     "$tools" fixtures review
     ```
   - Inspect each `SIM_DIFF` directly with `"$tools" fixtures diff PATH`
     (which runs `mechcore diff` on the cached pair) and `mechcore query`.
     Retry unfinished jobs with `fixtures retry`. After rebuilding either
     producer, repeat `fixtures run --all` to refresh all affected evidence.
     An offline `--simulate-only` pass cannot complete an upgrade.
   - Inspect `fixtures review --group GROUP` against build evidence, including
     every changed SQL answer and hash. A topic and change category do not
     establish a cause. Approve only explained candidates with
     `fixtures review --accept DIGEST`, `--group GROUP --accept DIGEST`, or
     repeated `--accept GROUP=DIGEST` pairs in one batch. Run
     `fixtures apply --approved` and inspect the Git diff.
     Reconcile status counts with the plan. Every fight must be UNCHANGED or
     APPLIED and every layout PROBE_OK. Reclaim stale cached recordings with
     `"$tools" fixtures gc [--dry-run]`, and keep `work/fixtures/` local.
   - Record new `tests/units/<unit>/*.yaml` or `tests/mechanics/<domain>/*.yaml` fixtures for newly introduced mechanics.
5. Final verification:
   - `cargo fmt --all -- --check` and `cargo fmt --manifest-path mechcore-tools/Cargo.toml --all -- --check` and `git diff --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo clippy --manifest-path mechcore-tools/Cargo.toml --workspace --all-targets -- -D warnings`
   - `cargo test --workspace`
   - `cargo test --manifest-path mechcore-tools/Cargo.toml --workspace`
   - `node --test apps/mechbench/web/tests/*.test.mjs`
   - `python3 scripts/check/check-docs.py && python3 scripts/check/check-fixture-readers.py`
   - `uv run --project mechcore-tools mct check skills`
   - `scripts/check/check-scripts.sh` (all fixtures pass)
   - Smoke-test historical match migration: sync `work/replay/` (`uv run --project mechcore-tools mct corpus replay sync`) and verify `mechcore migrate` on prior-version match documents.
