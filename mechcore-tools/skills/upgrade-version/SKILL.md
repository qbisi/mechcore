---
name: upgrade-version
description: Orchestrate a full Mechabellum version upgrade across release auditing, decompilation, catalog packing, mechanics/docs/asset alignment, and live-game fixture re-recording.
---

# Upgrading to a New Game Version

Follow the repository's `AGENTS.md`, `packs/README.md`, `docs/README.md`, and `tests/README.md`. Never write five-part game version strings anywhere outside `GAME_VERSION`, `packs/mechabellum/pack.json`, and `packs/mechabellum/data/meta.json`.

This skill orchestrates the four focused tool skills:
1. [decomp](../decomp/SKILL.md) — prepare the installed build, verify Adapter lookups, diff builds, and check rule anchors.
2. [pack-build](../pack-build/SKILL.md) — regenerate `packs/mechabellum/data/` shards, `docs/` name tables, and player assets.
3. [capture-and-align](../capture-and-align/SKILL.md) — re-record and review tracked `tests/` fights and probes against the live game.
4. [corpus](../corpus/SKILL.md) — sync historical matches and smoke-test migration/verification.

## Stage 0 — Establish the release and scope

For a notes-only request, report findings here and stop. For an upgrade, work on a branch and save the old version from `GAME_VERSION` before editing. Inspect `Mechabellum.app/Contents/Info.plist` and Steam's `appmanifest_669330.acf` (`buildid` and branch). A new Steam `buildid` alone does not advance `GAME_VERSION`.

1. Review official Steam announcements (`https://steamcommunity.com/app/669330/announcements/?l=english`) and Steam News (`https://store.steampowered.com/news/app/669330`) from after the old release through the target, separating live from test-server notes and standard 1v1 from other modes. Cross-check `?l=schinese` when details conflict.
2. Map each announced change to the affected catalog table, C# method, rule document, or fixture. Treat notes as leads; verify everything against the build and recordings, including undocumented changes.

## Stage 1 — Decompile and audit the installed build

Follow the [decomp skill](../decomp/SKILL.md):

```sh
uv run --project mechcore-tools mct decomp run
uv run --project mechcore-tools mct decomp adapter-check --build <new-build>
uv run --project mechcore-tools mct decomp diff <old-build> <new-build>
uv run --project mechcore-tools mct decomp diff <old-build> <new-build> --config
```

Ignore config rows restricted exclusively to `limitedScene` values `8` and `9` (Interstellar Expedition). Reconcile all diffs with the Stage 0 checklist.

## Stage 2 — Advance `GAME_VERSION` and repack catalogs

1. Record renamed entity slugs in `packs/mechabellum/compat/aliases.json` and retired 1v1 reinforcement cards in `packs/mechabellum/compat/retired.json`.
2. Update `GAME_VERSION` to `<new-build>`.
3. Surface moved rule anchors:
   ```sh
   uv run --project mechcore-tools mct decomp rules-anchors --since <old-build>
   ```
4. Update extractors in `mechcore-tools/python/mct/pack/` and simulator/document catalog structs if new 1v1 tables or semantic fields appeared.
5. Regenerate and verify catalogs via the [pack-build skill](../pack-build/SKILL.md):
   ```sh
   uv run --project mechcore-tools mct pack catalog
   uv run --project mechcore-tools mct pack catalog --check
   ```

## Stage 3 — Mechanics, docs, assets, fixtures, and final checks

1. Implement combat, equipment, layout, or economy mechanics changes by mirroring the build (`ISkillOwner`, `IAttacker`).
2. Update `docs/rules/` for every moved anchor, verify `mct decomp rules-anchors`, and refresh name tables:
   ```sh
   uv run --project mechcore-tools mct decomp rules-anchors
   uv run --project mechcore-tools mct pack rules
   ```
3. Refresh offline player assets per [pack-build](../pack-build/SKILL.md) (`mct pack assets`, plus `model-views --dimensions write`, `sandworm-motion --write`, `hud-font`, or `skill-icons` when artwork/units changed) and run `node --test apps/mechbench/web/tests/*.test.mjs`.
4. Migrate renamed slugs in `tests/`, build release binaries, and re-record every tracked fight and probe via [capture-and-align](../capture-and-align/SKILL.md):
   ```sh
   cargo build --manifest-path mechcore-tools/Cargo.toml --release
   tools=mechcore-tools/target/release/mechcore-tools
   "$tools" fixtures plan --all
   "$tools" fixtures run --all --level 0
   "$tools" fixtures status --diffs
   "$tools" fixtures review
   "$tools" fixtures apply --approved
   ```
5. Run final verification across both workspaces and the corpus ([corpus skill](../corpus/SKILL.md)):
   - `cargo fmt --all -- --check` and `cargo fmt --manifest-path mechcore-tools/Cargo.toml --all -- --check` and `git diff --check`
   - `cargo clippy --workspace --all-targets -- -D warnings` and `cargo clippy --manifest-path mechcore-tools/Cargo.toml --workspace --all-targets -- -D warnings`
   - `cargo test --workspace` and `cargo test --manifest-path mechcore-tools/Cargo.toml --workspace`
   - `node --test apps/mechbench/web/tests/*.test.mjs`
   - `python3 scripts/check/check-docs.py && python3 scripts/check/check-fixture-readers.py`
   - `uv run --project mechcore-tools mct check skills`
   - `scripts/check/check-scripts.sh`
   - `uv run --project mechcore-tools mct corpus replay sync` and smoke-test `mechcore migrate` on prior-version match documents.
