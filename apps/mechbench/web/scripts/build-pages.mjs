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
import { existsSync, mkdirSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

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

  await writeReplayFallbackIndex();
  console.log(`Static GitHub Pages bundle ready in ${DIST_DIR}`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
