#!/usr/bin/env node
/**
 * Builds the pure-static WebAssembly bundle (`dist/`) for GitHub Pages:
 *   1. Compiles the React SPA with `VITE_TRANSPORT=wasm` (no HTTP backend).
 *   2. Compiles `mechbench-wasm` to `wasm32-unknown-unknown` in release mode
 *      and emits ES module bindings into `dist/wasm/`.
 *   3. Writes `dist/replay-index.json` as an offline/rate-limit fallback index
 *      for `qbisi/mechcore-replay` (live browser visits query GitHub's Git
 *      Trees API first and fall back to this file automatically).
 */

import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const __dirname = dirname(fileURLToPath(import.meta.url));
const WEB_DIR = resolve(__dirname, '..');
const MECHBENCH_DIR = resolve(WEB_DIR, '..');
const REPO_ROOT = resolve(MECHBENCH_DIR, '../..');
const DIST_DIR = join(WEB_DIR, 'dist-pages');
const WASM_OUT_DIR = join(DIST_DIR, 'wasm');
const WASM_BIN = join(
  MECHBENCH_DIR,
  'target',
  'wasm32-unknown-unknown',
  'wasm-release',
  'mechbench_wasm.wasm',
);
const REPLAY_REPO = 'qbisi/mechcore-replay';
const REPLAY_BRANCH = 'master';

function run(cmd, args, options = {}) {
  console.log(`> ${cmd} ${args.join(' ')}`);
  execFileSync(cmd, args, { stdio: 'inherit', ...options });
}

function findWasmBindgen() {
  if (process.env.WASM_BINDGEN) return process.env.WASM_BINDGEN;
  const localTool = join(REPO_ROOT, 'work', 'tools', 'wasm-bindgen', 'wasm-bindgen');
  if (existsSync(localTool)) return localTool;
  return 'wasm-bindgen';
}

function collectLocalReplayIndex(root) {
  const entries = [];
  for (const bucket of ['tournaments', 'matches']) {
    const start = join(root, bucket);
    if (!existsSync(start)) continue;
    const walk = (dir) => {
      for (const name of readdirSync(dir)) {
        if (name.startsWith('.')) continue;
        const full = join(dir, name);
        const st = statSync(full);
        if (st.isDirectory()) {
          walk(full);
        } else if (/\.(ya?ml|grbr)$/i.test(name)) {
          const rel = relative(root, full).split('\\').join('/');
          entries.push([rel, st.size]);
        }
      }
    };
    walk(start);
  }
  entries.sort((a, b) => a[0].localeCompare(b[0]));
  return entries;
}

async function fetchRemoteReplayIndex() {
  const headers = {
    Accept: 'application/vnd.github+json',
    'User-Agent': 'mechbench-pages-builder',
  };
  if (process.env.GITHUB_TOKEN) {
    headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
  }
  const url = `https://api.github.com/repos/${REPLAY_REPO}/git/trees/${REPLAY_BRANCH}?recursive=1`;
  const response = await fetch(url, { headers });
  if (!response.ok) {
    throw new Error(`HTTP ${response.status} ${response.statusText}`);
  }
  const data = await response.json();
  const entries = [];
  for (const item of data.tree ?? []) {
    if (item.type !== 'blob' || typeof item.path !== 'string') continue;
    if (!item.path.startsWith('tournaments/') && !item.path.startsWith('matches/')) continue;
    if (!/\.(ya?ml|grbr)$/i.test(item.path)) continue;
    entries.push([item.path, typeof item.size === 'number' ? item.size : 0]);
  }
  entries.sort((a, b) => a[0].localeCompare(b[0]));
  return entries;
}

async function writeReplayFallbackIndex() {
  let entries = [];
  try {
    entries = await fetchRemoteReplayIndex();
    console.log(`Fetched ${entries.length} entries from ${REPLAY_REPO} (${REPLAY_BRANCH}).`);
  } catch (err) {
    const localReplay = join(REPO_ROOT, 'work', 'replay');
    if (existsSync(localReplay)) {
      entries = collectLocalReplayIndex(localReplay);
      console.log(
        `GitHub API unavailable (${err.message}); indexed ${entries.length} entries from work/replay/.`,
      );
    } else {
      console.warn(`Warning: unable to pre-generate replay-index.json (${err.message}).`);
    }
  }
  const payload = {
    repo: REPLAY_REPO,
    branch: REPLAY_BRANCH,
    generated_at: new Date().toISOString(),
    entries,
  };
  writeFileSync(join(DIST_DIR, 'replay-index.json'), JSON.stringify(payload));
}

function assertSafeRelPath(field, raw) {
  if (typeof raw !== 'string' || !raw.trim()) {
    throw new Error(`${field} must be a non-empty relative path`);
  }
  if (raw.includes('\0') || raw.includes('\\') || raw.startsWith('/')) {
    throw new Error(`${field} contains forbidden path syntax: ${JSON.stringify(raw)}`);
  }
  const segments = raw.split('/');
  for (const seg of segments) {
    if (!seg || seg === '.' || seg === '..') {
      throw new Error(`${field} contains forbidden path segment: ${JSON.stringify(raw)}`);
    }
  }
  return segments.join('/');
}

function resolveContainedFile(boundaryDir, targetPath, context) {
  const canonicalBoundary = realpathSync(boundaryDir);
  const canonicalTarget = realpathSync(targetPath);
  const boundaryPrefix = canonicalBoundary.endsWith(sep)
    ? canonicalBoundary
    : `${canonicalBoundary}${sep}`;
  if (canonicalTarget !== canonicalBoundary && !canonicalTarget.startsWith(boundaryPrefix)) {
    throw new Error(`${context}: path ${canonicalTarget} escapes ${canonicalBoundary}`);
  }
  if (!statSync(canonicalTarget).isFile()) {
    throw new Error(`${context}: ${canonicalTarget} is not a regular file`);
  }
  return canonicalTarget;
}

function collectManifestAssetPaths(assetsManifest) {
  const refs = [];
  const add = (field, value) => {
    if (typeof value === 'string') {
      refs.push([field, value]);
    }
  };
  for (const [locale, rel] of Object.entries(assetsManifest.i18n ?? {})) {
    add(`i18n.${locale}`, rel);
  }
  for (const [key, bundle] of Object.entries(assetsManifest.bundles ?? {})) {
    add(`bundles.${key}.src`, bundle?.src);
  }
  for (const [unitKey, unit] of Object.entries(assetsManifest.units ?? {})) {
    add(`units.${unitKey}.portrait`, unit?.portrait);
    add(`units.${unitKey}.icon`, unit?.icon);
    add(`units.${unitKey}.model.src`, unit?.model?.src);
  }
  for (const [unitKey, techs] of Object.entries(assetsManifest.technologies ?? {})) {
    for (const [techKey, spec] of Object.entries(techs ?? {})) {
      add(`technologies.${unitKey}.${techKey}.icon`, spec?.icon);
    }
  }
  for (const [key, spec] of Object.entries(assetsManifest.equipments ?? {})) {
    add(`equipments.${key}.icon`, spec?.icon);
  }
  for (const [key, spec] of Object.entries(assetsManifest.commander_skills ?? {})) {
    add(`commander_skills.${key}.icon`, spec?.icon);
  }
  for (const [key, spec] of Object.entries(assetsManifest.officers ?? {})) {
    add(`officers.${key}.portrait`, spec?.portrait);
    add(`officers.${key}.icon`, spec?.icon);
  }
  for (const [key, spec] of Object.entries(assetsManifest.energy_tower_skills ?? {})) {
    add(`energy_tower_skills.${key}.portrait`, spec?.portrait);
    add(`energy_tower_skills.${key}.icon`, spec?.icon);
  }
  for (const [key, spec] of Object.entries(assetsManifest.buildings ?? {})) {
    add(`buildings.${key}.icon`, spec?.icon);
    add(`buildings.${key}.model.src`, spec?.model?.src);
  }
  for (const [key, spec] of Object.entries(assetsManifest.buffs ?? {})) {
    add(`buffs.${key}.icon`, spec?.icon);
  }
  return refs;
}

export function copyDeclaredPackAssets(packDir, outDir, assetsManifestRaw) {
  const manifestRel = assertSafeRelPath('pack.json assets_manifest', assetsManifestRaw.trim());
  const canonicalPackDir = realpathSync(packDir);
  const manifestSrc = resolveContainedFile(
    canonicalPackDir,
    join(canonicalPackDir, manifestRel),
    'pack.json assets_manifest',
  );
  const manifestDir = realpathSync(dirname(manifestSrc));
  const packPrefix = canonicalPackDir.endsWith(sep)
    ? canonicalPackDir
    : `${canonicalPackDir}${sep}`;
  if (manifestDir !== canonicalPackDir && !manifestDir.startsWith(packPrefix)) {
    throw new Error(`assets_manifest directory ${manifestDir} escapes pack root ${canonicalPackDir}`);
  }

  const manifestDst = join(outDir, manifestRel);
  mkdirSync(dirname(manifestDst), { recursive: true });
  copyFileSync(manifestSrc, manifestDst);

  const parsed = JSON.parse(readFileSync(manifestSrc, 'utf8'));
  const manifestDirRel = dirname(manifestRel) === '.' ? '' : dirname(manifestRel);
  for (const [field, rawPath] of collectManifestAssetPaths(parsed)) {
    const safeRel = assertSafeRelPath(field, rawPath);
    const assetSrc = resolveContainedFile(manifestDir, join(manifestDir, safeRel), field);
    // Double-check containment inside pack root as well.
    resolveContainedFile(canonicalPackDir, assetSrc, field);
    const packRel = manifestDirRel ? `${manifestDirRel}/${safeRel}` : safeRel;
    const assetDst = join(outDir, packRel);
    mkdirSync(dirname(assetDst), { recursive: true });
    copyFileSync(assetSrc, assetDst);
  }
}

function writePackBundle() {
  const defaultPack = existsSync(join(REPO_ROOT, 'packs', 'mechabellum', 'pack.json'))
    ? join(REPO_ROOT, 'packs', 'mechabellum')
    : join(REPO_ROOT, 'packs', 'reference');
  const packDir = resolve(process.env.MECHBENCH_PACK || process.env.MECHCORE_PROFILE || defaultPack);
  const manifestRaw = readFileSync(join(packDir, 'pack.json'), 'utf8');
  const manifest = JSON.parse(manifestRaw);
  const dataDir = join(packDir, manifest.data_dir || 'data');
  const readShard = (name) => JSON.parse(readFileSync(join(dataDir, name), 'utf8'));
  const meta = readShard('meta.json');
  const units = readShard('units.json');
  const technologies = readShard('technologies.json');
  const maps = readShard('maps.json');
  const commanderSkills = readShard('commander_skills.json');
  const equipments = readShard('equipments.json');
  const officers = readShard('officers.json');
  const reinforcements = readShard('reinforcements.json');

  const catalog = {
    schema_version: meta.schema_version,
    build: meta.build,
    constants: meta.constants,
    bindings: meta.bindings,
    units: units.units,
    extra_reactor_scores: meta.extra_reactor_scores,
    tower: meta.tower,
    maps: maps.maps,
    constructions: meta.constructions,
    extra_constructions: meta.extra_constructions,
    contraptions: meta.contraptions,
    commander_skills: commanderSkills.commander_skills,
    technologies: technologies.technologies,
    equipments: equipments.equipments,
    officers: officers.officers,
    supply_reinforcement_officers: officers.supply_reinforcement_officers,
    blueprints: meta.blueprints,
    energy_tower_skills: meta.energy_tower_skills,
    advance_teams: meta.advance_teams,
    unit_reinforcements: reinforcements.unit_reinforcements,
    opening: meta.opening,
    reinforcements: reinforcements.reinforcements,
  };

  const compatDir = join(packDir, manifest.compat_dir || 'compat');
  const retiredPath = join(compatDir, 'retired.json');
  if (existsSync(retiredPath)) {
    const retired = JSON.parse(readFileSync(retiredPath, 'utf8'));
    const unitIds = new Set(catalog.unit_reinforcements.map((row) => row.id));
    for (const row of retired.unit_reinforcements ?? []) {
      if (unitIds.has(row.id)) {
        throw new Error(`retired unit_reinforcement id ${row.id} duplicates an active entry`);
      }
      unitIds.add(row.id);
      catalog.unit_reinforcements.push({ ...row, retired: true });
    }
    catalog.unit_reinforcements.sort((a, b) => a.id - b.id);
    for (const section of ['officers', 'equipments', 'commander_skills']) {
      for (const [name, spec] of Object.entries(retired[section] ?? {})) {
        if (Object.hasOwn(catalog[section], name)) {
          throw new Error(`retired ${section} entry '${name}' duplicates an active entry`);
        }
        catalog[section][name] = { ...spec, retired: true };
      }
    }
  }

  const outDir = join(DIST_DIR, 'pack');
  mkdirSync(outDir, { recursive: true });
  writeFileSync(join(outDir, 'pack.json'), manifestRaw);
  writeFileSync(join(outDir, 'catalog.json'), JSON.stringify(catalog));
  const aliasesPath = join(compatDir, 'aliases.json');
  if (existsSync(aliasesPath)) {
    writeFileSync(join(outDir, 'aliases.json'), readFileSync(aliasesPath, 'utf8'));
  }
  if (typeof manifest.behaviors === 'string' && manifest.behaviors.trim()) {
    const behaviorsRel = assertSafeRelPath('pack.json behaviors', manifest.behaviors.trim());
    const behaviorsSrc = join(packDir, behaviorsRel);
    const st = statSync(behaviorsSrc);
    if (st.isDirectory()) {
      const files = readdirSync(behaviorsSrc)
        .filter((name) => name.endsWith('.json'))
        .sort();
      const machines = [];
      for (const file of files) {
        const parsed = JSON.parse(readFileSync(join(behaviorsSrc, file), 'utf8'));
        for (const m of parsed.machines ?? []) {
          machines.push(m);
        }
      }
      writeFileSync(
        join(outDir, 'behaviors.json'),
        JSON.stringify({ schema_version: 1, machines }),
      );
    } else {
      writeFileSync(join(outDir, 'behaviors.json'), readFileSync(behaviorsSrc, 'utf8'));
    }
  }
  if (typeof manifest.assets_manifest === 'string' && manifest.assets_manifest.trim()) {
    copyDeclaredPackAssets(packDir, outDir, manifest.assets_manifest);
  }
  console.log(`Bundled runtime pack '${manifest.id}' (${catalog.build}) into ${outDir}`);
}

async function main() {
  run('pnpm', ['exec', 'tsc', '-b'], { cwd: WEB_DIR });
  run('pnpm', ['exec', 'vite', 'build', '--outDir', 'dist-pages'], {
    cwd: WEB_DIR,
    env: { ...process.env, VITE_TRANSPORT: 'wasm' },
  });

  run(
    'cargo',
    [
      'build',
      '--manifest-path',
      join(MECHBENCH_DIR, 'Cargo.toml'),
      '-p',
      'mechbench-wasm',
      '--target',
      'wasm32-unknown-unknown',
      '--profile',
      'wasm-release',
    ],
    { cwd: REPO_ROOT },
  );

  mkdirSync(WASM_OUT_DIR, { recursive: true });
  const wasmBindgen = findWasmBindgen();
  run(
    wasmBindgen,
    [
      '--target',
      'web',
      '--out-dir',
      WASM_OUT_DIR,
      '--out-name',
      'mechbench_wasm',
      '--no-typescript',
      WASM_BIN,
    ],
    { cwd: REPO_ROOT },
  );

  writePackBundle();
  await writeReplayFallbackIndex();
  console.log(`Static GitHub Pages bundle ready in ${DIST_DIR}`);
}

const isDirectRun = process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url;
if (isDirectRun) {
  main().catch((err) => {
    console.error(err);
    process.exit(1);
  });
}
